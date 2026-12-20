use super::editor::{parse_octal, symbolic};
use super::*;
use std::{cell::Cell, rc::Rc, sync::Arc};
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
    assert!(matches!(
        script.apply(initial, initial | 0o100),
        Err(ApplyError::Stale)
    ));
    assert_eq!(mode(&path), 0o644);
    let (script, initial) = target(&path);
    assert_eq!(script.apply(initial, initial | 0o100).unwrap(), 0o744);
    assert_eq!(mode(&path), 0o744);
    fs::set_permissions(&root, Permissions::from_mode(0o1700)).unwrap();
    let (folder, initial) = target(&root);
    assert_eq!(folder.apply(initial, initial | 0o010).unwrap(), 0o1710);
    assert_eq!(mode(&root), 0o1710);
    assert_eq!(mode(&path), 0o744);
    fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
    let (unreadable, initial) = target(&path);
    assert_eq!(unreadable.apply(initial, 0o400).unwrap(), 0o400);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn special_bits_cannot_be_changed_or_silently_reapplied() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    fs::set_permissions(path, Permissions::from_mode(0o1700)).unwrap();
    let (folder, initial) = target(path);
    assert!(folder.apply(initial, 0o750).is_err());
    assert!(folder.apply(initial, 0o3750).is_err());
    assert_eq!(mode(path), 0o1700);
    fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
    assert!(folder.apply(initial, initial | 0o010).is_err());
    assert_eq!(mode(path), 0o700);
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
    let user = unsafe { libc::geteuid() };
    if user == 0 {
        return;
    }
    let (_, info) = properties(Path::new("/"));
    let identity = Identity::from_info(&info).unwrap();
    // The root directory can belong to an unmapped uid in a user namespace.
    assert_ne!(identity.owner, user);
    assert!(!identity.editable());
}

#[test]
fn octal_input_is_exact_and_special_bits_are_visible() {
    for invalid in ["", "75", "0755", "78a", "+77", "8", "Ⅶ", "777 "] {
        assert_eq!(parse_octal(invalid), None, "{invalid:?}");
    }
    for mode in 0..=0o777 {
        assert_eq!(parse_octal(&format!("{mode:03o}")), Some(mode));
    }
    assert_eq!(symbolic(0o640), "rw-r-----");
    assert_eq!(symbolic(0o7777), "rwsrwsrwt");
    assert_eq!(symbolic(0o7600), "rwS--S--T");
}

#[test]
#[ignore = "requires a GTK display"]
fn permissions_editor_syncs_resets_and_retries_failed_writes() {
    crate::tests::in_private_trash_session(
        "inspect::permissions::tests::permissions_editor_syncs_resets_and_retries_failed_writes",
        |_| check_permission_editor(),
    );
}

fn check_permission_editor() {
    use crate::tests::{find, wait_for};
    use std::sync::atomic::{AtomicUsize, Ordering};

    gtk::init().unwrap();
    let grid = gtk::Grid::new();
    let root = grid.upcast_ref::<gtk::Widget>();
    let calls = Arc::new(AtomicUsize::new(0));
    let worker = calls.clone();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_owned();
    fs::set_permissions(&path, Permissions::from_mode(0o1755)).unwrap();
    let saved = Rc::new(Cell::new(false));
    let done = saved.clone();
    editor(
        &grid,
        0,
        true,
        true,
        0o1755,
        move |before, after| {
            let attempt = worker.fetch_add(1, Ordering::Relaxed);
            assert_eq!(mode(&path), before);
            if attempt == 0 {
                return Err(ApplyError::Retry(io::Error::other("Test write failure.")));
            }
            fs::set_permissions(&path, Permissions::from_mode(after)).unwrap();
            if attempt == 2 {
                // The write succeeded but the server's reply was lost.
                return Err(ApplyError::Unverified);
            }
            Ok(after)
        },
        move || done.set(true),
    );
    let entry = find(root, &|_: &gtk::Entry| true).unwrap();
    let button =
        |label: &str| find(root, &|b: &gtk::Button| b.label().as_deref() == Some(label)).unwrap();
    let apply = button("Apply Permissions");
    let reset = button("Reset");
    let check = find(root, &|b: &gtk::CheckButton| {
        b.tooltip_text().as_deref() == Some("Owner Execute")
    })
    .unwrap();
    let shows = |text: &str| find(root, &|l: &gtk::Label| l.text().contains(text)).is_some();
    assert_eq!(entry.text(), "755");
    assert!(!apply.is_sensitive() && !reset.is_sensitive());
    check.set_active(false);
    assert_eq!(entry.text(), "655");
    assert!(shows("enter this folder"));
    assert!(shows("rwxr-xr-t") && shows("rw-r-xr-t"));
    entry.set_text("7777");
    assert!(shows("three") && !apply.is_sensitive());
    apply.emit_clicked();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    reset.emit_clicked();
    assert!(check.is_active() && !reset.is_sensitive());
    assert_eq!(entry.text(), "755");
    entry.set_text("777");
    assert!(shows("anyone"));
    entry.set_text("700");
    assert!(apply.is_sensitive() && shows("rwx-----T"));
    apply.emit_clicked();
    assert!(!entry.is_sensitive() && !reset.is_sensitive() && !apply.is_sensitive());
    wait_for(|| shows("Test write failure."));
    assert!(entry.is_sensitive() && reset.is_sensitive() && apply.is_sensitive());
    assert!(!saved.get());
    apply.emit_clicked();
    wait_for(|| saved.get());
    assert!(shows("Permissions saved."));
    assert!(!apply.is_sensitive() && !reset.is_sensitive());
    check.set_active(false);
    reset.emit_clicked();
    assert_eq!(entry.text(), "700");
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(mode(folder.path()), 0o1700);
    saved.set(false);
    entry.set_text("750");
    apply.emit_clicked();
    wait_for(|| shows("Reopen Properties"));
    assert_eq!(mode(folder.path()), 0o1750);
    assert!(!saved.get() && !shows("Current") && !shows("Pending"));
    assert!(!entry.is_sensitive() && !reset.is_sensitive() && !apply.is_sensitive());
    entry.set_text("777");
    apply.emit_clicked();
    assert!(!apply.is_sensitive() && !shows("Current"));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}
