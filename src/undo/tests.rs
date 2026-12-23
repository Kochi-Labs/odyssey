use super::*;
use crate::jobs::Jobs;
use gtk::{gio, glib, prelude::*};
use std::{
    os::unix::fs::symlink,
    time::{Duration, Instant},
};

pub(super) fn wait_idle(jobs: &Jobs) {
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
    let retry = jobs
        .latest_undo()
        .expect("conflicting rename lost its retry");
    assert!(jobs.undo(&first).is_err(), "old confirmation accepted");
    fs::remove_file(&a).unwrap();
    jobs.undo(&retry).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(&a).unwrap(), b"data");
    assert!(jobs.latest_undo().is_none());

    fs::rename(&a, &b).unwrap();
    let stale = Batch::rename(b.clone(), c.clone()).unwrap();
    fs::remove_file(&c).unwrap();
    fs::write(&c, b"same name").unwrap();
    assert!(stale.reverse(0, |_| panic!("unexpected commit")).1.is_err());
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
    assert!(
        stale.reverse(0, |_| panic!("unexpected commit")).1.is_err(),
        "parent was replaced"
    );

    let link = dir.join("link");
    symlink("missing", &link).unwrap();
    let link_action = Batch::rename(link.clone(), b).unwrap();
    link_action.reverse(0, |_| {}).1.unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("missing"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn restored_payload_leaves_history_even_if_record_cleanup_fails() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let original = root.join("item");
    let payload = root.join("files/item");
    let info = root.join("info");
    fs::create_dir(root.join("files")).unwrap();
    fs::create_dir(&info).unwrap();
    fs::write(info.join("item.trashinfo"), b"info").unwrap();
    fs::write(&original, b"contents").unwrap();
    let pins = Pins::open(&original).unwrap();
    fs::rename(&original, &payload).unwrap();
    let mut batch = Batch::default();
    batch.remember(Item {
        original: original.clone(),
        pins,
        change: Change::Trash(TrashItem::from_payload(original.clone(), payload).unwrap()),
    });
    let mut history = History::default();
    history.push(batch);
    let receipt = history.latest().unwrap().clone();
    history.begin(false);
    let (_, result) = receipt.reverse(0, |inverse| {
        history.completed(&receipt, 0, inverse);
        // Force ENOTDIR between publication and the cleanup identity check.
        fs::rename(&info, root.join("old-info")).unwrap();
        fs::write(&info, []).unwrap();
    });
    let warning = result.unwrap_err().to_string();
    assert!(warning.contains("could not be cleaned up"));
    assert!(!warning.contains("Retry Undo"));
    assert!(history.latest().is_none());
    assert_eq!(fs::read(original).unwrap(), b"contents");
}

#[test]
fn retry_only_reverses_conflicting_renames_and_preserves_order() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let jobs = Jobs::default();
    fs::write(file("a"), b"first").unwrap();
    fs::write(file("c"), b"second").unwrap();
    let mut batch = Batch::default();
    for (from, to) in [("a", "b"), ("c", "a")] {
        batch
            .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
            .unwrap();
    }
    jobs.remember(batch);
    let receipt = jobs.latest_undo().unwrap();
    jobs.undo(&receipt).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(file("a")).unwrap(), b"first");
    assert_eq!(fs::read(file("c")).unwrap(), b"second");
    assert!(jobs.latest_undo().is_none());

    let mut batch = Batch::default();
    for (from, to) in [("a", "b"), ("c", "d")] {
        batch
            .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
            .unwrap();
    }
    jobs.remember(batch);
    fs::write(file("c"), b"taken").unwrap();
    let receipt = jobs.latest_undo().unwrap();
    jobs.undo(&receipt).unwrap();
    wait_idle(&jobs);
    let retry = jobs.latest_undo().unwrap();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry.items[0].original, file("c"));
    assert_eq!(fs::read(file("c")).unwrap(), b"taken");
    fs::remove_file(file("c")).unwrap();
    jobs.undo(&retry).unwrap();
    wait_idle(&jobs);
    assert_eq!(jobs.snapshots().last().unwrap().completed, 1);
    assert_eq!(fs::read(file("c")).unwrap(), b"second");
    assert!(jobs.latest_undo().is_none());
}

