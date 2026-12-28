use super::*;
use crate::archive::compress;
use std::{fs, io::Write, os::unix::fs::symlink, path::PathBuf};

fn fixture(folder: &Path, suffix: &str) -> PathBuf {
    let source = folder.join("Bücher");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("π.txt"), b"data").unwrap();
    let path = folder.join(format!("example.{suffix}"));
    let mut transfer = Transfer {
        creation: None,
        reviewed: None,
        cancel: &AtomicBool::new(false),
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    compress(std::iter::once(source), &path, &mut transfer).unwrap();
    path
}

#[test]
fn lists_folders_and_sizes_without_extracting_or_following_links() {
    for suffix in ["zip", "tar", "tar.gz", "tgz", "tar.xz", "7z"] {
        let temp = tempfile::tempdir().unwrap();
        let path = fixture(temp.path(), suffix);
        let listing = scan(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(listing.total, 4);
        let children = listing.try_children(Path::new("Bücher"), "", true).unwrap();
        assert_eq!(children.len(), 2);
        assert_eq!(
            listing.try_path(children[0]).unwrap(),
            Path::new("Bücher/empty")
        );
        assert_eq!(listing.size(children[0]), None);
        assert_eq!(
            listing.try_path(children[1]).unwrap(),
            Path::new("Bücher/π.txt")
        );
        assert_eq!(listing.size(children[1]), Some(4));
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
    let cancel = AtomicBool::new(false);
    let mut listing = Builder::new(&cancel);
    listing.add(Path::new("item"), false, u64::MAX).unwrap();
    assert!(listing.add(Path::new("item"), false, 0).is_err());
    assert!(listing.add(Path::new("overflow"), false, 1).is_err());
    assert!(listing.add(Path::new("large"), true, 1).is_err());
    assert!(listing.add(Path::new(&"a".repeat(4097)), false, 0).is_err());
    listing.protected = true;
    listing.memory_limit = 4;
    assert!(listing.add(Path::new("one"), false, 0).is_err());
    let mut exact = Limited {
        inner: io::Cursor::new(b"12"),
        remaining: 2,
        cancel: &cancel,
    };
    let mut decoded = Vec::new();
    exact.read_to_end(&mut decoded).unwrap();
    assert_eq!(decoded, b"12");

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
fn spilled_and_resident_indices_preserve_identity_and_selection() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let cancel = AtomicBool::new(false);
    for limit in [18, 8192] {
        let mut listing = Builder::new(&cancel);
        listing.memory_limit = limit;
        let raw = Path::new(OsStr::from_bytes(b"d/report-\xff"));
        let other = Path::new(OsStr::from_bytes(b"d/report-\xfe"));
        listing.add(raw, false, 17).unwrap();
        let first = listing
            .index
            .try_children(Path::new(""), "REPORT", false)
            .unwrap()[0];
        for path in [
            other,
            Path::new(".cache/data"),
            Path::new("z.txt"),
            Path::new("d/.x/inner"),
            Path::new("aa/π.txt"),
        ] {
            listing.add(path, false, 4).unwrap();
        }
        listing.add(Path::new("d/"), true, 0).unwrap();
        assert!(listing.add(Path::new("d"), true, 0).is_err());
        assert!(listing.add(Path::new("aa"), false, 0).is_err());
        assert!(listing.add(Path::new("z.txt/child"), false, 0).is_err());
        let index = listing.finish();
        let find = |parent: &str, q: &str, hidden: bool| {
            index
                .try_children(Path::new(parent), q, hidden)
                .unwrap()
                .into_iter()
                .map(|id| index.try_path(id).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(index.try_path(first).unwrap(), raw);
        assert_eq!(find("", "REPORT", false), [other, raw]);
        assert_eq!(
            find("", "", false),
            [Path::new("aa"), Path::new("d"), Path::new("z.txt")]
        );
        assert_eq!(find("", "inner", false).len(), 0);
        assert_eq!(find("", "inner", true).len(), 1);
        assert_eq!(find("", "Π.TXT", false), [Path::new("aa/π.txt")]);
        assert_eq!(find("d", "file", false), [other, raw]);
        assert_eq!(find("d", &glib::format_size(17), false), [raw]);
    }
}

#[test]
fn provisional_listing_never_publishes_a_changed_source() {
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path(), "zip");
    let cancel = AtomicBool::new(false);
    let mut called = false;
    let result = scan_progress(&source, &cancel, |partial| {
        assert!(partial.len() > 0);
        called = true;
        fs::rename(&source, temp.path().join("moved.zip"))?;
        fs::write(&source, b"replacement")
    });
    assert!(called && result.is_err());
}

#[test]
#[ignore = "set ODYSSEY_ARCHIVE_BENCH=1 to measure generated ZIP64 listings in release mode"]
fn zip_index_benchmark() {
    use std::{process::Command, time::Instant};
    if std::env::var_os("ODYSSEY_ARCHIVE_BENCH").is_none() {
        return;
    }
    if let Some(input) = std::env::var_os("ODYSSEY_BENCH_ZIP") {
        let source = Path::new(&input);
        let memory = |key: &str| {
            fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .find(|v| v.starts_with(key))
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let before = memory("VmRSS:");
        let start = Instant::now();
        let mut first = None;
        let index = scan_progress(source, &AtomicBool::new(false), |_| {
            first.get_or_insert_with(|| start.elapsed());
            Ok(())
        })
        .unwrap();
        let root = Path::new("");
        let rows = index.try_children(root, "", true).unwrap();
        let complete = start.elapsed();
        let t = Instant::now();
        let found = index.try_children(root, "099999.TXT", false).unwrap();
        let search = t.elapsed();
        assert_eq!(found.len(), 1);
        assert_eq!(rows.len(), 100_000);
        eprintln!(
            "{} first_header={:?} complete={complete:?} search={search:?} peak_delta_KiB={}",
            source.display(),
            first.unwrap(),
            memory("VmHWM:").saturating_sub(before)
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for n in [0, 80] {
        let path = tmp.path().join(format!("prefix-{n}.zip"));
        let mut zip = zip::ZipWriter::new(io::BufWriter::new(fs::File::create(&path).unwrap()));
        let prefix = "a".repeat(n);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..100_000 {
            zip.start_file(
                format!("{prefix}{:06}.txt", (i * 7919u64) % 100_000),
                options,
            )
            .unwrap();
        }
        zip.finish().unwrap().flush().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "archive::browse::tests::zip_index_benchmark",
                "--ignored",
                "--nocapture",
            ])
            .env("ODYSSEY_BENCH_ZIP", path)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn browse_archive_action_filters_the_selected_local_file() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    fn check_drag(view: &gtk::Widget, model: &gtk::SelectionModel) {
        let source = view
            .observe_controllers()
            .iter::<glib::Object>()
            .flatten()
            .find_map(|c| c.downcast::<gtk::DragSource>().ok())
            .unwrap();
        let bounds = || {
            find(view, &|image: &gtk::Image| {
                image.is_mapped() && image.width() > 0
            })
            .and_then(|image| image.compute_bounds(view))
        };
        wait_for(|| bounds().is_some());
        let center = bounds().unwrap().center();
        let prepare = || {
            source.emit_by_name::<Option<gtk::gdk::ContentProvider>>(
                "prepare",
                &[&f64::from(center.x()), &f64::from(center.y())],
            )
        };
        model.unselect_all();
        assert!(prepare().is_none());
        model.select_item(0, true);
        assert!(prepare().is_some());
    }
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
            let widget = win.upcast_ref::<gtk::Widget>();
            let search = || find(widget, &|s: &gtk::SearchEntry| s.is_mapped());
            wait_for(|| search().is_some());
            let view = find(widget, &|v: &gtk::ListView| {
                v.widget_name() == "archive-members"
            })
            .unwrap();
            assert!(view.enables_rubberband());
            assert!(view.activate_action("transfer.paste", None).is_err());
            let list = view.model().unwrap();
            wait_for(|| {
                find(widget, &|s: &gtk::Label| {
                    s.text().contains("Listing complete")
                })
                .is_some()
            });
            assert!(
                find(widget, &|label: &gtk::Label| label
                    .text()
                    .ends_with("Read only"))
                .is_some()
            );
            assert!(!page.list.is_mapped());
            assert_eq!(list.n_items(), 1);
            check_drag(view.upcast_ref(), &list);
            view.emit_by_name::<()>("activate", &[&0u32]);
            wait_for(|| list.n_items() == 2);
            search().unwrap().set_text(".TXT");
            wait_for(|| list.n_items() == 1);
            view.emit_by_name::<()>("activate", &[&0u32]);
            wait_for(|| {
                find(widget, &|s: &gtk::TextView| {
                    s.is_mapped() && s.buffer().char_count() == 4
                })
                .is_some()
            });
            list.select_item(0, true);
            let toggle = find(widget, &|button: &gtk::ToggleButton| {
                button.is_mapped() && button.tooltip_text().as_deref() == Some("Toggle grid view")
            })
            .unwrap();
            toggle.set_active(true);
            wait_for(|| {
                find(widget, &|v: &gtk::GridView| {
                    v.widget_name() == "archive-members" && v.is_mapped() && v.enables_rubberband()
                })
                .is_some()
            });
            assert!(list.is_selected(0));
            let grid = find(widget, &|v: &gtk::GridView| {
                v.widget_name() == "archive-members" && v.is_mapped()
            })
            .unwrap();
            check_drag(grid.upcast_ref(), &list);
            search().unwrap().set_text("no match");
            wait_for(|| list.n_items() == 0);
            search().unwrap().set_text("");
            wait_for(|| list.n_items() == 2);
            for _ in 0..2 {
                gtk::prelude::WidgetExt::activate_action(&win, "win.back", None).unwrap();
            }
            wait_for(|| page.list.is_mapped());
            assert!(model.is_selected(pos));
            assert!(source.is_file());
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
            win.close();
        },
    );
}
