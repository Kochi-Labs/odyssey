use super::*;
use std::{ffi::OsStr, os::unix::fs::symlink};

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn local(path: &std::path::Path) -> Target {
    let file = gio::File::for_path(path);
    let info = file
        .query_info(
            "standard::type,unix::device,unix::inode",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .unwrap();
    Target::from_info(&file, &info).unwrap()
}

#[test]
fn calculates_compares_and_revalidates_the_selected_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("download");
    fs::write(&path, b"abc").unwrap();
    let target = local(&path);
    let cancel = gio::Cancellable::new();
    let digest = target.calculate(&cancel).unwrap();
    assert_eq!(digest.text, ABC);
    assert_eq!(
        digest.compare(&format!(" {}\n", ABC.to_uppercase())),
        "SHA-256 matches."
    );
    assert_eq!(digest.compare(&"0".repeat(64)), "SHA-256 mismatch.");
    for malformed in ["abc", &"g".repeat(64)] {
        assert!(digest.compare(malformed).starts_with("Invalid SHA-256"));
    }
    fs::write(&path, b"abcd").unwrap();
    assert!(digest.check(&target, &cancel).is_err());
    fs::rename(&path, dir.path().join("moved")).unwrap();
    symlink(OsStr::new("moved"), &path).unwrap();
    assert!(target.calculate(&cancel).is_err());
    fs::remove_file(&path).unwrap();
    assert!(target.calculate(&cancel).is_err());
}

#[test]
fn streams_with_bounded_reads_and_stops_when_cancelled() {
    let cancel = gio::Cancellable::new();
    let mut calls = 0;
    let result = stream(&cancel, |buf| {
        calls += 1;
        assert_eq!(buf.len(), 64 * 1024);
        if calls == 2 {
            cancel.cancel();
        }
        Ok(buf.len())
    });
    assert!(result.is_err());
    assert_eq!(calls, 2);
}

#[test]
fn changed_input_never_gets_a_digest() {
    use rustix::fs::inotify;
    use std::{
        io::Write,
        time::{Duration, Instant},
    };
    // Wait for the hash worker's first actual read before writing. Its
    // initial revision has already been taken, and the file is still open.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("download");
    let mut writer = File::create(&path).unwrap();
    writer.set_len(64 * 1024 * 1024).unwrap();
    let target = local(&path);
    let events = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&events, &path, inotify::WatchFlags::ACCESS).unwrap();
    let worker = std::thread::spawn(move || target.calculate(&gio::Cancellable::new()));
    let mut event = [0; 512];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rustix::io::read(&events, &mut event[..]) {
            Ok(_) => break,
            Err(rustix::io::Errno::AGAIN) if Instant::now() < deadline && !worker.is_finished() => {
                std::thread::sleep(Duration::from_millis(1));
            }
            other => panic!("No read event from the checksum worker: {other:?}"),
        }
    }
    writer.write_all(b"changed during hashing").unwrap();
    assert_eq!(worker.join().unwrap().err().unwrap().to_string(), CHANGED);
}

#[test]
fn remote_file_versions_and_streams_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("download");
    fs::write(&path, b"abc").unwrap();
    // Exercise the GIO stream path on a backend that exposes a version on
    // both the directory entry and the open input stream.
    let cancel = gio::Cancellable::new();
    let file = gio::File::for_path(&path);
    let target = Target::Remote {
        file,
        selected_id: None,
    };
    let digest = target.calculate(&cancel).unwrap();
    assert_eq!(digest.text, ABC);
    fs::rename(&path, dir.path().join("old")).unwrap();
    fs::write(path, b"abcd").unwrap();
    assert!(digest.check(&target, &cancel).is_err());
    let unversioned = gio::FileInfo::new();
    unversioned.set_file_type(gio::FileType::Regular);
    assert!(remote_revision(&unversioned, None).is_err());
    unversioned.set_attribute_string("etag::value", "W/weak");
    assert!(remote_revision(&unversioned, None).is_err());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn properties_hashes_only_on_request_and_rechecks_before_comparing() {
    crate::tests::in_private_trash_session(
        "inspect::checksum::tests::properties_hashes_only_on_request_and_rechecks_before_comparing",
        |home| {
            use crate::tests::{find, wait_for};
            use rustix::fs::inotify;
            gtk::init().unwrap();
            let path = home.join("download");
            fs::write(&path, b"abc").unwrap();
            let events = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&events, &path, inotify::WatchFlags::ACCESS).unwrap();
            let file = gio::File::for_path(&path);
            let info = file
                .query_info(
                    "standard::type,unix::device,unix::inode",
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    gio::Cancellable::NONE,
                )
                .unwrap();
            let grid = gtk::Grid::new();
            // Exercise wrapping digests inside the actual Properties viewport.
            let window = gtk::Window::builder()
                .default_width(460)
                .child(&crate::inspect::properties_scroll(&grid))
                .build();
            install(&grid, 0, &file, &info);
            window.present();
            let button = |name: &str| {
                find(grid.upcast_ref(), &|b: &gtk::Button| {
                    b.label().as_deref() == Some(name)
                })
                .unwrap()
            };
            let label = |msg: &str| {
                find(grid.upcast_ref(), &|l: &gtk::Label| {
                    l.label().starts_with(msg)
                })
                .is_some()
            };
            let calc = button("Calculate");
            let compare = button("Compare");
            wait_for(|| calc.is_mapped());
            assert!(!compare.is_sensitive());
            assert_eq!(
                rustix::io::read(&events, &mut [0; 512][..]),
                Err(rustix::io::Errno::AGAIN)
            );
            calc.emit_clicked();
            wait_for(|| compare.is_sensitive());
            assert!(label(ABC));
            assert!(rustix::io::read(&events, &mut [0; 512][..]).is_ok());
            let entry = find(grid.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
            entry.set_text(ABC);
            compare.emit_clicked();
            wait_for(|| label("SHA-256 matches."));
            button("Copy Digest").emit_clicked();
            wait_for(|| label("Digest copied."));
            assert_eq!(
                glib::MainContext::default()
                    .block_on(calc.clipboard().read_text_future())
                    .unwrap()
                    .as_deref(),
                Some(ABC)
            );
            fs::write(&path, b"changed").unwrap();
            compare.emit_clicked();
            wait_for(|| label("Could not verify SHA-256"));
            assert!(!label(ABC));
            assert!(!compare.is_sensitive());
            window.close();
        },
    );
}
