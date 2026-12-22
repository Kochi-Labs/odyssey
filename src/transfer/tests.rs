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

    transfer(Action::Move, &tree, &dest).unwrap();
    assert!(!tree.exists());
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
