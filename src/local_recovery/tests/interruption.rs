use super::*;
use crate::{
    jobs::Jobs,
    transfer::{Batch, Request},
};
use std::{
    env,
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const PHASE: &str = "ODYSSEY_TEST_COPY_PHASE";
const STEP: &str = "ODYSSEY_TEST_COPY_STEP";
const TEST: &str =
    "local_recovery::tests::interruption::interrupted_copy_reopens_twice_without_replay";

fn interrupt() -> ! {
    assert!(!available(), "the live writer still owns the record");
    // SAFETY: raise targets only this isolated child. SIGKILL cannot unwind
    // the transfer, finish the journal or run staging cleanup.
    unsafe { libc::raise(libc::SIGKILL) };
    panic!("failed to interrupt the copy subprocess");
}

fn copy(dir: &Path, phase: &str) {
    assert!(!enabled());
    set_enabled(true).unwrap();
    let mut items = Upcoming::new([dir.join("file"), dir.join("later")].into_iter());
    let mut journal = Journal::new(enabled(), items.len());
    let source = items.next(&mut journal, |p| (p, None)).unwrap();
    let out = dir.join("out");
    let name = source.file_name().unwrap();
    journal.transfer(Action::Copy, &source, &out, name);
    Batch::default()
        .transfer_checked(
            &source,
            (&out, name),
            &AtomicBool::new(false),
            &mut |bytes, total| {
                if phase == "before" && bytes > 0 && bytes < total {
                    interrupt();
                }
            },
            Request::TrackedCopy(
                &mut |_| Ok(()),
                &mut journal,
                &mut crate::undo::Batch::default(),
            ),
        )
        .unwrap();
    assert_ne!(phase, "before", "missed the mid-copy checkpoint");
    if phase == "settled" {
        journal.outcome(true);
    }
    interrupt();
}

fn reopen(dir: &Path, phase: &str, resolve: bool) {
    assert!(enabled());
    assert!(available());
    let records = load().unwrap();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.operation, "Copy");
    assert_eq!(record.source, dir.join("file"));
    assert_eq!(record.target.as_ref(), Some(&dir.join("out/file")));
    assert_eq!((record.total, record.completed, record.failed), (2, 0, 0));
    assert_eq!(record.pending.len(), 1);
    assert_eq!(record.pending[0].source, dir.join("later"));
    let settled = phase == "settled";
    assert_eq!(
        record.outcome,
        if settled {
            Outcome::Completed
        } else {
            Outcome::Unknown
        }
    );
    let restartable = !settled && has_timestamps(dir);
    assert_eq!(record.restart().is_some(), restartable);
    if !resolve {
        return;
    }

    let jobs = Jobs::with_user_preferences();
    let retry = jobs.restart_copy(record);
    if !restartable {
        assert!(retry.is_err());
        assert!(jobs.snapshots().is_empty());
    } else {
        let id = retry.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !jobs.is_idle() {
            assert!(Instant::now() < deadline, "copy restart timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let job = jobs.snapshots().pop().unwrap();
        assert_eq!(job.total, 1);
        assert_eq!(job.completed, usize::from(phase == "before"));
        assert_eq!(job.failed, usize::from(phase == "after"));
        if phase == "after" {
            assert!(jobs.errors(id, 0, 1)[0].1.contains("already exists"));
        }
    }
    record.discard().unwrap();
    assert!(!available());
    assert!(load().unwrap().is_empty());
}

fn has_timestamps(dir: &Path) -> bool {
    ["file", "out"]
        .iter()
        .all(|path| dir.join(path).metadata().unwrap().created().is_ok())
}

#[test]
fn interrupted_copy_reopens_twice_without_replay() {
    if let Ok(phase) = env::var(PHASE) {
        let dir = env::current_dir().unwrap();
        assert!(dir.join("odyssey-fixture").is_file());
        assert_eq!(root(), dir.join("state/odyssey/local"));
        assert_eq!(gtk::glib::user_config_dir(), dir.join("config"));
        match env::var(STEP).unwrap().as_str() {
            "copy" => copy(&dir, &phase),
            "review" => reopen(&dir, &phase, false),
            "resolve" => reopen(&dir, &phase, true),
            _ => panic!("unknown test step"),
        }
        return;
    }

    let mut bytes = vec![0x31; 2 * 1024 * 1024];
    bytes[1024 * 1024..].fill(0xee);
    for phase in ["before", "after", "settled"] {
        let fixture = tempfile::tempdir_in("/dev/shm").unwrap();
        let dir = fixture.path();
        let target = dir.join("out/file");
        fs::create_dir(dir.join("out")).unwrap();
        fs::write(dir.join("odyssey-fixture"), []).unwrap();
        fs::write(dir.join("file"), &bytes).unwrap();
        fs::write(dir.join("later"), b"untouched").unwrap();
        let mut child = Command::new(env::current_exe().unwrap());
        child
            .args(["--exact", TEST])
            .current_dir(dir)
            .env(PHASE, phase)
            .env("HOME", dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("XDG_DATA_HOME", dir.join("data"));
        let mut published = None;
        for step in ["copy", "review", "resolve"] {
            let status = child.env(STEP, step).status().unwrap();
            if step == "copy" {
                assert_eq!(status.signal(), Some(libc::SIGKILL), "{phase}");
            } else {
                assert!(status.success(), "{phase} {step}: {status}");
            }
            assert!(fs::read(dir.join("file")).unwrap() == bytes);
            assert_eq!(fs::read(dir.join("later")).unwrap(), b"untouched");
            assert!(!dir.join("out/later").try_exists().unwrap());
            if phase != "before" || (step == "resolve" && has_timestamps(dir)) {
                assert!(fs::read(&target).unwrap() == bytes);
                let inode = target.metadata().unwrap().ino();
                assert_eq!(*published.get_or_insert(inode), inode);
            } else {
                assert_eq!(
                    target.symlink_metadata().unwrap_err().kind(),
                    io::ErrorKind::NotFound
                );
            }
        }
        assert!(
            load_at(&dir.join("state/odyssey/local"))
                .unwrap()
                .is_empty()
        );
    }
}
