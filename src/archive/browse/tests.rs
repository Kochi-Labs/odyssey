use super::*;
use crate::archive::compress;
use std::{fs, io::Write, os::unix::fs::symlink};

fn fixture(folder: &Path, suffix: &str) -> PathBuf {
    let source = folder.join("Bücher");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("π.txt"), b"data").unwrap();
    let path = folder.join(format!("example.{suffix}"));
    let mut transfer = Transfer {
        cancel: &AtomicBool::new(false),
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    compress(std::iter::once(source), &path, &mut transfer).unwrap();
    path
}

#[test]
fn lists_folders_and_sizes_without_extracting_or_following_links() {
    for suffix in ["zip", "tar", "tar.gz", "tgz"] {
        let temp = tempfile::tempdir().unwrap();
        let path = fixture(temp.path(), suffix);
        let listing = scan(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(listing.total, 4);
        assert_eq!(listing.entries[Path::new("Bücher/empty")], None);
        assert_eq!(listing.entries[Path::new("Bücher/π.txt")], Some(4));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        let link = temp.path().join(format!("link.{suffix}"));
        symlink(&path, &link).unwrap();
        assert!(scan(&link, &AtomicBool::new(false)).is_err());
        assert_eq!(
            scan(&path, &AtomicBool::new(true)).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}

#[test]
fn rejects_unsafe_zip_entries_and_local_header_disagreements() {
    use zip::{ZipWriter, write::SimpleFileOptions};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("unsafe.zip");
    for name in ["../outside", "file", "link"] {
        let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        if name == "link" {
            zip.add_symlink(name, "target", options).unwrap();
        } else {
            zip.start_file(name, options).unwrap();
            zip.write_all(b"payload").unwrap();
        }
        let mut bytes = zip.finish().unwrap().into_inner();
        if name == "file" {
            bytes[30] = b'x';
        }
        fs::write(&source, bytes).unwrap();
        assert!(scan(&source, &AtomicBool::new(false)).is_err(), "{name}");
    }
}

#[test]
fn zip_header_seeks_do_not_read_ahead_outside_the_budget() {
    let mut source = io::Cursor::new([0; 8192]);
    let cancel = AtomicBool::new(false);
    {
        let mut reader = zip_input(&mut source, &cancel);
        reader.read_exact(&mut [0; 4]).unwrap();
        reader.seek(SeekFrom::Start(1024)).unwrap();
        reader.read_exact(&mut [0; 4]).unwrap();
    }
    assert_eq!(source.position(), 1028);
}

#[test]
fn entry_limits_and_cancellation_apply_before_publishing_results() {
    let mut listing = Listing::default();
    listing.add(PathBuf::from("item"), false, u64::MAX).unwrap();
    assert!(listing.add(PathBuf::from("item"), false, 0).is_err());
    assert!(listing.add(PathBuf::from("overflow"), false, 1).is_err());
    assert!(listing.add(PathBuf::from("large"), true, 1).is_err());
    assert!(
        listing
            .add(PathBuf::from("a".repeat(4097)), false, 0)
            .is_err()
    );
    listing.names = MAX_NAMES;
    assert!(listing.add(PathBuf::from("one"), false, 0).is_err());

    let cancel = AtomicBool::new(false);
    let mut limited = Limited {
        inner: io::Cursor::new(b"1234"),
        remaining: 2,
        cancel: &cancel,
    };
    let mut block = [0; 4];
    assert_eq!(limited.read(&mut block).unwrap(), 2);
    assert!(limited.read(&mut block).is_err());
    cancel.store(true, Ordering::Relaxed);
    assert!(limited.rewind().is_err());
    limited.remaining = 2;
    assert!(limited.read(&mut block).is_err());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn browse_archive_action_filters_the_selected_local_file() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "archive::browse::tests::browse_archive_action_filters_the_selected_local_file",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ArchiveTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("documents");
            fs::create_dir(&folder).unwrap();
            let source = fixture(&folder, "zip");
            let directory = Directory::for_folder(&gio::File::for_path(&folder));
            let model = directory.selection_model();
            let page = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default())
                .initial_page();
            let win = app.active_window().unwrap();
            wait_for(|| page.list.is_mapped() && directory.is_ready());
            let pos = (0..model.n_items())
                .find(|&i| can_browse(&directory, i))
                .unwrap();
            model.select_item(pos, true);
            gtk::prelude::WidgetExt::activate_action(&win, "win.browse-archive", None).unwrap();
            let dialog = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                .find(|d| d.title().as_deref() == Some("Browse Archive"))
                .unwrap();
            let widget = dialog.upcast_ref::<gtk::Widget>();
            let search = || find(widget, &|s: &gtk::SearchEntry| s.is_mapped());
            wait_for(|| search().is_some());
            assert!(
                find(widget, &|label: &gtk::Label| label
                    .text()
                    .ends_with("Read only"))
                .is_some()
            );
            assert!(widget.activate_action("transfer.paste", None).is_err());
            let list = find(widget, &|_: &gtk::ListView| true)
                .unwrap()
                .model()
                .unwrap();
            assert!(list.n_items() >= 2);
            search().unwrap().set_text(".TXT");
            wait_for(|| list.n_items() == 1);
            assert!(
                list.item(0)
                    .and_downcast::<gtk::StringObject>()
                    .unwrap()
                    .string()
                    .contains("π.txt")
            );
            dialog.response(gtk::ResponseType::Close);
            assert!(source.is_file());
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
            win.close();
        },
    );
}
