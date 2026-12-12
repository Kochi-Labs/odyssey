use super::*;
use std::{os::unix::fs::symlink, path::Path};

fn properties(path: &Path) -> (gio::File, gio::FileInfo) {
    let file = gio::File::for_path(path);
    let info = file
        .query_info(
            &format!("{},{}", super::super::DETAILS, ATTRIBUTES),
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .unwrap();
    (file, info)
}

fn target(path: &Path) -> (Target, u32) {
    let (file, info) = properties(path);
    assert!(supported(&file, &info));
    for (label, text) in ownership(&info) {
        assert!(!text.is_empty() && text != "Unavailable", "{label}");
    }
    let identity = Identity::from_info(&info).unwrap();
    assert!(identity.editable());
    Target::open(path.to_owned(), identity).unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn executable_and_traversal_preserve_other_bits_and_children() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-mode-XXXXXX")).unwrap();
    let path = root.join("script");
    fs::write(&path, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o444)).unwrap();
    let (script, initial) = target(&path);
    assert_eq!(initial, 0o444);
    // A second writer grants owner write access while Properties stays open.
    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    assert_eq!(script.apply(initial, initial | 0o100).unwrap(), 0o744);
    assert_eq!(mode(&path), 0o744);
    fs::set_permissions(&root, Permissions::from_mode(0o1700)).unwrap();
    let (folder, initial) = target(&root);
    assert_eq!(folder.apply(initial, initial | 0o010).unwrap(), 0o710);
    assert_eq!(mode(&root), 0o1710);
    assert_eq!(mode(&path), 0o744);
    fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
    let (unreadable, initial) = target(&path);
    assert_eq!(unreadable.apply(initial, 0o400).unwrap(), 0o400);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_replaced_selection_or_symlink_never_redirects_an_edit() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-replaced-XXXXXX")).unwrap();
    let path = root.join("item");
    let old = root.join("original");
    fs::write(&path, []).unwrap();
    let (item, initial) = target(&path);
    let requested = initial ^ 0o100;
    fs::rename(&path, &old).unwrap();
    fs::write(&path, []).unwrap();
    let replacement = mode(&path);
    assert!(item.apply(initial, requested).is_err());
    assert_eq!(mode(&path), replacement);
    assert_eq!(mode(&old), initial);
    fs::remove_file(&path).unwrap();
    symlink(&old, &path).unwrap();
    let (link, info) = properties(&path);
    assert!(!supported(&link, &info));
    assert!(Target::open(path, Identity::from_info(&info).unwrap()).is_err());
    assert!(item.apply(initial, requested).is_err());
    assert_eq!(mode(&old), initial);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn non_owner_has_read_only_controls() {
    // SAFETY: geteuid has no preconditions. Root is authorized to edit.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let (_, info) = properties(Path::new("/"));
    let identity = Identity::from_info(&info).unwrap();
    assert_eq!(identity.owner, 0);
    assert!(!identity.editable());
}
