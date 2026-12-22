use super::tests::wait_idle;
use super::*;
use crate::{jobs::Jobs, transfer::Action};
use std::os::unix::{ffi::OsStrExt, fs::symlink};

#[test]
fn moves_preserve_edits_links_and_nested_folders_and_retry_only_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let out = root.path().join("out");
    fs::create_dir_all(src.join("folder")).unwrap();
    fs::create_dir(&out).unwrap();
    fs::write(src.join("folder/inside"), "nested").unwrap();
    fs::write(src.join("note"), "data").unwrap();
    fs::write(src.join("skip"), "old").unwrap();
    fs::write(out.join("skip"), "occupied").unwrap();
    symlink("missing", src.join("link")).unwrap();
    let jobs = Jobs::default();
    jobs.enqueue_transfer(
        ["note", "skip", "link", "folder"].map(|name| src.join(name)),
        out.clone(),
        Action::Move,
    )
    .unwrap();
    wait_idle(&jobs);
    let undo = jobs.latest_undo().unwrap();
    assert_eq!((undo.title(), undo.len()), ("Undo Move", 3));
    assert!(!undo.details().contains("skip"));
    fs::write(out.join("note"), "edited").unwrap();
    fs::write(src.join("note"), "taken").unwrap();
    jobs.undo(&undo).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(src.join("folder/inside")).unwrap(), b"nested");
    assert_eq!(
        fs::read_link(src.join("link")).unwrap(),
        Path::new("missing")
    );
    assert_eq!(fs::read(src.join("note")).unwrap(), b"taken");
    assert_eq!(fs::read(out.join("note")).unwrap(), b"edited");
    let retry = jobs.latest_undo().unwrap();
    assert_eq!(retry.len(), 1);
    assert_eq!(jobs.latest_redo().unwrap().len(), 2);
    fs::remove_file(src.join("note")).unwrap();
    jobs.undo(&retry).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(src.join("note")).unwrap(), b"edited");
    for expected in [1, 2] {
        let redo = jobs.latest_redo().unwrap();
        assert_eq!((redo.title(), redo.len()), ("Redo Move", expected));
        assert!(jobs.undo(&redo).is_err());
        jobs.redo(&redo).unwrap();
        wait_idle(&jobs);
        assert!(jobs.redo(&redo).is_err());
    }
    assert!(out.join("link").is_symlink());
    assert_eq!(fs::read(out.join("folder/inside")).unwrap(), b"nested");
    assert_eq!(fs::read(out.join("note")).unwrap(), b"edited");
    assert_eq!(fs::read(out.join("skip")).unwrap(), b"occupied");
    assert_eq!(fs::read(src.join("skip")).unwrap(), b"old");
}

#[test]
fn replay_checks_both_parents_and_the_item_even_with_hard_links() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let out = root.path().join("out");
    let parked = root.path().join("parked");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&out).unwrap();
    let a = src.join("a");
    let b = out.join("a");
    fs::write(&a, "original").unwrap();
    let jobs = Jobs::default();
    jobs.enqueue_transfer([a.clone()], out.clone(), Action::Move)
        .unwrap();
    wait_idle(&jobs);
    fs::rename(&out, &parked).unwrap();
    fs::create_dir(&out).unwrap();
    fs::hard_link(parked.join("a"), &b).unwrap();
    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
    wait_idle(&jobs);
    assert!(!a.exists() && b.exists());
    fs::remove_file(&b).unwrap();
    fs::remove_dir(&out).unwrap();
    fs::rename(&parked, &out).unwrap();
    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
    wait_idle(&jobs);
    fs::rename(&src, &parked).unwrap();
    fs::create_dir(&src).unwrap();
    fs::hard_link(parked.join("a"), &a).unwrap();
    jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
    wait_idle(&jobs);
    assert!(!b.exists() && a.exists());
    fs::remove_file(&a).unwrap();
    fs::remove_dir(&src).unwrap();
    fs::rename(&parked, &src).unwrap();
    fs::remove_file(&a).unwrap();
    fs::write(&a, "replacement").unwrap();
    jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(&a).unwrap(), b"replacement");
    assert!(!b.exists());
    assert_eq!(jobs.latest_redo().unwrap().title(), "Retry Redo");
}

