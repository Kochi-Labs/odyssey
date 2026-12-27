use super::tests::wait_idle;
use super::*;
use crate::transfer::siblings::{Kind, Plan};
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
    for i in 0..101 {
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
    assert_eq!((batch.len(), batch.omitted()), (100, 1));
    assert_eq!(batch.details().lines().count(), 100);
    assert!(
        !batch
            .details()
            .contains(&format!("{:?}", root.path().join("0")))
    );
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

#[test]
fn undo_new_folder_rejects_nonempty_replacements_links_and_moved_parents() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("folder");
    let moved = root.path().join("moved");
    fs::create_dir(&folder).unwrap();
    let name = Path::new("New\nFolder");
    let path = folder.join(name);
    let batch = Batch::create_folder(&folder, name).unwrap();
    assert_eq!(batch.title(), "Undo New Folder");
    assert_eq!(batch.details().lines().count(), 1);
    assert!(batch.details().contains("to Trash"));
    let reject = || {
        batch
            .reverse(0, |_| panic!("unexpected commit"))
            .1
            .unwrap_err()
    };
    fs::write(path.join(".hidden"), b"keep").unwrap();
    assert!(reject().to_string().contains("no longer empty"));
    assert_eq!(fs::read(path.join(".hidden")).unwrap(), b"keep");
    fs::remove_file(path.join(".hidden")).unwrap();
    let old = folder.join("old");
    fs::rename(&path, &old).unwrap();
    fs::create_dir(&path).unwrap();
    reject();
    assert!(path.is_dir() && old.is_dir());
    fs::remove_dir(&path).unwrap();
    symlink(&old, &path).unwrap();
    reject();
    assert!(path.is_symlink() && old.is_dir());
    fs::remove_file(&path).unwrap();
    fs::rename(&old, &path).unwrap();
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::rename(moved.join(name), &path).unwrap();
    reject();
    assert!(path.is_dir());
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn new_folder_undo_keeps_the_same_inode_and_redo_recovers_from_conflicts() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::new_folder_undo_keeps_the_same_inode_and_redo_recovers_from_conflicts",
        |home| {
            let jobs = Jobs::default();
            let name = Path::new("Project");
            let path = home.join(name);
            jobs.remember(Batch::create_folder(home, name).unwrap());
            let initial = path.metadata().unwrap();
            for _ in 0..2 {
                let undo = jobs.latest_undo().unwrap();
                assert_eq!(undo.title(), "Undo New Folder");
                jobs.undo(&undo).unwrap();
                wait_idle(&jobs);
                assert!(!path.exists());
                let redo = jobs.latest_redo().unwrap();
                assert_eq!(redo.title(), "Redo New Folder");
                assert!(redo.details().contains("from Trash"));
                let Change::RestoreNewFolder(item) = &redo.items[0].change else {
                    panic!("missing receipt")
                };
                let payload = item.payload.clone();
                assert_eq!(payload.metadata().unwrap().ino(), initial.ino());

                // Refuse a later occupant and leave the recorded payload intact.
                fs::write(&path, b"occupied").unwrap();
                jobs.redo(&redo).unwrap();
                wait_idle(&jobs);
                assert_eq!(fs::read(&path).unwrap(), b"occupied");
                fs::remove_file(&path).unwrap();
                let retry = jobs.latest_redo().unwrap();
                assert_eq!(retry.title(), "Retry Redo");
                fs::write(payload.join("new"), b"unexpected").unwrap();
                jobs.redo(&retry).unwrap();
                wait_idle(&jobs);
                assert!(!path.exists());
                assert_eq!(fs::read(payload.join("new")).unwrap(), b"unexpected");
                fs::remove_file(payload.join("new")).unwrap();
                jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
                wait_idle(&jobs);
                let restored = path.metadata().unwrap();
                assert_eq!(
                    (restored.ino(), restored.mode()),
                    (initial.ino(), initial.mode())
                );
                assert!(!payload.exists());
            }
        },
    );
}

