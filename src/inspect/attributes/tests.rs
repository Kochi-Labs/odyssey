use super::*;
use std::os::unix::fs::symlink;

fn binary(entries: &[(u16, u16, u32)]) -> Vec<u8> {
    let mut data = 2u32.to_le_bytes().to_vec();
    for &(tag, bits, id) in entries {
        data.extend_from_slice(&tag.to_le_bytes());
        data.extend_from_slice(&bits.to_le_bytes());
        data.extend_from_slice(&id.to_le_bytes());
    }
    data
}

#[test]
fn mask_applies_to_named_users_and_groups_but_never_owner_or_other() {
    let none = u32::MAX;
    let entries = [
        (1, 7, none),
        (2, 6, 123),
        (4, 4, none),
        (8, 3, 701),
        (16, 5, none),
        (32, 2, none),
    ];
    let data = binary(&entries);
    let text = acl::describe(&data).unwrap();
    assert_eq!(
        text,
        "Owner  rwx\nUser 123  rw-  (effective r--)\nOwning group  r--  (effective r--)\nGroup 701  -wx  (effective --x)\nMask  r-x\nOther  -w-\n"
    );
    assert_eq!(
        acl::from_mode(0o100640),
        "Mode bits only\nOwner  rw-\nGroup  r--\nOther  ---\n"
    );
    for n in 0..data.len() {
        assert!(acl::describe(&data[..n]).is_none());
    }
    let mut no_mask = entries.to_vec();
    no_mask.remove(4);
    assert!(acl::describe(&binary(&no_mask)).is_none());
    let mut duplicate = entries.to_vec();
    duplicate.insert(2, entries[1]);
    assert!(acl::describe(&binary(&duplicate)).is_none());
    for (byte, value) in [(0, 1), (4, 32), (6, 8), (8, 0), (12, 3)] {
        let mut bad = data.clone();
        bad[byte] = value;
        assert!(acl::describe(&bad).is_none());
    }
    assert!(acl::describe(&vec![0; acl::LIMIT + 8]).is_none());
}

#[test]
fn names_are_bounded_and_escaped() {
    let text = names(b"user.first\nsecond\0user.\xff\0");
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("first\\nsecond"));
    let text = names(&b"user.attr\0".repeat(MAX_NAMES + 2));
    assert_eq!(text.lines().count(), MAX_NAMES + 1);
    assert!(text.contains("Showing only"));
}

fn properties(path: &Path) -> (gio::File, gio::FileInfo) {
    let file = gio::File::for_path(path);
    let info = file
        .query_info(
            &format!("standard::type,{}", permissions::ATTRIBUTES),
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .unwrap();
    (file, info)
}

#[test]
fn reads_names_without_values_and_rejects_substitutions() {
    use rustix::fs::{XattrFlags, setxattr};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("payload");
    let sibling = root.path().join("other");
    fs::write(&path, "private-file-contents").unwrap();
    fs::hard_link(&path, &sibling).unwrap();
    let (_, info) = properties(&path);
    let identity = Identity::from_info(&info).unwrap();
    let xattrs = setxattr(&path, "user.example", b"private-value", XattrFlags::CREATE);
    let text = snapshot(&path, identity).unwrap();
    assert!(text.contains("Hard links  2") && text.contains("Allocated  "));
    assert!(text.contains("Access ACL") && !text.contains("Default ACL"));
    assert!(!text.contains("private-"));
    match xattrs {
        Ok(()) => assert!(text.contains("user.example")),
        Err(Errno::NOTSUP | Errno::PERM | Errno::ACCESS) => {}
        Err(e) => panic!("xattr setup failed. {e}"),
    }
    fs::remove_file(&path).unwrap();
    symlink(&sibling, &path).unwrap();
    assert!(snapshot(&path, identity).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(&path, "different file").unwrap();
    assert!(snapshot(&path, identity).is_err());
    let (_, info) = properties(root.path());
    assert!(
        snapshot(root.path(), Identity::from_info(&info).unwrap())
            .unwrap()
            .contains("Default ACL")
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn attributes_load_only_when_requested_and_recheck_on_refresh() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "inspect::attributes::tests::attributes_load_only_when_requested_and_recheck_on_refresh",
        |home| {
            gtk::init().unwrap();
            let path = home.join("item");
            fs::write(&path, []).unwrap();
            let (file, info) = properties(&path);
            let grid = gtk::Grid::new();
            let parent = gtk::Window::builder().child(&grid).build();
            let remote = gio::File::for_uri("sftp://private.invalid/item");
            assert_eq!(install(&grid, 0, &remote, &info), 0);
            assert_eq!(install(&grid, 0, &file, &info), 1);
            parent.present();
            let button = find(grid.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Show File Attributes")
            })
            .unwrap();
            wait_for(|| button.is_mapped());
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("File Attributes"))
            };
            assert!(dialog().is_none());
            button.emit_clicked();
            wait_for(|| dialog().is_some());
            let dialog = dialog().unwrap();
            let buffer = find(dialog.upcast_ref(), &|_: &gtk::TextView| true)
                .unwrap()
                .buffer();
            let contains = |s: &str| {
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .contains(s)
            };
            wait_for(|| contains("Extended attribute names"));
            let refresh = find(dialog.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Refresh")
            })
            .unwrap();
            let moved = home.join("moved");
            fs::rename(&path, &moved).unwrap();
            symlink(moved, &path).unwrap();
            refresh.emit_clicked();
            wait_for(|| contains("Could not read file attributes"));
            dialog.response(gtk::ResponseType::Close);
            parent.close();
        },
    );
}