#[test]
fn redo_restores_dependency_order_and_full_history_capacity() {
    let root = tempfile::tempdir().unwrap();
    let file = |name: &str| root.path().join(name);
    let jobs = Jobs::default();
    for i in 1..MAX_BATCHES {
        fs::write(file("before"), "prior").unwrap();
        jobs.remember(Batch::rename(file("before"), file(&i.to_string())).unwrap());
    }
    fs::write(file("a"), "one").unwrap();
    fs::write(file("c"), "two").unwrap();
    let mut batch = Batch::default();
    for (from, to) in [("a", "b"), ("c", "a")] {
        batch
            .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
            .unwrap();
    }
    jobs.remember(batch);
    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
    wait_idle(&jobs);
    let redo = jobs.latest_redo().unwrap();
    jobs.redo(&redo).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(file("b")).unwrap(), b"one");
    assert_eq!(fs::read(file("a")).unwrap(), b"two");
    let mut count = 0;
    while let Some(batch) = jobs.latest_undo() {
        count += 1;
        jobs.forget_undo(&batch).unwrap();
    }
    assert_eq!(count, MAX_BATCHES);
}

#[test]
fn conflicts_can_be_resolved_in_app_and_new_edits_clear_normal_redo() {
    let root = tempfile::tempdir().unwrap();
    let file = |name: &str| root.path().join(name);
    let jobs = Jobs::default();
    fs::write(file("a"), "one").unwrap();
    jobs.remember(Batch::rename(file("a"), file("b")).unwrap());
    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
    wait_idle(&jobs);
    fs::write(file("b"), "two").unwrap();
    jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
    wait_idle(&jobs);
    let old = jobs.latest_redo().unwrap();
    assert_eq!(old.title(), "Retry Redo");
    jobs.remember(Batch::rename(file("b"), file("other")).unwrap());
    assert!(jobs.redo(&old).is_err());
    jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(file("b")).unwrap(), b"one");
    assert_eq!(fs::read(file("other")).unwrap(), b"two");
    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
    wait_idle(&jobs);
    let old = jobs.latest_redo().unwrap();
    jobs.remember(Batch::rename(file("a"), file("new")).unwrap());
    assert!(jobs.latest_redo().is_none());
    assert!(jobs.redo(&old).is_err());
}

#[test]
fn coverage_is_bounded_and_paths_cannot_add_fake_review_lines() {
    let root = tempfile::tempdir().unwrap();
    let mut batch = Batch::default();
    for i in 0..=MAX_ITEMS {
        let before = root
            .path()
            .join(std::ffi::OsStr::from_bytes(b"line\nRename \xff"));
        fs::write(&before, "one").unwrap();
        batch
            .rename_checked(
                &RenameSource::read(before).unwrap(),
                root.path().join(i.to_string()),
            )
            .unwrap();
    }
    assert_eq!((batch.len(), batch.omitted()), (MAX_ITEMS, 1));
    assert_eq!(batch.details().lines().count(), MAX_ITEMS);
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn trash_redo_rechecks_restored_items_and_records_the_new_payload() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::trash_redo_rechecks_restored_items_and_records_the_new_payload",
        |home| {
            let original = home.join("data");
            fs::write(&original, "preserved").unwrap();
            let jobs = Jobs::default();
            jobs.enqueue_trash([original.clone()].into_iter()).unwrap();
            wait_idle(&jobs);
            for _ in 0..2 {
                let undo = jobs.latest_undo().unwrap();
                assert_eq!(undo.title(), "Undo Move to Trash");
                jobs.undo(&undo).unwrap();
                wait_idle(&jobs);
                assert_eq!(fs::read(&original).unwrap(), b"preserved");
                let redo = jobs.latest_redo().unwrap();
                assert_eq!(redo.title(), "Redo Move to Trash");
                jobs.redo(&redo).unwrap();
                wait_idle(&jobs);
                assert!(!original.exists());
            }
            jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
            wait_idle(&jobs);
            fs::rename(&original, home.join("renamed")).unwrap();
            fs::write(&original, "replacement").unwrap();
            jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
            wait_idle(&jobs);
            assert_eq!(fs::read(&original).unwrap(), b"replacement");
            assert_eq!(jobs.latest_redo().unwrap().title(), "Retry Redo");
        },
    );
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn mixed_move_records_only_same_volume_items() {
    let local = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir_in("/dev/shm").unwrap();
    assert_ne!(
        local.path().metadata().unwrap().dev(),
        other.path().metadata().unwrap().dev()
    );
    let out = local.path().join("out");
    fs::create_dir(&out).unwrap();
    let a = local.path().join("a");
    let b = other.path().join("b");
    fs::write(&a, "local").unwrap();
    fs::write(&b, "cross-volume").unwrap();
    let jobs = Jobs::default();
    jobs.enqueue_transfer([a.clone(), b.clone()], out.clone(), Action::Move)
        .unwrap();
    wait_idle(&jobs);
    assert_eq!(jobs.snapshots()[0].undo_omitted, 1);
    let batch = jobs.latest_undo().unwrap();
    assert_eq!((batch.len(), batch.omitted()), (1, 1));
    jobs.undo(&batch).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(&a).unwrap(), b"local");
    assert_eq!(fs::read(out.join("b")).unwrap(), b"cross-volume");
    assert!(!b.exists());
}