#[test]
fn queued_copy_bounds_receipts_and_drops_writable_descriptors() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    fs::create_dir(&out).unwrap();
    let mut paths = Vec::new();
    for n in 0..=MAX_ITEMS {
        let path = root.path().join(format!("item{n}"));
        fs::write(&path, b"original").unwrap();
        paths.push(path);
    }
    let folder = root.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let link = root.path().join("link");
    symlink("item0", &link).unwrap();
    paths.extend([folder, link]);
    let jobs = Jobs::default();
    jobs.enqueue_transfer(paths.clone(), out.clone(), Action::Copy)
        .unwrap();
    wait_idle(&jobs);
    let batch = jobs.latest_undo().unwrap();
    assert_eq!((batch.len(), batch.omitted()), (MAX_ITEMS, 3));
    assert_eq!(batch.parents.len(), 1);
    assert_eq!(batch.items.front().unwrap().original, out.join("item1"));
    for item in &batch.items {
        let flags = rustix::fs::fcntl_getfl(item.pins.item.as_ref()).unwrap();
        assert!(flags.contains(rustix::fs::OFlags::PATH));
    }
    assert!(out.join("folder").is_dir());
    assert!(out.join("link").is_symlink());

    Plan::prepare(root.path(), paths.into_iter(), Kind::Duplicate)
        .unwrap()
        .submit(&jobs)
        .unwrap();
    wait_idle(&jobs);
    let batch = jobs.latest_undo().unwrap();
    assert_eq!((batch.len(), batch.omitted()), (MAX_ITEMS, 3));
    assert_eq!(jobs.snapshots().last().unwrap().undo_omitted, 3);
    assert_eq!(batch.parents.len(), 1);
    assert_eq!(
        batch.items.front().unwrap().original,
        root.path().join("Copy of item1")
    );
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn duplicate_replays_only_verified_files_and_preserves_unrelated_entries() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::duplicate_replays_only_verified_files_and_preserves_unrelated_entries",
        |home| {
            let paths = ["note", "collision", "link", "folder"].map(|name| home.join(name));
            fs::write(&paths[0], b"original").unwrap();
            fs::write(&paths[1], b"source").unwrap();
            symlink("missing", &paths[2]).unwrap();
            fs::create_dir(&paths[3]).unwrap();
            let occupied = home.join("Copy of note");
            fs::write(&occupied, b"previous").unwrap();
            let plan = Plan::prepare(home, paths.iter().cloned(), Kind::Duplicate).unwrap();
            let collision = home.join("Copy of collision");
            fs::write(&collision, b"taken").unwrap();
            let jobs = Jobs::default();
            plan.submit(&jobs).unwrap();
            wait_idle(&jobs);
            let result = &jobs.snapshots()[0];
            assert_eq!(
                (result.completed, result.failed, result.undo_omitted),
                (3, 1, 2)
            );
            let duplicate = home.join("Copy 2 of note");
            let undo = jobs.latest_undo().unwrap();
            assert_eq!(undo.len(), 1);
            assert_eq!(undo.items[0].original, duplicate);
            fs::write(&paths[0], b"changed source").unwrap();
            jobs.undo(&undo).unwrap();
            wait_idle(&jobs);
            assert!(!duplicate.exists());
            assert_eq!(fs::read(&paths[0]).unwrap(), b"changed source");
            assert_eq!(fs::read(&occupied).unwrap(), b"previous");
            assert_eq!(fs::read(&collision).unwrap(), b"taken");
            assert!(home.join("Copy of folder").is_dir());
            assert!(home.join("Copy of link").is_symlink());
            jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
            wait_idle(&jobs);
            assert_eq!(fs::read(&duplicate).unwrap(), b"original");
            fs::write(&duplicate, b"edited duplicate").unwrap();
            jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
            wait_idle(&jobs);
            assert_eq!(jobs.snapshots().last().unwrap().failed, 1);
            assert_eq!(fs::read(&duplicate).unwrap(), b"edited duplicate");
        },
    );
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn copy_undo_checks_versions_and_redo_restores_only_the_recorded_payload() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::copy_undo_checks_versions_and_redo_restores_only_the_recorded_payload",
        |home| {
            let source = home.join("file");
            let out = home.join("copies");
            let copy = out.join("file");
            fs::create_dir(&out).unwrap();
            fs::write(&source, b"original").unwrap();
            let jobs = Jobs::default();
            jobs.enqueue_transfer([source.clone()], out, Action::Copy)
                .unwrap();
            wait_idle(&jobs);
            let initial = copy.metadata().unwrap();
            fs::write(&source, b"new version").unwrap();
            for round in 0..2 {
                let undo = jobs.latest_undo().unwrap();
                assert_eq!(undo.title(), "Undo Copy");
                // The pin must follow the published name into Trash, even
                // when the worker originally created an anonymous temporary file.
                let pin = &undo.items[0].pins.item;
                assert_eq!(
                    fs::read_link(fd_path(pin)).unwrap(),
                    copy.canonicalize().unwrap()
                );
                assert!(undo.details().contains("to Trash"));
                jobs.undo(&undo).unwrap();
                wait_idle(&jobs);
                assert!(!copy.exists());
                let redo = jobs.latest_redo().unwrap();
                assert_eq!(redo.title(), "Redo Copy");
                let Change::RestoreCopy(receipt) = &redo.items[0].change else {
                    panic!("missing copy receipt");
                };
                let payload = &receipt.0.payload;
                assert_eq!(payload.metadata().unwrap().ino(), initial.ino());
                if round == 1 {
                    fs::write(payload, b"modified after Undo").unwrap();
                    jobs.redo(&redo).unwrap();
                    wait_idle(&jobs);
                    assert!(!copy.exists());
                    assert_eq!(fs::read(payload).unwrap(), b"modified after Undo");
                    assert_eq!(jobs.latest_redo().unwrap().title(), "Retry Redo");
                    break;
                }
                fs::write(&copy, b"occupied").unwrap();
                jobs.redo(&redo).unwrap();
                wait_idle(&jobs);
                assert_eq!(fs::read(&copy).unwrap(), b"occupied");
                fs::remove_file(&copy).unwrap();
                let retry = jobs.latest_redo().unwrap();
                assert_eq!(retry.title(), "Retry Redo");
                jobs.redo(&retry).unwrap();
                wait_idle(&jobs);
                assert_eq!(copy.metadata().unwrap().ino(), initial.ino());
                assert_eq!(fs::read(&copy).unwrap(), b"original");
                assert_eq!(fs::read(&source).unwrap(), b"new version");
            }
        },
    );
}

