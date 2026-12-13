use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn recursive_search_preserves_duplicate_names_and_skips_hidden_subtrees_and_links() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-search-XXXXXX")).unwrap();
    let deep = root.join("a/".repeat(96));
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir(root.join(".private")).unwrap();
    fs::create_dir(root.join("manifest")).unwrap();
    fs::write(root.join(".hidden"), "manifest\n").unwrap();
    fs::write(deep.join(".hidden"), "report3\n").unwrap();
    symlink(&root, deep.join("loop")).unwrap();
    symlink(&deep, root.join("alias")).unwrap();
    for parent in [&root, &deep, &root.join(".private"), &root.join("manifest")] {
        fs::write(parent.join("RePort"), b"").unwrap();
    }
    fs::write(deep.join("report3"), b"").unwrap();
    fs::write(deep.join(".report4"), b"").unwrap();
    let run = |hidden| {
        let mut hits = Vec::new();
        let skipped = walk(
            root.clone(),
            "port",
            hidden,
            &gio::Cancellable::new(),
            |path| {
                hits.push(path);
                true
            },
        );
        assert_eq!(skipped, 0);
        hits
    };
    assert_eq!(run(false), [root.join("RePort"), deep.join("RePort")]);
    assert_eq!(run(true).len(), 6);

    let cancel = gio::Cancellable::new();
    let mut count = 0;
    walk(root.clone(), "port", true, &cancel, |_| {
        count += 1;
        cancel.cancel();
        true
    });
    assert_eq!(count, 1);

    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_err() {
        let mut count = 0;
        let skipped = walk(
            root.clone(),
            "port",
            false,
            &gio::Cancellable::new(),
            |_| {
                count += 1;
                true
            },
        );
        assert_eq!((count, skipped), (2, 1));
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn search_wakes_on_sparse_hits_and_cancellation_releases_a_full_queue() {
    use std::sync::Arc;
    let matches = Arc::new(Matches::new());
    let (send, mut receive) = mpsc::unbounded();
    assert!(matches.push("one".into(), &send));
    assert!(matches.push("two".into(), &send));
    receive.try_recv().unwrap();
    assert_eq!(matches.take(), [PathBuf::from("one"), PathBuf::from("two")]);
    assert!(receive.try_recv().is_err());

    for _ in 0..1024 {
        assert!(matches.push("batch".into(), &send));
    }
    let worker = {
        let matches = matches.clone();
        std::thread::spawn(move || matches.push("pending".into(), &send))
    };
    matches.close();
    assert!(!worker.join().unwrap());
    assert!(matches.take().is_empty());
}
