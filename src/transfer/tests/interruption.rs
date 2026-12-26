//! Stop an isolated move at deterministic checkpoints. Never infer which
//! file was removed from directory enumeration order.
use super::*;
use crate::local_recovery::{self, Journal};
use std::{env, os::unix::process::ExitStatusExt, process::Command};

const STEP: &str = "ODYSSEY_TEST_CLEANUP_STEP";
const TARGET: &str = "ODYSSEY_TEST_CLEANUP_TARGET";
const POINT: &str = "ODYSSEY_TEST_CLEANUP_POINT";

thread_local! {
    static REMAINING: Cell<usize> = const { Cell::new(0) };
    static PUBLISHED: Cell<bool> = const { Cell::new(false) };
}

fn interrupt() -> ! {
    assert!(!local_recovery::available(), "record must still be locked");
    // SAFETY: Only the isolated test child arms these barriers. Killing it
    // skips unwinding, journal retirement and staging cleanup.
    unsafe { libc::raise(libc::SIGKILL) };
    panic!("failed to interrupt transfer");
}

pub(in crate::transfer) fn after_publish() {
    if PUBLISHED.get() {
        interrupt();
    }
}

pub(in crate::transfer) fn after_remove() {
    if let Some(n) = REMAINING.get().checked_sub(1) {
        REMAINING.set(n);
        if n == 0 {
            interrupt();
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
    let point = env::var(POINT).unwrap();
    if step == "start" {
        let mut journal = Journal::new(true, 1);
        journal.begin(local_recovery::Action::Move, &source, Some(&target));
        FORCE_EXDEV.set(simulate);
        match point.as_str() {
            "staging" => {}
            "published" => PUBLISHED.set(true),
            "replacement" => {
                // Switch the published tree immediately before the first
                // source unlink. Neither tree may be edited on restart.
                BEFORE_REMOVE.set(Some(Box::new(move || {
                    fs::rename(&target, target.with_file_name("saved")).unwrap();
                    fs::create_dir(&target).unwrap();
                    fs::write(target.join("sentinel"), b"replacement").unwrap();
                    interrupt();
                })));
            }
            count => REMAINING.set(count.parse().unwrap()),
        }
        Batch::default()
            .transfer_checked(
                &source,
                (&out, OsStr::new("tree")),
                &AtomicBool::new(false),
                &mut |bytes, _| {
                    if point == "staging" && bytes > 0 {
                        interrupt();
                    }
                },
                Request::Move(None, &mut crate::undo::Batch::default(), &mut journal),
            )
            .unwrap();
        panic!("missed cleanup checkpoint");
    }
    let records = local_recovery::load().unwrap();
    assert_eq!(records.len(), 1);
    let review = &records[0];
    assert_eq!(review.source, source);
    assert_eq!(review.target.as_ref(), Some(&target));
    assert!(!review.can_restart());
    assert_eq!(review.outcome, local_recovery::Outcome::Unknown);
    if point == "staging" {
        // The original move hint predates publication. It has no authority
        // to restart the transfer or remove a private staging directory.
        assert_eq!(review.operation, "Move");
        assert!(review.cross_drive.is_none());
        assert!(review.check_move().is_err());
        assert!(review.keep_both().is_err());
        return;
    }
    assert_eq!(review.operation, "Cross-drive move");
    let cleaning = point != "published";
    assert_eq!(review.cross_drive.as_ref().unwrap().cleaning, cleaning);
    let valid = step == "reconnected" && point != "replacement";
    assert_eq!(review.check_move().is_ok(), valid);
    if cleaning || !valid {
        assert!(review.keep_both().is_err());
    }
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
    let trials = if simulate {
        1
    } else {
        env::var("ODYSSEY_TEST_MOVE_TRIALS")
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(1)
    };
    assert!((1..=100).contains(&trials));
    for (source, destination) in [(a, b), (b, a)] {
        for seed in 0..trials {
            for point in ["staging", "published", "1", "3", "replacement"] {
                exercise(source, destination, point, 0, seed);
            }
        }
        if !simulate && env::var("ODYSSEY_TEST_MOVE_LARGE").as_deref() == Ok("1") {
            exercise(source, destination, "5002", 10_000, 0);
        }
    }
}

fn exercise(from: &Path, to: &Path, point: &str, extra: usize, seed: usize) {
    let count = point.parse::<usize>().unwrap_or(0);
    let input = tempfile::tempdir_in(from).unwrap();
    let output = tempfile::tempdir_in(to).unwrap();
    let root = input.path();
    let out = output.path().join("out");
    let nested = root.join("tree/sub/nested");
    let mut names = [
        OsStr::new(&format!("first-{seed}")),
        OsStr::new("link"),
        OsStr::new("empty"),
        OsStr::from_bytes(b"raw-\xff"),
    ]
    .map(OsStr::to_owned)
    .to_vec();
    let mut contents = vec![
        vec![seed as u8; 1 + seed * 257],
        vec![seed as u8; 1 + seed * 257],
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
    .env(POINT, point)
    .env(TARGET, &out);
    let killed = cmd.env(STEP, "start").status().unwrap();
    assert_eq!(killed.signal(), Some(libc::SIGKILL), "{point} seed {seed}");
    let removed: Vec<_> = names
        .iter()
        .map(|name| !nested.join(name).try_exists().unwrap())
        .collect();
    assert_eq!(removed.iter().filter(|&&r| r).count(), count);
    if point == "staging" {
        let stage = out.read_dir().unwrap().next().unwrap().unwrap().path();
        assert!(
            stage
                .file_name()
                .unwrap()
                .as_bytes()
                .starts_with(b".odyssey-transfer-")
        );
        let staged = stage.join("tree/sub/nested");
        let held = staged.symlink_metadata().unwrap();
        for _ in 0..2 {
            assert!(cmd.env(STEP, "review").status().unwrap().success());
            assert_eq!(out.read_dir().unwrap().count(), 1);
            assert!(!out.join("tree").try_exists().unwrap());
            assert!(same_file(&held, &staged.symlink_metadata().unwrap()));
            for (i, name) in names.iter().enumerate() {
                let item = nested.join(name);
                assert!(same_file(&original[i], &item.symlink_metadata().unwrap()));
                assert_eq!(fs::read(item).unwrap(), contents[i]);
            }
            assert_eq!(fs::read(root.join("outside")).unwrap(), b"untouched");
        }
        return;
    }
    let tree = if point == "replacement" {
        "saved"
    } else {
        "tree"
    };
    let published = out.join(tree).join("sub/nested");
    let moved: Vec<_> = names
        .iter()
        .map(|n| published.join(n).metadata().unwrap())
        .collect();
    assert!(same_file(&moved[0], &moved[1]));

    let check = |parent: &Path| {
        let destination = parent.join(tree).join("sub/nested");
        if point == "replacement" {
            assert_eq!(
                fs::read(parent.join("tree/sentinel")).unwrap(),
                b"replacement"
            );
        }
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
    check(&out);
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
                check(&out);
            } else {
                check(&parked);
            }
        }
    }
}
