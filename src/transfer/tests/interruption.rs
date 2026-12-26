//! Stop a real move after source cleanup has begun. Never infer which file
//! was removed from directory enumeration order.
use super::*;
use crate::local_recovery::{self, Journal};
use std::{env, os::unix::process::ExitStatusExt, process::Command};

const STEP: &str = "ODYSSEY_TEST_CLEANUP_STEP";
const TARGET: &str = "ODYSSEY_TEST_CLEANUP_TARGET";

thread_local! {
    static REMAINING: Cell<usize> = const { Cell::new(0) };
}

pub(in crate::transfer) fn after_remove() {
    if let Some(n) = REMAINING.get().checked_sub(1) {
        REMAINING.set(n);
        if n == 0 {
            assert!(!local_recovery::available(), "record must still be locked");
            // SAFETY: Only the isolated test child arms this barrier. Killing it
            // skips unwinding, journal retirement and staging cleanup.
            unsafe { libc::raise(libc::SIGKILL) };
            panic!("failed to interrupt source cleanup");
        }
    }
}

fn child(step: &str, simulate: bool) {
    let root = env::current_dir().unwrap();
    let source = root.join("tree");
    let out = PathBuf::from(env::var_os(TARGET).unwrap());
    let target = out.join("tree");
    assert_eq!(env::var_os("XDG_STATE_HOME").unwrap(), root.join("state"));
    assert_eq!(fs::read(root.join("outside")).unwrap(), b"untouched");
    if let Some(n) = step.strip_prefix("remove-") {
        let mut journal = Journal::new(true, 1);
        journal.begin(local_recovery::Action::Move, &source, Some(&target));
        FORCE_EXDEV.set(simulate);
        REMAINING.set(n.parse().unwrap());
        Batch::default()
            .transfer_checked(
                &source,
                (&out, OsStr::new("tree")),
                &AtomicBool::new(false),
                &mut |_, _| {},
                Request::Move(None, &mut crate::undo::Batch::default(), &mut journal),
            )
            .unwrap();
        panic!("missed cleanup checkpoint");
    }
    let records = local_recovery::load().unwrap();
    assert_eq!(records.len(), 1);
    let review = &records[0];
    assert_eq!(review.operation, "Cross-drive move");
    assert_eq!(review.source, source);
    assert_eq!(review.target.as_ref(), Some(&target));
    assert!(review.cross_drive.as_ref().unwrap().cleaning);
    assert_eq!(review.check_move().is_ok(), step == "reconnected");
    assert!(!review.can_restart());
    assert!(review.keep_both().is_err());
    assert!(local_recovery::available());
}