#[test]
fn copy_receipts_reject_edits_links_and_replaced_names_or_folders() {
    use std::os::unix::fs::PermissionsExt;
    for case in ["edit", "mode", "link", "name", "folder"] {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("file");
        let out = root.path().join("out");
        let copy = out.join("file");
        let moved = root.path().join("moved");
        fs::create_dir(&out).unwrap();
        fs::write(&source, b"original").unwrap();
        let jobs = Jobs::default();
        jobs.enqueue_transfer([source], out.clone(), Action::Copy)
            .unwrap();
        wait_idle(&jobs);
        let undo = jobs.latest_undo().unwrap();
        let item = &undo.items[0];
        let Change::Copy(version) = &item.change else {
            panic!("expected copy")
        };
        version.verify(&item.pins, &copy, &copy, false).unwrap();
        match case {
            "edit" => {
                fs::write(&copy, b"modified").unwrap();
                fs::File::open(&copy)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
            }
            "mode" => {
                let mode = copy.metadata().unwrap().mode() ^ 0o100;
                fs::set_permissions(&copy, fs::Permissions::from_mode(mode)).unwrap();
            }
            "link" => fs::hard_link(&copy, moved).unwrap(),
            "name" => {
                fs::rename(&copy, moved).unwrap();
                fs::write(&copy, b"original").unwrap();
            }
            "folder" => {
                fs::rename(&out, &moved).unwrap();
                fs::create_dir(&out).unwrap();
                fs::rename(moved.join("file"), &copy).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            version.verify(&item.pins, &copy, &copy, false).is_err(),
            "{case}"
        );
        assert!(copy.exists());
    }
}

#[test]
fn copy_receipt_rejects_a_substitution_before_the_name_is_pinned() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("output");
    let original = File::create(&path).unwrap();
    let staged = original.metadata().unwrap();
    fs::rename(&path, root.path().join("moved")).unwrap();
    let replacement = File::create(&path).unwrap();
    replacement
        .set_modified(staged.modified().unwrap())
        .unwrap();
    let parent = Arc::new(File::open(root.path()).unwrap());
    let mut batch = Batch::default();
    batch.copied(path.clone(), &parent, original, Some(staged));
    assert_eq!((batch.len(), batch.omitted()), (0, 1));
    assert_eq!(
        path.metadata().unwrap().ino(),
        replacement.metadata().unwrap().ino()
    );
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn queued_trash_refuses_replacements_at_and_below_the_undo_limit() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::queued_trash_refuses_replacements_at_and_below_the_undo_limit",
        |home| {
            for size in [1, MAX_ITEMS] {
                let paths = (0..size)
                    .map(|n| home.join(format!("file-{size}-{n}")))
                    .collect::<Vec<_>>();
                for path in &paths {
                    fs::write(path, b"original").unwrap();
                }
                let jobs = Jobs::default();
                let (release, barrier) = std::sync::mpsc::channel();
                jobs.enqueue_operation(
                    crate::jobs::Operation::Trash,
                    [home.join("barrier")],
                    move |_, _, _| {
                        barrier
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .map_err(io::Error::other)
                    },
                )
                .unwrap();
                let job = jobs.enqueue_trash(paths.clone().into_iter()).unwrap();
                assert!(
                    jobs.snapshots()
                        .iter()
                        .any(|j| j.id == job && j.phase == crate::jobs::Phase::Queued)
                );
                let parked = home.join(format!("saved-{size}"));
                fs::rename(&paths[0], &parked).unwrap();
                fs::write(&paths[0], b"replacement").unwrap();
                release.send(()).unwrap();
                wait_idle(&jobs);
                assert_eq!(fs::read(&parked).unwrap(), b"original");
                assert_eq!(fs::read(&paths[0]).unwrap(), b"replacement");
                assert_eq!(jobs.errors(job, 0, 1)[0].0, paths[0]);
                assert_eq!(jobs.snapshots().last().unwrap().completed, size - 1);
                assert_eq!(jobs.latest_undo().map_or(0, |batch| batch.len()), size - 1);
            }
        },
    );
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn copy_undo_follows_only_our_own_verified_renames() {
    crate::tests::in_private_trash_session(
        "undo::replay_tests::copy_undo_follows_only_our_own_verified_renames",
        |home| {
            for edit in ["none", "before", "between", "after"] {
                let source = home.join("source");
                let out = home.join(edit);
                let copy = out.join("source");
                let renamed = out.join("renamed");
                fs::create_dir(&out).unwrap();
                fs::write(&source, b"original").unwrap();
                let jobs = Jobs::default();
                jobs.enqueue_transfer([source], out, Action::Copy).unwrap();
                wait_idle(&jobs);
                let original_time = copy.metadata().unwrap().modified().unwrap();
                // Even an equal-length rewrite with the original mtime is an external edit.
                let change = |path: &Path| {
                    fs::write(path, b"modified").unwrap();
                    File::options()
                        .write(true)
                        .open(path)
                        .unwrap()
                        .set_modified(original_time)
                        .unwrap();
                };
                std::thread::sleep(std::time::Duration::from_millis(10));
                if edit == "before" {
                    change(&copy);
                }
                jobs.remember(Batch::rename(copy.clone(), renamed.clone()).unwrap());
                if edit == "between" {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    change(&renamed);
                }
                for _ in 0..2 {
                    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
                    wait_idle(&jobs);
                    assert!(copy.exists());
                    if edit == "after" {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        change(&copy);
                    }
                    jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
                    wait_idle(&jobs);
                    if edit != "none" {
                        assert_eq!(fs::read(&copy).unwrap(), b"modified");
                        assert_eq!(jobs.latest_undo().unwrap().title(), "Retry Undo");
                        break;
                    }
                    assert!(!copy.exists());
                    for _ in 0..2 {
                        jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
                        wait_idle(&jobs);
                    }
                    assert_eq!(fs::read(&renamed).unwrap(), b"original");
                }
            }
        },
    );
}

