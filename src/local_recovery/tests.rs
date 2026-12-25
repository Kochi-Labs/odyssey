use super::*;
use std::{fs, process::Command};

mod interruption;

#[test]
fn crash_preserves_current_item_and_previous_counts_without_replaying() {
    const NAME: &str =
        "local_recovery::tests::crash_preserves_current_item_and_previous_counts_without_replaying";
    if let Some(phase) = std::env::var_os("ODYSSEY_REVIEW_EXIT") {
        let dir = std::env::current_dir().unwrap();
        assert!(dir.join("fixture").is_file());
        assert_eq!(root(), dir.join("state/odyssey/local"));
        let from = dir.join(OsStr::from_bytes(b"a\xff\nb"));
        let to = dir.join("moved");
        let mut log = Journal::new(true, 5);
        log.begin(Action::Move, &dir.join("prior"), Some(&to));
        log.outcome(true);
        log.begin(Action::Move, &dir.join("absent"), Some(&to));
        log.outcome(false);
        log.begin(Action::Move, &from, Some(&to));
        assert!(!available());
        if phase != "before" {
            fs::rename(from, to).unwrap();
        }
        if phase == "completed" {
            log.outcome(true);
        } else if phase == "failed" {
            // A move can fail after publishing its destination.
            log.outcome(false);
        }
        std::process::exit(73);
    }

    for (phase, outcome) in [
        ("before", Outcome::Unknown),
        ("after", Outcome::Unknown),
        ("completed", Outcome::Completed),
        ("failed", Outcome::FailedOrInterrupted),
    ] {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        fs::write(dir.join("fixture"), []).unwrap();
        let source = dir.join(OsStr::from_bytes(b"a\xff\nb"));
        let dest = dir.join("moved");
        fs::write(&source, b"original").unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .current_dir(dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("ODYSSEY_REVIEW_EXIT", phase)
            .status()
            .unwrap();
        assert_eq!(result.code(), Some(73));
        let state = dir.join("state/odyssey/local");
        let mut records = load_at(&state).unwrap();
        assert_eq!(records.len(), 1);
        let record = records.pop().unwrap();
        assert_eq!(record.outcome, outcome);
        assert_eq!((record.total, record.completed, record.failed), (5, 1, 1));
        assert_eq!(record.operation, "Move");
        assert_eq!(record.source, source);
        assert_eq!(record.target.as_ref(), Some(&dest));
        assert!(load_at(&state).unwrap().is_empty());
        let (original, other) = if phase == "before" {
            (&source, &dest)
        } else {
            (&dest, &source)
        };
        fs::write(other, b"new owner").unwrap();
        record.discard().unwrap();
        assert!(load_at(&state).unwrap().is_empty());
        assert_eq!(fs::read(original).unwrap(), b"original");
        assert_eq!(fs::read(other).unwrap(), b"new owner");
    }
}

#[test]
fn rejects_unknown_versions_paths_and_counts_and_handles_clean_exit() {
    let fixture = tempfile::tempdir().unwrap();
    let state = fixture.path().join("records");
    for payload in [&b"ODL2"[..], b"ODL1\x01", b"ODL1\x05"] {
        drop(Record::create(&state, payload).unwrap());
    }
    assert!(load_at(&state).unwrap().is_empty());
    for action in [Action::Trash, Action::Rename, Action::Copy] {
        let mut journal = Journal::new(false, 1);
        journal.root = Some(state.clone());
        let target = (!matches!(action, Action::Trash)).then_some(Path::new("/target"));
        journal.begin(action, Path::new("/a"), target);
        assert!(journal.record.is_some());
        let mut corrupted = journal.data.clone();
        corrupted[journal.body_start..][5..13].fill(0);
        drop(Record::create(&state, &corrupted).unwrap());
        corrupted.clone_from(&journal.data);
        corrupted[journal.body_start + 29] = b'.';
        drop(Record::create(&state, &corrupted).unwrap());
        assert!(!journal.finish());
    }
    assert!(load_at(&state).unwrap().is_empty());
}

#[test]
fn unavailable_state_gets_reported() {
    let fixture = tempfile::tempdir().unwrap();
    let invalid = fixture.path().join("file");
    fs::write(&invalid, b"keep").unwrap();
    let mut journal = Journal::new(false, 1);
    journal.root = Some(invalid.clone());
    journal.begin(Action::Trash, Path::new("/a"), None);
    assert!(journal.finish());
    assert_eq!(fs::read(invalid).unwrap(), b"keep");
}

#[test]
fn queue_exit_after_publication_never_replays_completed_moves() {
    const NAME: &str =
        "local_recovery::tests::queue_exit_after_publication_never_replays_completed_moves";
    if std::env::var_os("ODYSSEY_QUEUE_EXIT").is_some() {
        let dir = std::env::current_dir().unwrap();
        assert!(dir.join("fixture").is_file());
        assert_eq!(root(), dir.join("state/odyssey/local"));
        assert_eq!(gtk::glib::user_config_dir(), dir.join("config"));
        assert!(!enabled());
        set_enabled(true).unwrap();
        let jobs = crate::jobs::Jobs::with_user_preferences();
        // Trigger the same exit between the third and fourth transfers. The
        // worker may resolve up to LIMIT later names before starting an item.
        let mut paths = ["one", "conflict", "last", "unvisited"]
            .map(|name| dir.join(name))
            .to_vec();
        paths.extend((1..queue::LIMIT).map(|n| dir.join(format!("unvisited-{n}"))));
        paths.push(dir.join("beyond-snapshot"));
        let queue = paths.into_iter().inspect(|path| {
            if path.ends_with("beyond-snapshot") {
                std::process::exit(73);
            }
        });
        jobs.enqueue_transfer(queue, dir.join("out"), crate::transfer::Action::Move)
            .unwrap();
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !jobs.is_idle() && std::time::Instant::now() < limit {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("expected the worker to interrupt the process");
    }
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::create_dir(dir.join("out")).unwrap();
    for name in [
        "fixture",
        "one",
        "conflict",
        "last",
        "unvisited",
        "out/conflict",
    ] {
        fs::write(dir.join(name), name).unwrap();
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NAME])
        .current_dir(dir)
        .env("ODYSSEY_QUEUE_EXIT", "1")
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .status()
        .unwrap();
    assert_eq!(result.code(), Some(73));
    let state = dir.join("state/odyssey/local");
    let record = load_at(&state).unwrap().pop().unwrap();
    assert_eq!(record.operation, "Move");
    assert_eq!(
        (record.completed, record.failed, record.total),
        (1, 1, 4 + queue::LIMIT)
    );
    assert_eq!(record.pending.len(), queue::LIMIT);
    assert_eq!(record.pending[0].source, dir.join("unvisited"));
    assert_eq!(
        record.pending.last().unwrap().source,
        dir.join(format!("unvisited-{}", queue::LIMIT - 1))
    );
    assert!(!record.can_restart());
    assert_eq!(record.outcome, Outcome::Completed);
    assert_eq!(record.source, dir.join("last"));
    assert_eq!(record.target, Some(dir.join("out/last")));
    fs::write(dir.join("last"), b"replacement").unwrap();
    record.discard().unwrap();
    assert_eq!(fs::read(dir.join("last")).unwrap(), b"replacement");
    assert_eq!(fs::read(dir.join("out/last")).unwrap(), b"last");
    assert_eq!(fs::read(dir.join("out/one")).unwrap(), b"one");
    for name in ["unvisited", "conflict", "out/conflict"] {
        assert_eq!(fs::read(dir.join(name)).unwrap(), name.as_bytes());
    }
}

#[test]
fn outcome_without_begin_does_not_relabel_previous_item() {
    let fixture = tempfile::tempdir().unwrap();
    let state = fixture.path().join("state");
    let mut journal = Journal::new(false, 2);
    journal.root = Some(state.clone());
    journal.begin(Action::Trash, Path::new("/first"), None);
    journal.outcome(true);
    // An invalid next source with no file name fails before begin.
    journal.outcome(false);
    drop(journal);
    let record = load_at(&state).unwrap().pop().unwrap();
    assert_eq!(record.source, Path::new("/first"));
    assert_eq!(record.outcome, Outcome::Completed);
}

#[test]
fn source_tree_never_receives_its_own_record() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let alias = dir.path().join("alias");
    fs::create_dir(&source).unwrap();
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    for parent in [&source, &alias] {
        let mut journal = Journal::new(false, 1);
        journal.root = Some(parent.join("missing/odyssey/local"));
        journal.begin(Action::Copy, &source, Some(&dir.path().join("out")));
        assert!(!source.join("missing").exists());
        assert!(journal.finish());
    }
}

