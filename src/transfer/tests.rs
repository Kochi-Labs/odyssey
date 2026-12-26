pub(super) mod interruption;

use super::*;
use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

fn transfer(action: Action, source: &Path, destination: &Path) -> io::Result<()> {
    Batch::default().transfer(
        action,
        source,
        destination,
        &AtomicBool::new(false),
        &mut |_, _| {},
    )
}

#[test]
fn copy_move_and_collision_preserve_nested_files_and_links() {
    let root = gtk::glib::mkdtemp(std::env::temp_dir().join("odyssey-transfer-XXXXXX")).unwrap();
    let tree = root.join("tree");
    let nested = tree.join("sub folder");
    let dest = root.join("out");
    let raw = OsStr::from_bytes(b"raw-\xff");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(nested.join(raw), b"contents").unwrap();
    symlink("..", nested.join("loop")).unwrap();
    symlink("missing", tree.join("broken")).unwrap();
    symlink(&nested, root.join("alias")).unwrap();
    for action in [Action::Copy, Action::Move] {
        for inside in [&tree, &nested, &root.join("alias")] {
            assert_eq!(
                transfer(action, &tree, inside).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
    transfer(Action::Copy, &tree, &dest).unwrap();
    let copy = dest.join("tree");
    assert_eq!(
        fs::read(copy.join("sub folder").join(raw)).unwrap(),
        b"contents"
    );
    assert_eq!(
        fs::read_link(copy.join("sub folder/loop")).unwrap(),
        Path::new("..")
    );
    assert_eq!(
        fs::read_link(copy.join("broken")).unwrap(),
        Path::new("missing")
    );
    fs::write(nested.join(raw), b"new").unwrap();
    for action in [Action::Copy, Action::Move] {
        assert_eq!(
            transfer(action, &tree, &dest).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(nested.join(raw)).unwrap(), b"new");
        assert_eq!(
            fs::read(copy.join("sub folder").join(raw)).unwrap(),
            b"contents"
        );
    }
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    transfer(Action::Move, &tree, &other).unwrap();
    assert!(!tree.exists());
    assert_eq!(
        fs::read(other.join("tree/sub folder").join(raw)).unwrap(),
        b"new"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn copy_rejects_a_swapped_staged_folder() {
    let dest = tempfile::tempdir().unwrap();
    swapped_staged_folder(Action::Copy, dest.path());
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn cross_volume_move_preserves_source_when_staged_folder_is_swapped() {
    let dest = tempfile::tempdir_in("/dev/shm").unwrap();
    swapped_staged_folder(Action::Move, dest.path());
}

fn swapped_staged_folder(action: Action, dest: &Path) {
    let root = tempfile::tempdir().unwrap();
    if action == Action::Move {
        assert_ne!(
            fs::metadata(root.path()).unwrap().dev(),
            fs::metadata(dest).unwrap().dev()
        );
    }
    let source = root.path().join("folder");
    let other = root.path().join("other");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(source.join("file"), b"important").unwrap();
    fs::write(other.join("keep"), b"other").unwrap();
    let mut swapped = None;
    let result = Batch::default().transfer(
        action,
        &source,
        dest,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes > 0 && swapped.is_none() {
                let stage = fs::read_dir(dest).unwrap().next().unwrap().unwrap().path();
                let folder = stage.join("folder");
                fs::rename(&folder, stage.join("parked")).unwrap();
                symlink(&other, &folder).unwrap();
                swapped = Some(stage);
            }
        },
    );
    let stage = swapped.unwrap();
    assert!(result.is_err());
    assert!(fs::symlink_metadata(dest.join("folder")).is_err());
    assert_eq!(fs::read(source.join("file")).unwrap(), b"important");
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"other");
    assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
    assert_eq!(fs::read_link(stage.join("folder")).unwrap(), other);
    assert_eq!(fs::read(stage.join("parked/file")).unwrap(), b"important");
}

#[test]
fn copy_does_not_publish_or_discard_an_injected_child() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("folder");
    let dest = root.path().join("out");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(source.join("file"), b"original").unwrap();
    let mut injected = None;
    let result = Batch::default().transfer(
        Action::Copy,
        &source,
        &dest,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes > 0 {
                let stage = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                let keep = stage.join("folder/unrelated");
                fs::write(&keep, b"unrelated").unwrap();
                injected = Some(keep);
            }
        },
    );
    assert!(result.is_err());
    assert!(fs::symlink_metadata(dest.join("folder")).is_err());
    let keep = injected.unwrap();
    assert_eq!(fs::read(&keep).unwrap(), b"unrelated");
    assert!(!keep.parent().unwrap().join("file").exists());
}

#[test]
fn copy_preserves_a_replacement_for_an_already_staged_child() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("folder");
    let dest = root.path().join("out");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::create_dir(&dest).unwrap();
    for file in ["a", "b"] {
        fs::write(source.join("nested").join(file), b"original").unwrap();
    }
    let mut copied = 0;
    let mut replaced = None;
    let result = Batch::default().transfer(
        Action::Copy,
        &source,
        &dest,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes == 0 {
                return;
            }
            copied += 1;
            if copied == 2 {
                let stage = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                // Directory iteration order is unspecified. Only the first
                // child's name has been published inside the nested folder.
                let nested = stage.join("folder/nested");
                let first = ["a", "b"]
                    .map(|name| nested.join(name))
                    .into_iter()
                    .find(|path| path.exists())
                    .unwrap();
                fs::rename(&first, stage.join("parked")).unwrap();
                fs::write(&first, b"unrelated").unwrap();
                replaced = Some(first);
            }
        },
    );
    assert!(result.is_err());
    assert!(fs::symlink_metadata(dest.join("folder")).is_err());
    assert_eq!(fs::read(replaced.unwrap()).unwrap(), b"unrelated");
}

