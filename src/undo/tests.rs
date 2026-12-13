use super::*;
use crate::jobs::Jobs;
use gtk::{gio, glib, prelude::*};
use std::{
    os::unix::fs::symlink,
    time::{Duration, Instant},
};

fn wait_idle(jobs: &Jobs) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !jobs.is_idle() {
        assert!(Instant::now() < deadline, "operations queue did not drain");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn rename_receipts_follow_the_same_object_and_reject_replacements_and_conflicts() {
    let dir = glib::mkdtemp(std::env::temp_dir().join("odyssey-undo-XXXXXX")).unwrap();
    let a = dir.join("a");
    let b = dir.join("b");
    let c = dir.join("c");
    let jobs = Jobs::default();
    fs::write(&a, b"data").unwrap();
    jobs.remember(Batch::rename(a.clone(), b.clone()).unwrap());
    let first = jobs.latest_undo().unwrap();
    jobs.remember(Batch::rename(b.clone(), c.clone()).unwrap());
    assert!(jobs.undo(&first).is_err(), "outdated confirmation accepted");
    let second = jobs.latest_undo().unwrap();
    assert!(second.details().contains(c.to_str().unwrap()));
    jobs.undo(&second).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(&b).unwrap(), b"data");
    fs::write(&a, b"other").unwrap();
    let undo = jobs.undo(&first).unwrap();
    wait_idle(&jobs);
    assert!(jobs.errors(undo, 0, 1)[0].1.contains("F2"));
    assert_eq!(fs::read(&a).unwrap(), b"other");
    assert_eq!(fs::read(&b).unwrap(), b"data");
    assert!(jobs.latest_undo().is_none());

    let stale = Batch::rename(b.clone(), c.clone()).unwrap();
    fs::remove_file(&c).unwrap();
    fs::write(&c, b"same name").unwrap();
    assert!(stale.reverse(0).1.is_err());
    assert!(!b.exists());
    assert_eq!(fs::read(&c).unwrap(), b"same name");

    let folder = dir.join("folder");
    let moved = dir.join("moved");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old"), b"content").unwrap();
    let stale = Batch::rename(folder.join("old"), folder.join("new")).unwrap();
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::hard_link(moved.join("new"), folder.join("new")).unwrap();
    assert!(stale.reverse(0).1.is_err(), "parent was replaced");

    let link = dir.join("link");
    symlink("missing", &link).unwrap();
    let link_action = Batch::rename(link.clone(), b).unwrap();
    link_action.reverse(0).1.unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("missing"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn history_drops_old_actions_and_ignores_empty_results() {
    let dir = glib::mkdtemp(std::env::temp_dir().join("odyssey-undo-bound-XXXXXX")).unwrap();
    let mut history = History::default();
    history.push(Batch::default());
    assert!(history.latest().is_none());
    for i in 0..MAX_BATCHES + 2 {
        let path = dir.join("before");
        fs::write(&path, b"").unwrap();
        history.push(Batch::rename(path, dir.join(i.to_string())).unwrap());
    }
    assert_eq!(history.actions.len(), MAX_BATCHES);
    assert_eq!(history.items, MAX_BATCHES);
    for _ in 0..MAX_BATCHES {
        history.pop();
    }
    assert!(history.latest().is_none());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn partial_trash_undo_preserves_duplicates_and_rejects_reused_records() {
    crate::tests::in_private_trash_session(
        "undo::tests::partial_trash_undo_preserves_duplicates_and_rejects_reused_records",
        |home| {
            let jobs = Jobs::default();
            jobs.enqueue_trash([home.join("absent")].into_iter())
                .unwrap();
            wait_idle(&jobs);
            assert!(jobs.latest_undo().is_none());
            let left = home.join("left/name");
            let right = home.join("right/name");
            for (path, data) in [(&left, b"first"), (&right, b"other")] {
                fs::create_dir(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            }
            jobs.enqueue_trash([left.clone(), home.join("missing"), right.clone()].into_iter())
                .unwrap();
            wait_idle(&jobs);
            let batch = jobs.latest_undo().unwrap();
            let snapshot = &jobs.snapshots()[1];
            assert_eq!((snapshot.completed, snapshot.failed), (2, 1));
            assert_eq!(batch.len(), 2);
            assert!(batch.details().contains("left/name"));
            assert!(batch.details().contains("right/name"));
            assert!(!batch.details().contains("missing"));
            fs::write(&left, b"taken").unwrap();
            let undo = jobs.undo(&batch).unwrap();
            wait_idle(&jobs);
            assert_eq!(fs::read(&left).unwrap(), b"taken");
            assert_eq!(fs::read(&right).unwrap(), b"other");
            assert_eq!(jobs.errors(undo, 0, 1)[0].0, left);
            assert!(jobs.errors(undo, 0, 1)[0].1.contains("Restore"));
            assert!(jobs.latest_undo().is_none());

            jobs.enqueue_trash([right.clone()].into_iter()).unwrap();
            wait_idle(&jobs);
            let stale = jobs.latest_undo().unwrap();
            let Change::Trash(item) = &stale.items[0].change else {
                panic!()
            };
            let payload = item.payload.clone();
            // A different file manager restores and trashes the very same inode.
            item.undo(&right).unwrap();
            gio::File::for_path(&right)
                .trash(gio::Cancellable::NONE)
                .unwrap();
            assert_eq!(fs::read(&payload).unwrap(), b"other");
            let undo = jobs.undo(&stale).unwrap();
            wait_idle(&jobs);
            assert!(jobs.errors(undo, 0, 1)[0].1.contains("record has changed"));
            assert!(!right.exists());
            assert_eq!(fs::read(&payload).unwrap(), b"other");
        },
    );
}

#[test]
fn bulk_rename_rejects_shared_ctime_without_birth_times() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::write(&a, b"same").unwrap();
    fs::hard_link(&a, &b).unwrap();
    let fallback = [a, b].into_iter().map(|path| {
        // Simulate metadata without birth times on the test filesystem.
        let mut source = RenameSource::read(path)?;
        source.created = None;
        Ok(source)
    });
    assert!(RenameSource::selection(fallback).is_err());
}

#[test]
fn bulk_rename_reports_unverified_destination_without_an_undo_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    fs::write(&source, b"original").unwrap();
    let pins = Pins::open(&source).unwrap();
    fs::rename(&source, &target).unwrap();
    fs::remove_file(&target).unwrap();
    fs::write(&target, b"replacement").unwrap();
    let mut batch = Batch::default();
    let message = batch
        .record_rename(&source, target.clone(), pins)
        .unwrap_err()
        .to_string();
    assert!(
        message.contains(source.to_str().unwrap()) && message.contains(target.to_str().unwrap())
    );
    assert_eq!(batch.len(), 0);
    assert_eq!(fs::read(target).unwrap(), b"replacement");
}
