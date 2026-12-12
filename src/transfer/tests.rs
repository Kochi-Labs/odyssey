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