#[test]
fn invalid_next_item_retires_prior_record() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let mut journal = Journal::new(false, 2);
    journal.root = Some(state.clone());
    journal.begin(Action::Trash, &dir.path().join("first"), None);
    assert!(journal.record.is_some());
    journal.begin(Action::Trash, Path::new("invalid"), None);
    drop(journal);
    assert!(load_at(&state).unwrap().is_empty());
}

#[test]
fn unsupported_versions_do_not_hide_older_records() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let mut log = Journal::new(false, 1);
    log.root = Some(state.clone());
    log.begin(Action::Trash, &dir.path().join("source"), None);
    let payload = log.data.clone();
    drop(log);
    for _ in 0..32 {
        drop(Record::create(&state, &payload).unwrap());
    }
    let entries = store::load(&state).unwrap();
    for (mut record, _) in entries {
        record.replace(b"ODL2").unwrap();
    }
    assert_eq!(load_at(&state).unwrap().len(), 1);
}

#[test]
fn restart_revalidates_both_endpoints_and_never_replaces_targets() {
    use crate::{
        jobs::Jobs,
        transfer::{Batch, Request},
    };
    use std::{
        os::unix::fs::symlink,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    for case in [
        "unchanged",
        "edited",
        "reused",
        "redirected",
        "present",
        "dangling",
        "stale retry",
        "completed",
        "failed",
    ] {
        let fixture = tempfile::tempdir_in("/dev/shm").unwrap();
        let root = fixture.path();
        let state = root.join("state");
        let source = root.join("source");
        let folder = root.join("out");
        let target = folder.join("source");
        fs::create_dir(&folder).unwrap();
        fs::write(&source, b"old version").unwrap();
        let mut journal = Journal::new(false, 1);
        journal.root = Some(state.clone());
        journal.begin(Action::Copy, &source, Some(&target));
        let cancel = AtomicBool::new(false);
        // Stop at first progress after descriptor checks, except when
        // exercising the actual publication and subsequent removal.
        let result = Batch::default().transfer_checked(
            &source,
            (&folder, "source".as_ref()),
            &cancel,
            &mut |_, _| cancel.store(case != "completed", std::sync::atomic::Ordering::Relaxed),
            Request::TrackedCopy(
                &mut |_| {
                    if case == "stale retry" {
                        Err(io::Error::other("source changed"))
                    } else {
                        Ok(())
                    }
                },
                &mut journal,
                &mut crate::undo::Batch::default(),
            ),
        );
        if case == "completed" {
            result.unwrap();
            journal.outcome(true);
            fs::remove_file(&target).unwrap();
        } else {
            assert!(result.is_err());
            if case == "failed" {
                journal.outcome(false);
            }
        }
        assert!(!target.exists());
        drop(journal);
        let record = load_at(&state).unwrap().pop().unwrap();
        let jobs = Jobs::default();
        if matches!(case, "stale retry" | "completed" | "failed")
            || fs::metadata(&source).unwrap().created().is_err()
        {
            assert!(!record.can_restart());
            assert!(jobs.restart_copy(&record).is_err());
            assert!(jobs.snapshots().is_empty());
            continue;
        }
        assert!(record.can_restart());
        match case {
            "edited" => fs::write(&source, b"new version").unwrap(),
            "reused" => {
                fs::rename(&source, root.join("previous")).unwrap();
                fs::write(&source, b"old version").unwrap();
            }
            "redirected" => {
                fs::rename(&folder, root.join("previous")).unwrap();
                let replacement = root.join("replacement");
                fs::create_dir(&replacement).unwrap();
                symlink(replacement, &folder).unwrap();
            }
            "present" => fs::write(&target, b"somebody else's").unwrap(),
            "dangling" => symlink("missing", &target).unwrap(),
            _ => {}
        }
        let finished = |id| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !jobs.is_idle() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            jobs.snapshots()
                .into_iter()
                .find(|job| job.id == id)
                .unwrap()
        };
        let id = jobs.restart_copy(&record).unwrap();
        let snapshot = finished(id);
        assert_eq!(snapshot.failed, usize::from(case != "unchanged"), "{case}");
        assert_eq!(snapshot.completed, usize::from(case == "unchanged"));
        match case {
            "unchanged" => assert_eq!(fs::read(&target).unwrap(), b"old version"),
            "present" => {
                assert_eq!(fs::read(&target).unwrap(), b"somebody else's");
                let previous = root.join("previous");
                fs::rename(&folder, &previous).unwrap();
                fs::create_dir(&folder).unwrap();
                let retry = jobs.retry_copy(id).unwrap();
                assert_eq!(finished(retry).failed, 1);
                assert!(
                    jobs.errors(retry, 0, 1)[0]
                        .1
                        .contains("Destination folder changed")
                );
                assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
                assert_eq!(
                    fs::read(previous.join("source")).unwrap(),
                    b"somebody else's"
                );
            }
            "dangling" => assert_eq!(fs::read_link(&target).unwrap(), Path::new("missing")),
            _ => assert!(fs::symlink_metadata(&target).is_err()),
        }
        assert!(source.is_file());
    }
}