#[test]
fn cancellation_discards_only_recorded_tree_entries() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("folder");
    let dest = root.path().join("out");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::create_dir(&dest).unwrap();
    for file in ["a", "b"] {
        fs::write(source.join("nested").join(file), b"original").unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut copied = 0;
    let mut unrelated = None;
    let result =
        Batch::default().transfer(Action::Copy, &source, &dest, &cancel, &mut |bytes, _| {
            if bytes > 0 {
                copied += 1;
                if copied == 2 {
                    let stage = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                    let keep = stage.join("unrelated");
                    fs::write(&keep, b"unrelated").unwrap();
                    unrelated = Some(keep);
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    let keep = unrelated.unwrap();
    assert!(!keep.parent().unwrap().join("folder").exists());
    assert_eq!(fs::read(keep).unwrap(), b"unrelated");
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn cancelled_and_completed_cross_volume_moves() {
    let root = gtk::glib::mkdtemp(std::env::temp_dir().join("odyssey-move-XXXXXX")).unwrap();
    let dest = gtk::glib::mkdtemp("/dev/shm/odyssey-move-XXXXXX").unwrap();
    assert_ne!(
        fs::metadata(&root).unwrap().dev(),
        fs::metadata(&dest).unwrap().dev()
    );
    let tree = root.join("folder");
    fs::create_dir(&tree).unwrap();
    let source = tree.join("file");
    fs::write(&source, b"important").unwrap();
    symlink("file", tree.join("link")).unwrap();
    let cancel = AtomicBool::new(false);
    let result = Batch::default().transfer(Action::Move, &tree, &dest, &cancel, &mut |bytes, _| {
        if bytes > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read(&source).unwrap(), b"important");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

    let result = Batch::default().transfer(
        Action::Move,
        &tree,
        &dest,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes > 0 {
                fs::write(&source, b"newer and different").unwrap();
            }
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&source).unwrap(), b"newer and different");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

    fs::hard_link(&source, tree.join("hard")).unwrap();
    transfer(Action::Move, &tree, &dest).unwrap();
    assert!(!tree.exists());
    assert_eq!(
        fs::read(dest.join("folder/hard")).unwrap(),
        b"newer and different"
    );
    assert_eq!(
        fs::read(dest.join("folder/link")).unwrap(),
        b"newer and different"
    );
    assert!(dest.join("folder/link").is_symlink());
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(dest).unwrap();
}

#[test]
fn checked_copy_rejects_a_replaced_directory_before_traversing_it() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let source = root.join("source");
    let other = root.join("other");
    let parked = root.join("parked");
    let destination = root.join("destination");
    for dir in [&source, &other, &destination] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(source.join("note"), b"original").unwrap();
    fs::write(other.join("note"), b"replacement").unwrap();
    let expected = fs::metadata(&source).unwrap();
    let mut first_check = true;
    let result = Batch::default().transfer_checked(
        &source,
        (&destination, OsStr::new("source")),
        &AtomicBool::new(false),
        &mut |_, _| {
            if parked.exists() {
                fs::rename(&source, &other).unwrap();
                fs::rename(&parked, &source).unwrap();
            }
        },
        Request::Copy(Some(&mut |actual| {
            if !same_file(&expected, actual) {
                return Err(io::Error::other("source changed"));
            }
            if first_check {
                first_check = false;
                fs::rename(&source, &parked).unwrap();
                fs::rename(&other, &source).unwrap();
            }
            Ok(())
        })),
    );
    assert!(result.is_err());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
}

#[test]
fn checked_copy_reads_the_verified_symlink_even_if_renamed() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let source = root.join("link");
    let destination = root.join("out");
    fs::create_dir(&destination).unwrap();
    let original = OsStr::from_bytes(b"original-\xff");
    symlink(original, &source).unwrap();
    let expected = fs::symlink_metadata(&source).unwrap();
    let mut checks = 0;
    Batch::default()
        .transfer_checked(
            &source,
            (&destination, OsStr::new("copied")),
            &AtomicBool::new(false),
            &mut |_, _| {},
            Request::Copy(Some(&mut |metadata| {
                assert!(same_file(&expected, metadata));
                checks += 1;
                if checks == 2 {
                    fs::rename(&source, root.join("parked")).unwrap();
                    symlink("replacement", &source).unwrap();
                }
                Ok(())
            })),
        )
        .unwrap();
    assert_eq!(checks, 2);
    assert_eq!(
        fs::read_link(destination.join("copied")).unwrap(),
        Path::new(original)
    );
    assert_eq!(fs::read_link(source).unwrap(), Path::new("replacement"));
}

#[test]
fn regular_copy_uses_one_pinned_destination_and_respects_dangling_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file");
    let destination = root.path().join("out");
    fs::write(&source, b"original").unwrap();
    fs::create_dir(&destination).unwrap();
    let target = destination.join("file");
    symlink("missing", &target).unwrap();
    let batch = Batch::default();
    let cancel = AtomicBool::new(false);
    let conflict = batch
        .transfer(Action::Copy, &source, &destination, &cancel, &mut |_, _| {
            panic!("a known conflict must not start copying");
        })
        .unwrap_err();
    assert_eq!(conflict.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_link(&target).unwrap(), Path::new("missing"));
    fs::remove_file(&target).unwrap();

    let folder = fs::metadata(&destination).unwrap();
    batch
        .transfer(
            Action::Copy,
            &source,
            &destination,
            &cancel,
            &mut |copied, _| {
                if copied == 0 {
                    let handles = fs::read_dir("/proc/self/fd")
                        .unwrap()
                        .filter_map(|entry| fs::metadata(entry.ok()?.path()).ok())
                        .filter(|meta| same_file(meta, &folder))
                        .count();
                    assert_eq!(handles, 1);
                }
            },
        )
        .unwrap();
    assert_eq!(fs::read(target).unwrap(), b"original");
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn interrupted_cross_drive_move() {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    const TEST: &str = "transfer::tests::interrupted_cross_drive_move";
    if let Some(root) = std::env::var_os("ODYSSEY_TEST_MOVE_ROOT") {
        let root = PathBuf::from(root);
        let destination = PathBuf::from(std::env::var_os("ODYSSEY_TEST_MOVE_OUT").unwrap());
        if !root.join("published").exists() {
            crate::local_recovery::set_enabled(true).unwrap();
            let jobs = crate::jobs::Jobs::with_user_preferences();
            // An opted-in move must stop before publication if the journal
            // cannot be created. Restore storage and exercise a fresh job.
            let blocked = root.join("state");
            fs::write(&blocked, b"occupied").unwrap();
            jobs.enqueue_transfer([root.join("tree")], destination.clone(), Action::Move)
                .unwrap();
            while !jobs.is_idle() {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(jobs.snapshots()[0].failed, 1);
            assert!(jobs.snapshots()[0].recovery_unavailable);
            assert_eq!(fs::read(&blocked).unwrap(), b"occupied");
            assert_eq!(fs::read(root.join("tree/hard")).unwrap(), b"original");
            assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
            fs::remove_file(blocked).unwrap();
            jobs.enqueue_transfer([root.join("tree")], destination, Action::Move)
                .unwrap();
            while !jobs.is_idle() {
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("move worker passed the publication barrier");
        }
        let reviews = crate::local_recovery::load().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].operation, "Cross-drive move");
        assert_eq!(reviews[0].source, root.join("tree"));
        assert_eq!(reviews[0].target.as_ref(), Some(&destination.join("tree")));
        assert!(!reviews[0].cross_drive.as_ref().unwrap().cleaning);
        reviews[0].check_move().unwrap();
        return;
    }

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let out = tempfile::tempdir_in("/dev/shm").expect("a writable second filesystem is required");
    assert_ne!(
        root.metadata().unwrap().dev(),
        out.path().metadata().unwrap().dev(),
        "a separate filesystem is required to exercise EXDEV"
    );
    let tree = root.join("tree");
    let raw = OsStr::from_bytes(b"nested/\xff");
    fs::create_dir_all(tree.join("nested")).unwrap();
    fs::write(tree.join(raw), b"original").unwrap();
    fs::hard_link(tree.join(raw), tree.join("hard")).unwrap();
    fs::write(tree.join("empty"), b"").unwrap();
    fs::write(root.join("outside"), b"untouched").unwrap();
    symlink(root.join("outside"), tree.join("link")).unwrap();
    let before = tree.join(raw).metadata().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--ignored"])
        .env("ODYSSEY_TEST_MOVE_ROOT", root)
        .env("ODYSSEY_TEST_MOVE_OUT", out.path())
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_DATA_HOME", root.join("data"));
    let mut worker = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !root.join("published").exists() {
        assert!(worker.try_wait().unwrap().is_none(), "worker exited early");
        if Instant::now() >= deadline {
            let _ = worker.kill();
            let _ = worker.wait();
            panic!("publication timed out");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.kill().unwrap();
    worker.wait().unwrap();
    for _ in 0..2 {
        assert!(command.status().unwrap().success());
        for folder in [&tree, &out.path().join("tree")] {
            assert_eq!(fs::read(folder.join(raw)).unwrap(), b"original");
            assert_eq!(fs::read(folder.join("hard")).unwrap(), b"original");
            assert!(same_file(
                &folder.join(raw).metadata().unwrap(),
                &folder.join("hard").metadata().unwrap()
            ));
            assert_eq!(folder.join("empty").metadata().unwrap().len(), 0);
            assert_eq!(
                fs::read_link(folder.join("link")).unwrap(),
                root.join("outside")
            );
            assert_eq!(
                folder.join(raw).metadata().unwrap().modified().unwrap(),
                before.modified().unwrap()
            );
        }
        assert!(same_file(&before, &tree.join("hard").metadata().unwrap()));
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"untouched");
    }
}

// Only the worker on this test thread should see the injected race.
thread_local! {
    pub(super) static FORCE_EXDEV: Cell<bool> = const { Cell::new(false) };
    pub(super) static BEFORE_STAGING: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    pub(super) static BEFORE_CLEANUP: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    pub(super) static BEFORE_REMOVE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

#[test]
fn move_stops_if_an_open_nested_folder_moves_during_cleanup() {
    for (source_side, empty_folder) in [(true, false), (false, false), (true, true), (false, true)]
    {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        let out = root.path().join("out");
        let source = tree.join("sub");
        let dest = out.join("tree/sub");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&out).unwrap();
        if empty_folder {
            fs::create_dir(source.join("item")).unwrap();
        } else {
            fs::write(source.join("item"), b"original").unwrap();
        }
        // Both subfolders are already open. The pinned names and the two
        // tree roots will still match after this replacement.
        let visible = if source_side { &source } else { &dest };
        let parked = root.path().join("parked");
        BEFORE_REMOVE.set(Some(Box::new({
            let visible = visible.clone();
            let parked = parked.clone();
            move || {
                fs::rename(&visible, parked).unwrap();
                fs::create_dir(&visible).unwrap();
                fs::write(visible.join("item"), b"replacement").unwrap();
            }
        })));
        FORCE_EXDEV.set(true);
        assert!(transfer(Action::Move, &tree, &out).is_err());
        assert_eq!(fs::read(visible.join("item")).unwrap(), b"replacement");
        for folder in [&parked, if source_side { &dest } else { &source }] {
            let item = folder.join("item");
            if empty_folder {
                assert!(item.is_dir());
            } else {
                assert_eq!(fs::read(item).unwrap(), b"original");
            }
        }
    }
}

#[test]
fn cleanup_stops_when_a_nested_folder_is_replaced_with_an_alias() {
    for source_side in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        let out = root.path().join("out");
        let source = tree.join("sub");
        let dest = out.join("tree/sub");
        fs::create_dir_all(source.join("deep")).unwrap();
        fs::create_dir(&out).unwrap();
        fs::write(source.join("deep/item"), b"original").unwrap();

        // The visible leaf still names the same inode via the alias. Cleanup
        // must not follow it into a directory moved outside the chosen tree.
        let visible = if source_side { &source } else { &dest };
        let parked = root.path().join("parked");
        BEFORE_REMOVE.set(Some(Box::new({
            let visible = visible.clone();
            let parked = parked.clone();
            move || {
                fs::rename(&visible, &parked).unwrap();
                symlink(&parked, &visible).unwrap();
            }
        })));
        FORCE_EXDEV.set(true);
        let error = transfer(Action::Move, &tree, &out).unwrap_err();
        let warning = crate::i18n::tr(
            "The copy was published. Some originals may be missing. Inspect both locations before dismissing.",
        );
        assert!(error.to_string().starts_with(warning.as_str()));
        assert_eq!(fs::read_link(visible).unwrap(), parked);
        for folder in [&source, &dest] {
            assert_eq!(fs::read(folder.join("deep/item")).unwrap(), b"original");
        }
    }
}

#[test]
fn cleanup_stops_when_a_move_parent_becomes_an_alias() {
    for (source_side, suffix) in [
        (true, None),
        (false, None),
        (false, Some("")),
        (false, Some(".")),
    ] {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        let to = root.path().join("to");
        let tree = from.join("tree");
        fs::create_dir_all(&tree).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(tree.join("item"), b"original").unwrap();
        let visible = if source_side { &from } else { &to };
        let parked = root.path().join("parked");
        // Both visible roots still resolve to the original inodes. The
        // parent itself is no longer the folder selected by the user.
        BEFORE_REMOVE.set(Some(Box::new({
            let visible = visible.clone();
            let parked = parked.clone();
            move || {
                fs::rename(&visible, &parked).unwrap();
                symlink(&parked, &visible).unwrap();
            }
        })));
        FORCE_EXDEV.set(true);
        let destination = suffix.map_or_else(|| to.clone(), |suffix| to.join(suffix));
        let result = transfer(Action::Move, &tree, &destination);
        assert_eq!(fs::read_link(visible).unwrap(), parked);
        for folder in [&from, &to] {
            assert_eq!(fs::read(folder.join("tree/item")).unwrap(), b"original");
        }
        assert!(result.is_err());
    }
}

#[test]
fn move_checks_both_parents_before_publication_and_cleanup() {
    let out = tempfile::tempdir().unwrap();
    moved_parent(out.path(), true);
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn exdev_checks_both_parents_before_publication_and_cleanup() {
    let out = tempfile::tempdir_in("/dev/shm").unwrap();
    moved_parent(out.path(), false);
}

fn moved_parent(out: &Path, simulate_exdev: bool) {
    for (source_side, published) in [(true, false), (false, false), (true, true), (false, true)] {
        let root = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir_in(out).unwrap();
        if !simulate_exdev {
            assert_ne!(
                root.path().metadata().unwrap().dev(),
                dest.path().metadata().unwrap().dev()
            );
        }
        let from = root.path().join("from");
        let to = dest.path().join("to");
        fs::create_dir_all(from.join("tree")).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(from.join("tree/file"), b"original").unwrap();

        let parent = if source_side { &from } else { &to };
        let parked = parent.with_file_name("parked");
        let swap = {
            let parent = parent.clone();
            let parked = parked.clone();
            move || {
                fs::rename(&parent, parked).unwrap();
                fs::create_dir_all(parent.join("tree")).unwrap();
                fs::write(parent.join("tree/file"), b"replacement").unwrap();
            }
        };
        let mut during_copy = Some(swap);
        if published {
            BEFORE_CLEANUP.set(Some(Box::new(during_copy.take().unwrap())));
        }
        FORCE_EXDEV.set(simulate_exdev);
        let result = Batch::default().transfer(
            Action::Move,
            &from.join("tree"),
            &to,
            &AtomicBool::new(false),
            &mut |bytes, _| {
                if bytes > 0
                    && let Some(swap) = during_copy.take()
                {
                    swap();
                }
            },
        );
        assert!(
            result.is_err(),
            "source_side={source_side}, published={published}"
        );
        assert_eq!(fs::read(parent.join("tree/file")).unwrap(), b"replacement");
        let original = if source_side { &parked } else { &from };
        let destination = if source_side { &to } else { &parked };
        assert_eq!(fs::read(original.join("tree/file")).unwrap(), b"original");
        if published {
            assert_eq!(
                fs::read(destination.join("tree/file")).unwrap(),
                b"original"
            );
        } else {
            assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
        }
    }
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn exdev_rejects_source_replaced_between_rename_and_staging() {
    let root = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir_in("/dev/shm").unwrap();
    assert_ne!(
        root.path().metadata().unwrap().dev(),
        out.path().metadata().unwrap().dev()
    );
    let source = root.path().join("item");
    let parked = root.path().join("original");
    fs::write(&source, b"original").unwrap();
    let (from, to) = (source.clone(), parked.clone());
    BEFORE_STAGING.set(Some(Box::new(move || {
        fs::rename(&from, to).unwrap();
        fs::write(from, b"replacement").unwrap();
    })));
    assert!(transfer(Action::Move, &source, out.path()).is_err());
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
    assert_eq!(fs::read(parked).unwrap(), b"original");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn exdev_cleanup_rechecks_source_and_published_leaves() {
    for case in ["source", "published", "nested", "missing", "linked"] {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir_in("/dev/shm").unwrap();
        assert_ne!(
            root.path().metadata().unwrap().dev(),
            out.path().metadata().unwrap().dev()
        );
        let source = root.path().join("item");
        let target = out.path().join("item");
        let nested = matches!(case, "nested" | "missing" | "linked");
        let leaf = if nested {
            fs::create_dir(&source).unwrap();
            source.join("child")
        } else {
            source.clone()
        };
        fs::write(&leaf, b"original").unwrap();
        if case == "linked" {
            fs::hard_link(&leaf, source.join("other")).unwrap();
        }
        let from = leaf.clone();
        BEFORE_CLEANUP.set(Some(Box::new(move || match case {
            "source" => {
                let before = from.metadata().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(20));
                fs::write(&from, b"modified").unwrap();
                File::open(&from)
                    .unwrap()
                    .set_modified(before.modified().unwrap())
                    .unwrap();
            }
            "published" => fs::write(target, b"").unwrap(),
            "nested" => fs::write(target.join("child"), b"").unwrap(),
            "linked" => {
                let other = target.join("other");
                let before = other.metadata().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(20));
                fs::write(&other, b"modified").unwrap();
                File::open(other)
                    .unwrap()
                    .set_modified(before.modified().unwrap())
                    .unwrap();
            }
            _ => fs::remove_file(target.join("child")).unwrap(),
        })));
        assert!(
            transfer(Action::Move, &source, out.path()).is_err(),
            "{case}"
        );
        assert_eq!(
            fs::read(leaf).unwrap(),
            if case == "source" {
                b"modified"
            } else {
                b"original"
            }
        );
    }
}

#[test]
#[ignore = "requires a writable tmpfs on a separate filesystem"]
fn exdev_preserves_modes_and_hard_links_across_subfolders() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir_in("/dev/shm").unwrap();
    assert_ne!(
        root.path().metadata().unwrap().dev(),
        dest.path().metadata().unwrap().dev()
    );
    let tree = root.path().join("tree");
    fs::create_dir_all(tree.join("sub/readonly")).unwrap();
    fs::set_permissions(tree.join("sub/readonly"), fs::Permissions::from_mode(0o555)).unwrap();
    fs::write(tree.join("file"), b"original").unwrap();
    fs::set_permissions(tree.join("file"), fs::Permissions::from_mode(0o664)).unwrap();
    fs::hard_link(tree.join("file"), tree.join("sub/second")).unwrap();
    fs::hard_link(tree.join("file"), tree.join("third")).unwrap();

    transfer(Action::Move, &tree, dest.path()).unwrap();
    assert!(!tree.exists());
    let moved = dest.path().join("tree");
    let first = moved.join("file").metadata().unwrap();
    assert_eq!(
        moved.join("sub/readonly").metadata().unwrap().mode() & 0o777,
        0o555
    );
    assert_eq!(first.mode() & 0o777, 0o664);
    assert_eq!(first.nlink(), 3);
    for name in ["sub/second", "third"] {
        assert!(same_file(&first, &moved.join(name).metadata().unwrap()));
    }
}

#[test]
#[ignore = "set ODYSSEY_TEST_BWRAP=1 to exercise private tmpfs and bind mounts"]
fn exdev_refuses_nested_mounts_before_publication() {
    use std::process::Command;
    const CHILD: &str = "ODYSSEY_MOUNT_FIXTURE";
    if let Ok(kind) = std::env::var(CHILD) {
        let tree = Path::new("/case/tree");
        let mounted = tree.join("mounted");
        let dest = Path::new("/out");
        assert_ne!(
            tree.metadata().unwrap().dev(),
            dest.metadata().unwrap().dev()
        );
        assert_eq!(
            tree.metadata().unwrap().dev() == mounted.metadata().unwrap().dev(),
            kind == "bind"
        );
        assert_eq!(tree.read_dir().unwrap().count(), 1);
        assert!(mounted.read_dir().unwrap().next().is_none());
        assert!(dest.read_dir().unwrap().next().is_none());
        let marker = mounted.join("marker");
        fs::write(&marker, b"keep me").unwrap();
        let outcome = transfer(Action::Move, tree, dest);
        assert_eq!(fs::read(&marker).unwrap(), b"keep me");
        assert!(dest.read_dir().unwrap().next().is_none());
        assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::CrossesDevices);
        return;
    }
    if std::env::var("ODYSSEY_TEST_BWRAP").as_deref() != Ok("1") {
        eprintln!("Skipped mount fixture. Set ODYSSEY_TEST_BWRAP=1 to require it.");
        return;
    }
    for kind in ["tmpfs", "bind"] {
        let scratch = tempfile::tempdir().unwrap();
        fs::create_dir_all(scratch.path().join("tree/mounted")).unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("bwrap");
        cmd.args([
            "--unshare-all",
            "--die-with-parent",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
        ]);
        for link in ["lib", "lib64"] {
            if Path::new("/").join(link).exists() {
                cmd.args(["--ro-bind", &format!("/{link}"), &format!("/{link}")]);
            }
        }
        cmd.args([
            "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/out", "--bind",
        ])
        .arg(scratch.path())
        .arg("/case");
        if kind == "bind" {
            cmd.arg("--bind").arg(other.path());
        } else {
            cmd.arg("--tmpfs");
        }
        assert!(
            cmd.args(["/case/tree/mounted", "--ro-bind"])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "/test",
                    "--setenv",
                    "HOME",
                    "/tmp",
                    "--setenv",
                    CHILD,
                    kind,
                    "--chdir",
                    "/tmp",
                    "/test",
                    "--ignored",
                    "--exact",
                    "transfer::tests::exdev_refuses_nested_mounts_before_publication",
                    "--nocapture"
                ])
                .status()
                .unwrap()
                .success(),
            "{kind}"
        );
    }
}
