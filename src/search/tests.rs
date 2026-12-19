use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn remote_results_copy_and_reveal_the_same_escaped_file() {
    let mut paths = Paths::default();
    for host in ["one.invalid", "two.invalid"] {
        let parent = format!("sftp://{host}/team");
        paths.push(
            Path::new(&parent),
            std::ffi::OsStr::new("a%20b%23%E6%97%A5"),
        );
    }
    let first = result_file(&paths.get(0).unwrap()).unwrap();
    let second = result_file(&paths.get(1).unwrap()).unwrap();
    assert!(!first.equal(&second));
    assert_eq!(result_uri(&paths.get(0).unwrap()), Some(first.uri()));
    let private = Path::new("sftp://user@one.invalid/file");
    assert!(result_file(private).is_some());
    assert!(result_uri(private).is_none());
    assert_eq!(first.basename().unwrap(), Path::new("a b#日"));
    assert_eq!(first.basename(), second.basename());
    assert!(result_file(Path::new("sftp://user:secret@one.invalid/file")).is_none());
    assert!(result_file(Path::new("davs://one.invalid/file?token=secret")).is_none());
}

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
            |paths| {
                hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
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
    walk(root.clone(), "port", true, &cancel, |paths| {
        count += paths.len();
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
            |paths| {
                count += paths.len();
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
    let packet = |name: &str| {
        let mut paths = Paths::default();
        paths.push(Path::new(""), name.as_ref());
        paths
    };
    assert!(matches.push(packet("one"), &send));
    assert!(matches.push(packet("two"), &send));
    receive.try_recv().unwrap();
    let paths = matches.take();
    assert_eq!(paths[0].get(0), Some("one".into()));
    assert_eq!(paths[1].get(0), Some("two".into()));
    assert!(receive.try_recv().is_err());

    for _ in 0..2 {
        let mut batch = Paths::default();
        for _ in 0..PACKET_SIZE {
            batch.push(Path::new(""), "batch".as_ref());
        }
        assert!(matches.push(batch, &send));
    }
    let worker = {
        let matches = matches.clone();
        std::thread::spawn(move || matches.push(packet("pending"), &send))
    };
    matches.close();
    assert!(!worker.join().unwrap());
    assert!(matches.take().is_empty());
}

#[test]
fn search_streams_first_hit_then_bounded_packets_and_a_partial_tail() {
    let root = tempfile::tempdir().unwrap();
    for i in 0..1030 {
        fs::write(root.path().join(format!("hit-{i}")), []).unwrap();
    }
    let mut sizes = Vec::new();
    let mut hits = std::collections::HashSet::new();
    let skipped = walk(
        root.path().to_owned(),
        "hit",
        false,
        &gio::Cancellable::new(),
        |paths| {
            sizes.push(paths.len());
            for i in 0..paths.len() {
                assert!(hits.insert(paths.get(i).unwrap()));
            }
            true
        },
    );
    assert_eq!(skipped, 0);
    assert_eq!(hits.len(), 1030);
    assert_eq!(sizes[0], 1);
    assert!(sizes.iter().all(|&size| (1..=PACKET_SIZE).contains(&size)));
}
