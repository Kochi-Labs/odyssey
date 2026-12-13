use super::*;
use rustix::fs::inotify;
use std::{
    ffi::OsStr,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, fs::symlink},
};

fn watched(path: &Path, event: inotify::WatchFlags) -> std::os::fd::OwnedFd {
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&watch, path, event).unwrap();
    watch
}

fn no_reads(watch: &std::os::fd::OwnedFd) {
    let mut buf = [MaybeUninit::uninit(); 256];
    assert_eq!(
        inotify::Reader::new(watch, &mut buf).next().unwrap_err(),
        rustix::io::Errno::AGAIN
    );
}

#[test]
fn exact_groups_respect_subfolders_links_and_unique_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, data) in [
        ("one", "ab"),
        ("equal", "ab"),
        ("different", "ba"),
        ("only size", "unique"),
        ("empty", ""),
        ("empty 2", ""),
    ] {
        fs::write(root.join(name), data).unwrap();
    }
    // Raw bytes survive navigation and do not participate in content identity.
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let nested = sub.join(OsStr::from_bytes(b"name-\xff"));
    fs::write(&nested, b"ba").unwrap();
    fs::hard_link(root.join("one"), root.join("alias")).unwrap();
    symlink(root.join("one"), root.join("link")).unwrap();
    symlink(root, sub.join("loop")).unwrap();
    let unique = watched(&root.join("only size"), inotify::WatchFlags::ACCESS);
    let scan_here = |recursive| scan(root, recursive, &gio::Cancellable::new()).unwrap();
    let flat = scan_here(false);
    assert_eq!(flat.skipped, 0);
    assert_eq!(flat.groups.len(), 2);
    let names: Vec<_> = flat
        .groups
        .iter()
        .map(|(size, paths)| (*size, paths.len()))
        .collect();
    assert_eq!(names, [(2, 2), (0, 2)]);
    assert!(flat.groups[0].1.contains(&root.join("equal")));
    assert!(
        flat.groups[0]
            .1
            .iter()
            .any(|p| *p == root.join("one") || *p == root.join("alias"))
    );
    let recursive = scan_here(true);
    assert_eq!(recursive.groups.len(), 3);
    assert!(
        recursive
            .groups
            .iter()
            .any(|(_, paths)| paths == &[root.join("different"), nested.clone()])
    );
    no_reads(&unique);
}

#[test]
fn equal_hash_candidates_still_need_byte_confirmation_and_unchanged_files() {
    let dir = tempfile::tempdir().unwrap();
    let capture = |name: &str, content: &[u8]| {
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        Entry {
            stamp: Stamp::from(&fs::metadata(&path).unwrap()),
            path,
        }
    };
    let lost = capture("lost", b"ab");
    let a = capture("a", b"ab");
    let b = capture("b", b"ab");
    let other = capture("other", b"ba");
    let changed = capture("changed", b"ab");
    let replacement = capture("replacement", b"ab");
    fs::rename(&replacement.path, &lost.path).unwrap();
    fs::remove_file(&changed.path).unwrap();
    let mut skipped = 0;
    let groups = confirm(
        vec![lost, a, other, changed, b],
        &mut [vec![0; 1], vec![0; 1]],
        &gio::Cancellable::new(),
        &mut skipped,
    )
    .unwrap();
    assert_eq!(skipped, 2);
    let paths: Vec<_> = groups
        .into_iter()
        .filter(|g| g.len() > 1)
        .flat_map(|g| g.into_iter().map(|entry| entry.path))
        .collect();
    assert_eq!(paths, [dir.path().join("a"), dir.path().join("b")]);
}

#[test]
fn unreadable_candidates_do_not_hide_accessible_matches() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let locked = dir.path().join("locked");
    for path in [&a, &b, &locked] {
        fs::write(path, b"same").unwrap();
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // A privileged test runner is still allowed to read the fixture.
    if File::open(&locked).is_err() {
        let report = scan(dir.path(), false, &gio::Cancellable::new()).unwrap();
        assert_eq!(report.groups, [(4, vec![a, b])]);
        assert_eq!(report.skipped, 1);
    }
}

#[test]
fn cancellation_interrupts_a_content_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large");
    File::create(&path)
        .unwrap()
        .set_len(256 * 1024 * 1024)
        .unwrap();
    let entry = Entry {
        stamp: Stamp::from(&fs::metadata(&path).unwrap()),
        path,
    };
    let watch = watched(&entry.path, inotify::WatchFlags::ACCESS);
    let cancel = gio::Cancellable::new();
    let worker_cancel = cancel.clone();
    let job = std::thread::spawn(move || digest(&entry, &mut [0; 64], &worker_cancel));
    let mut buf = [MaybeUninit::uninit(); 256];
    let start = std::time::Instant::now();
    let mut events = inotify::Reader::new(&watch, &mut buf);
    while let Err(rustix::io::Errno::AGAIN) = events.next() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    cancel.cancel();
    assert_eq!(
        job.join().unwrap().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert!(scan(dir.path(), false, &cancel).is_err());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn folder_and_dialog_read_no_contents_until_scan_and_can_reveal_a_match() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "duplicates::tests::folder_and_dialog_read_no_contents_until_scan_and_can_reveal_a_match",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.DuplicateTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("fixture");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("a"), b"example").unwrap();
            fs::write(folder.join("b"), b"example").unwrap();
            let watch = watched(&folder.join("a"), inotify::WatchFlags::ACCESS);
            let dir = crate::Directory::for_folder(&gio::File::for_path(&folder));
            let _tabs = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| dir.is_ready() && main.is_mapped());
            no_reads(&watch);
            gtk::prelude::WidgetExt::activate_action(&main, "win.find-duplicates", None).unwrap();
            let dialog = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Window>().ok())
                .find(|w| w.title().as_deref() == Some("Find Identical Files"))
                .unwrap();
            wait_for(|| dialog.is_mapped());
            no_reads(&watch);
            let button = |label: &str| {
                find(dialog.upcast_ref(), &|b: &gtk::Button| {
                    b.label().as_deref() == Some(label)
                })
                .unwrap()
            };
            button("Scan").emit_clicked();
            let list = find(dialog.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
            let model = list.model().unwrap();
            wait_for(|| model.n_items() == 2 && button("Scan").is_sensitive());
            model.select_item(1, true);
            button("Reveal in Folder").emit_clicked();
            wait_for(|| dir.selection_model().is_selected(1) && !dialog.is_visible());
            assert_eq!(dir.file_at(1).unwrap().path().unwrap(), folder.join("b"));
        },
    );
}