// Exercise a long-lived queue, rather than constructing a new history for
// each round. This is a private user profile, including the real GVfs Trash.
#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn sustained_replay_preserves_bytes_and_releases_evicted_pins() {
    use std::os::unix::ffi::OsStringExt;
    let cycles = std::env::var("ODYSSEY_REPLAY_CYCLES")
        .map(|s| s.parse::<usize>().expect("positive replay cycle count"))
        .unwrap_or(MAX_BATCHES + 1);
    assert!((1..=100_000).contains(&cycles));
    crate::tests::in_private_trash_session(
        "undo::replay_tests::sustained_replay_preserves_bytes_and_releases_evicted_pins",
        |home| {
            let root = home.join("queue");
            let dest = home.join("other");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&dest).unwrap();
            let sentinel = root.join("unrelated");
            fs::write(&sentinel, b"preserve").unwrap();
            let jobs = Jobs::default();
            let check = || {
                wait_idle(&jobs);
                let rows = jobs.snapshots();
                assert_eq!(rows.len(), 1);
                assert!(rows[0].complete(), "{:?}", rows[0]);
                jobs.dismiss(rows[0].id);
            };
            let pins = || {
                fs::read_dir("/proc/self/fd")
                    .unwrap()
                    .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
                    .filter(|path| path.starts_with(&root) || path.starts_with(&dest))
                    .count()
            };
            for i in 1..=cycles {
                let raw = std::ffi::OsString::from_vec(
                    [format!("résumé {i}-").as_bytes(), b"\xff"].concat(),
                );
                let source = root.join(&raw);
                let mut new = std::ffi::OsString::from("Copy of ");
                new.push(&raw);
                let duplicate = root.join(&new);
                let moved = dest.join(&new);
                let bytes = format!("contents {i}\0{}", "Z".repeat(i % 8192));
                fs::write(&source, &bytes).unwrap();
                Plan::prepare(&root, std::iter::once(source.clone()), Kind::Duplicate)
                    .unwrap()
                    .submit(&jobs)
                    .unwrap();
                check();
                assert_eq!(fs::read(&duplicate).unwrap(), bytes.as_bytes());
                fs::write(&source, b"later").unwrap();
                jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
                check();
                assert!(!duplicate.try_exists().unwrap());
                jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
                check();
                assert_eq!(fs::read(&duplicate).unwrap(), bytes.as_bytes());
                jobs.enqueue_transfer([duplicate.clone()], dest.clone(), Action::Move)
                    .unwrap();
                check();
                assert!(!duplicate.try_exists().unwrap());
                assert_eq!(fs::read(&moved).unwrap(), bytes.as_bytes());
                jobs.undo(&jobs.latest_undo().unwrap()).unwrap();
                check();
                assert!(!moved.try_exists().unwrap());
                assert_eq!(fs::read(&duplicate).unwrap(), bytes.as_bytes());
                assert_eq!(fs::read(&source).unwrap(), b"later");
                assert_eq!(fs::read(&sentinel).unwrap(), b"preserve");
                fs::remove_file(&duplicate).unwrap();
                fs::remove_file(&source).unwrap();
                if i == MAX_BATCHES || i.is_multiple_of(100) || i == cycles {
                    let retained = pins();
                    assert!(retained <= MAX_PINS);
                    let status = fs::read_to_string("/proc/self/status").unwrap();
                    let rss = status
                        .lines()
                        .find(|line| line.starts_with("VmRSS:"))
                        .unwrap();
                    eprintln!("replay cycles={i} retained_pins={retained} {rss}");
                }
            }
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
            drop(jobs);
            assert_eq!(pins(), 0);
        },
    );
}