#[test]
fn forgetting_a_stuck_retry_reveals_older_undo_without_touching_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let jobs = Jobs::default();
    fs::write(file("a"), b"first").unwrap();
    fs::write(file("c"), b"second").unwrap();
    jobs.remember(Batch::rename(file("a"), file("b")).unwrap());
    let first = jobs.latest_undo().unwrap();
    jobs.remember(Batch::rename(file("c"), file("d")).unwrap());
    let second = jobs.latest_undo().unwrap();
    fs::write(file("c"), b"taken").unwrap();
    jobs.undo(&second).unwrap();
    wait_idle(&jobs);
    let pending = jobs.latest_undo().unwrap();
    assert_eq!(pending.title(), "Retry Undo");
    assert!(jobs.forget_undo(&first).is_err());
    assert!(jobs.forget_undo(&second).is_err());
    jobs.forget_undo(&pending).unwrap();
    assert_eq!(fs::read(file("c")).unwrap(), b"taken");
    assert_eq!(fs::read(file("d")).unwrap(), b"second");
    assert!(jobs.forget_undo(&pending).is_err());
    jobs.undo(&first).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(file("a")).unwrap(), b"first");
    assert!(jobs.latest_undo().is_none());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn review_can_forget_a_newer_step_then_retry_an_older_conflict() {
    crate::tests::in_private_trash_session(
        "undo::tests::review_can_forget_a_newer_step_then_retry_an_older_conflict",
        |home| {
            gtk::init().unwrap();
            let jobs = Jobs::default();
            let original = home.join("original");
            let renamed = home.join("renamed");
            let conflict = home.join("conflict");
            fs::write(&original, b"first").unwrap();
            jobs.remember(Batch::rename(original.clone(), renamed.clone()).unwrap());
            fs::write(&original, b"second").unwrap();
            jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
            wait_idle(&jobs);
            jobs.remember(Batch::rename(original.clone(), conflict.clone()).unwrap());
            let window = gtk::Window::new();
            let undo = button(&jobs);
            window.set_child(Some(&undo.widget));
            window.present();
            let review = |title: &str| {
                undo.update(&jobs);
                assert_eq!(undo.widget.label().as_deref(), Some(title));
                undo.widget.emit_clicked();
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some(title))
                    .unwrap()
            };
            review("Undo Rename").response(gtk::ResponseType::Cancel);
            let dialog = review("Undo Rename");
            let forget = dialog
                .widget_for_response(gtk::ResponseType::Reject)
                .and_downcast::<gtk::Button>()
                .unwrap();
            assert_eq!(forget.label().as_deref(), Some("Forget Undo"));
            forget.emit_clicked();
            assert!(!original.exists());
            review("Retry Undo").response(gtk::ResponseType::Accept);
            wait_idle(&jobs);
            assert_eq!(fs::read(&original).unwrap(), b"first");
            assert_eq!(fs::read(&conflict).unwrap(), b"second");
            assert!(!renamed.exists());
            assert!(jobs.latest_undo().is_none());
            window.close();
        },
    );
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
        history.pop(false);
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
            assert!(
                jobs.enqueue_trash([home.join("absent")].into_iter())
                    .is_err()
            );
            assert!(jobs.latest_undo().is_none());
            let left = home.join("left/name");
            let right = home.join("right/name");
            for (path, data) in [(&left, b"first"), (&right, b"other")] {
                fs::create_dir(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            }
            let paths = [left.clone(), home.join("missing"), right.clone()];
            fs::write(&paths[1], "missing").unwrap();
            let review = trash::review::Review::capture_drop(
                &paths,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            fs::remove_file(&paths[1]).unwrap();
            jobs.enqueue_reviewed_trash(paths.into_iter(), review)
                .unwrap();
            wait_idle(&jobs);
            let batch = jobs.latest_undo().unwrap();
            let snapshot = &jobs.snapshots()[0];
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
            let retry = jobs.latest_undo().unwrap();
            assert_eq!(retry.len(), 1);
            assert_eq!(retry.items[0].original, left);
            fs::remove_file(&left).unwrap();
            jobs.undo(&retry).unwrap();
            wait_idle(&jobs);
            assert_eq!(fs::read(&left).unwrap(), b"first");
            assert!(jobs.latest_undo().is_none());

            jobs.enqueue_trash([right.clone()].into_iter()).unwrap();
            wait_idle(&jobs);
            let stale = jobs.latest_undo().unwrap();
            let Change::Trash(item) = &stale.items[0].change else {
                panic!()
            };
            let payload = item.payload.clone();
            // A different file manager restores and trashes the very same inode.
            item.undo(&right, || {}).unwrap();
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
        .record_rename(&source, target.clone(), pins, None)
        .unwrap_err()
        .to_string();
    assert!(
        message.contains(source.to_str().unwrap()) && message.contains(target.to_str().unwrap())
    );
    assert_eq!(batch.len(), 0);
    assert_eq!(fs::read(target).unwrap(), b"replacement");
}
