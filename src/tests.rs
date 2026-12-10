use super::*;

fn info(name: &str, kind: gio::FileType) -> gio::FileInfo {
    let file = gio::FileInfo::new();
    file.set_display_name(name);
    file.set_file_type(kind);
    file
}

#[test]
fn folders_sort_before_files_and_peers_sort_by_name() {
    let folder = info("zoo", gio::FileType::Directory);
    let apple = info("apple", gio::FileType::Regular);
    let berry = info("berry", gio::FileType::Regular);
    assert_eq!(file_order(&folder, &apple), Ordering::Less);
    assert_eq!(file_order(&berry, &apple), Ordering::Greater);
    assert_eq!(file_order(&apple, &apple), Ordering::Equal);
}
// Run with an isolated display, e.g. xvfb-run -a cargo test -- --ignored.
#[test]
#[ignore = "requires a GTK display"]
fn browser_navigates_filters_and_preserves_filename_bytes() {
    use std::{
        ffi::OsStr,
        fs,
        os::unix::ffi::OsStrExt,
        path::Path,
        time::{Duration, Instant},
    };

    fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
        if let Some(found) = widget.downcast_ref::<T>().filter(|found| matches(found)) {
            return Some(found.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, matches) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    fn wait_for(ready: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let limit = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < limit, "timed out waiting for the browser");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-test-XXXXXX")).unwrap();
    let child = root.join("folder with spaces");
    fs::create_dir(&child).unwrap();
    // A large first batch should still be pending when the user navigates back.
    for i in 0..250 {
        fs::write(child.join(i.to_string()), b"").unwrap();
    }
    fs::write(root.join(".hidden"), b"").unwrap();
    let raw = OsStr::from_bytes(b"bad utf8 \xff");
    fs::write(root.join(raw), b"").unwrap();

    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.Test")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let missing = root.join("missing folder");
    show_browser(&app, &gio::File::for_path(&missing));
    let window = app.active_window().unwrap();
    let widget = window.upcast_ref::<gtk::Widget>();
    let list = find(widget, &|_: &gtk::ListView| true).unwrap();
    let hidden = find(widget, &|b: &gtk::ToggleButton| {
        b.label().as_deref() == Some("Show hidden")
    })
    .unwrap();
    let up = find(widget, &|b: &gtk::Button| {
        b.label().as_deref() == Some("Up")
    })
    .unwrap();
    let model = list.model().unwrap();
    let names = || {
        model
            .iter::<glib::Object>()
            .map(|i| i.unwrap().downcast::<gio::FileInfo>().unwrap().name())
            .collect::<Vec<_>>()
    };
    let folder = Path::new("folder with spaces");
    let initial = [folder.to_owned(), Path::new(raw).to_owned()];
    let read_error = || {
        find(widget, &|label: &gtk::Label| {
            label.is_visible() && label.text().starts_with("Could not read folder:")
        })
        .is_some()
    };
    wait_for(read_error);
    assert!(names().is_empty());
    assert!(up.is_sensitive());
    up.emit_clicked();
    wait_for(|| {
        names() == initial
            && find(widget, &|label: &gtk::Label| label.text() == "2 items").is_some()
    });
    assert!(!read_error());
    let info = model.item(1).and_downcast::<gio::FileInfo>().unwrap();
    let file = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
        .unwrap();
    assert_eq!(file.path().unwrap(), root.join(raw));
    hidden.set_active(true);
    wait_for(|| names().contains(&Path::new(".hidden").to_owned()));
    hidden.set_active(false);
    wait_for(|| names() == initial);

    list.emit_by_name::<()>("activate", &[&0u32]);
    up.emit_clicked();
    wait_for(|| {
        find(widget, &|l: &gtk::Label| l.text() == "2 items").is_some() && names() == initial
    });
    list.emit_by_name::<()>("activate", &[&0u32]);
    wait_for(|| {
        names().len() == 250 && find(widget, &|l: &gtk::Label| l.text() == "250 items").is_some()
    });
    up.emit_clicked();
    wait_for(|| names() == initial);
    fs::remove_dir_all(&child).unwrap();
    fs::remove_file(root.join(raw)).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Only hidden items").is_some());
    fs::remove_file(root.join(".hidden")).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Empty folder").is_some());
    window.close();
    fs::remove_dir(root).unwrap();
}