#[test]
fn partial_cleanup_is_review_only() {
    run(true);
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn exdev_partial_cleanup_is_review_only() {
    run(false);
}

fn run(simulate: bool) {
    if let Ok(step) = env::var(STEP) {
        child(&step, simulate);
        return;
    }
    let first = tempfile::tempdir().unwrap();
    let second = if simulate {
        tempfile::tempdir().unwrap()
    } else {
        let volume = env::var_os("ODYSSEY_TEST_MOVE_VOLUME").unwrap_or_else(|| "/dev/shm".into());
        tempfile::tempdir_in(volume).unwrap()
    };
    let (a, b) = (first.path(), second.path());
    if !simulate {
        assert_ne!(a.metadata().unwrap().dev(), b.metadata().unwrap().dev());
    }
    for (source, destination) in [(a, b), (b, a)] {
        for count in [1, 3] {
            exercise(source, destination, count, 0);
        }
        if !simulate && env::var("ODYSSEY_TEST_MOVE_LARGE").as_deref() == Ok("1") {
            exercise(source, destination, 5002, 10_000);
        }
    }
}

fn exercise(from: &Path, to: &Path, count: usize, extra: usize) {
    let input = tempfile::tempdir_in(from).unwrap();
    let output = tempfile::tempdir_in(to).unwrap();
    let root = input.path();
    let out = output.path().join("out");
    let nested = root.join("tree/sub/nested");
    let mut names = [
        OsStr::new("first"),
        OsStr::new("link"),
        OsStr::new("empty"),
        OsStr::from_bytes(b"raw-\xff"),
    ]
    .map(OsStr::to_owned)
    .to_vec();
    let mut contents = vec![
        b"original".to_vec(),
        b"original".to_vec(),
        vec![],
        b"raw".to_vec(),
    ];
    for n in 0..extra {
        names.push(format!("Project {n:05} – റിവ്യൂ.txt").into());
        contents.push(format!("Document {n}\n").into_bytes());
    }
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&out).unwrap();
    fs::write(root.join("outside"), b"untouched").unwrap();
    fs::write(nested.join(&names[0]), &contents[0]).unwrap();
    fs::hard_link(nested.join(&names[0]), nested.join(&names[1])).unwrap();
    for (name, data) in names.iter().zip(&contents).skip(2) {
        fs::write(nested.join(name), data).unwrap();
    }
    let original: Vec<_> = names
        .iter()
        .map(|n| nested.join(n).metadata().unwrap())
        .collect();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args([
        "--include-ignored",
        "--exact",
        std::thread::current().name().unwrap(),
    ])
    .current_dir(root)
    .env("HOME", root)
    .env("XDG_CONFIG_HOME", root.join("config"))
    .env("XDG_STATE_HOME", root.join("state"))
    .env("XDG_DATA_HOME", root.join("data"))
    .env("XDG_CACHE_HOME", root.join("cache"))
    .env(TARGET, &out);
    let killed = cmd.env(STEP, format!("remove-{count}")).status().unwrap();
    assert_eq!(killed.signal(), Some(libc::SIGKILL));
    let removed: Vec<_> = names
        .iter()
        .map(|name| !nested.join(name).try_exists().unwrap())
        .collect();
    assert_eq!(removed.iter().filter(|&&r| r).count(), count);
    let published = out.join("tree/sub/nested");
    let moved: Vec<_> = names
        .iter()
        .map(|n| published.join(n).metadata().unwrap())
        .collect();
    assert!(same_file(&moved[0], &moved[1]));

    let check = |destination: &Path| {
        assert_eq!(nested.read_dir().unwrap().count(), names.len() - count);
        assert_eq!(destination.read_dir().unwrap().count(), names.len());
        for (i, name) in names.iter().enumerate() {
            let item = nested.join(name);
            if removed[i] {
                assert_eq!(
                    item.symlink_metadata().unwrap_err().kind(),
                    io::ErrorKind::NotFound
                );
            } else {
                assert!(same_file(&original[i], &item.symlink_metadata().unwrap()));
                assert_eq!(fs::read(&item).unwrap(), contents[i]);
            }
            let copy = destination.join(name);
            assert!(same_file(&moved[i], &copy.symlink_metadata().unwrap()));
            assert_eq!(fs::read(&copy).unwrap(), contents[i]);
        }
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"untouched");
    };
    check(&published);
    // Emulate a missing destination and a new occupant at the same mount
    // point without changing any actual mounts.
    let parked = output.path().join("parked");
    fs::rename(&out, &parked).unwrap();
    for step in ["offline", "replaced", "reconnected"] {
        if step == "replaced" {
            fs::create_dir_all(out.join("tree")).unwrap();
            fs::write(out.join("tree/sentinel"), b"keep").unwrap();
        }
        if step == "reconnected" {
            fs::rename(&out, output.path().join("replacement")).unwrap();
            fs::rename(&parked, &out).unwrap();
        }
        for _ in 0..2 {
            let status = cmd.env(STEP, step).status().unwrap();
            assert!(status.success(), "{step}: {status}");
            if step == "offline" {
                assert!(!out.try_exists().unwrap());
            } else if step == "replaced" {
                assert_eq!(fs::read(out.join("tree/sentinel")).unwrap(), b"keep");
            }
            if step == "reconnected" {
                check(&published);
            } else {
                check(&parked.join("tree/sub/nested"));
            }
        }
    }
}
