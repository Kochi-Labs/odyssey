use super::*;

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
    fs::write(child.join("0"), b"last row").unwrap();
    fs::write(root.join(".hidden"), b"").unwrap();
    let raw = OsStr::from_bytes(b"bad utf8 \xff");
    fs::write(root.join(raw), b"").unwrap();

    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.Test")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    // Finish enumeration before attaching a window, then rename a file.
    // The initial title and rows must be correct and the monitor must carry
    // changes across the interval between enumeration and attachment.
    let early = Directory::for_folder(&gio::File::for_path(&child));
    wait_for(|| early.n_items() == 250);
    fs::rename(child.join("0"), child.join("renamed")).unwrap();
    show_browser(&app, early);
    let early_window = app.active_window().unwrap();
    let early_list = find(early_window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let early_model = early_list.model().unwrap();
    assert_eq!(early_window.title().as_deref(), Some("folder with spaces"));
    wait_for(|| {
        early_model
            .item(249)
            .and_downcast::<gio::FileInfo>()
            .is_some_and(|i| i.name() == Path::new("renamed"))
    });
    let scroll = early_list.vadjustment().unwrap();
    wait_for(|| scroll.page_size() > 0. && scroll.upper() > scroll.page_size());
    scroll.set_value(scroll.upper() - scroll.page_size());
    let last_size = format!("Size {}", glib::format_size(8));
    wait_for(|| {
        find(early_list.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.tooltip_text().as_deref() == Some(last_size.as_str())
        })
        .is_some()
    });
    early_window.close();

    let missing = root.join("missing folder");
    show_browser(&app, Directory::for_folder(&gio::File::for_path(&missing)));
    let window = app.active_window().unwrap();
    let widget = window.upcast_ref::<gtk::Widget>();
    let list = find(widget, &|_: &gtk::ListView| true).unwrap();
    let hidden = find(widget, &|b: &gtk::ToggleButton| {
        b.tooltip_text().as_deref() == Some("Show hidden")
    })
    .unwrap();
    let up = find(widget, &|b: &gtk::Button| {
        b.tooltip_text().as_deref() == Some("Up")
    })
    .unwrap();
    let history_button = |action: &str| {
        find(widget, &|b: &gtk::Button| {
            b.action_name().as_deref() == Some(action)
        })
        .unwrap()
    };
    let back = history_button("win.back");
    let forward = history_button("win.forward");
    assert!(!back.is_sensitive());
    assert!(!forward.is_sensitive());
    assert!(
        app.actions_for_accel("<Alt>Left")
            .iter()
            .any(|a| a == "win.back")
    );
    assert!(
        app.actions_for_accel("<Alt>Right")
            .iter()
            .any(|a| a == "win.forward")
    );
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
    assert_eq!(window.title().as_deref(), Some("missing folder"));
    assert!(find(widget, &|label: &gtk::Label| label.text() == "Odyssey").is_none());
    assert!(up.is_sensitive());
    up.emit_clicked();
    wait_for(|| {
        names() == initial
            && find(widget, &|label: &gtk::Label| label.text() == "2 items").is_some()
    });
    let expected_size = format!("Size {}", glib::format_size(0));
    wait_for(|| {
        find(widget, &|label: &gtk::Label| {
            label.tooltip_text().as_deref() == Some(expected_size.as_str())
        })
        .is_some()
    });
    fs::write(root.join(raw), b"updated").unwrap();
    let updated_size = format!("Size {}", glib::format_size(7));
    wait_for(|| {
        find(widget, &|label: &gtk::Label| {
            label.tooltip_text().as_deref() == Some(updated_size.as_str())
        })
        .is_some()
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
    let nested = child.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("leaf"), b"").unwrap();
    let in_child = || {
        names()
            .first()
            .is_some_and(|name| name == Path::new("nested"))
    };
    let in_nested = || names() == [Path::new("leaf")];
    wait_for(in_child);
    list.emit_by_name::<()>("activate", &[&0u32]);
    wait_for(in_nested);
    assert!(!forward.is_sensitive());

    back.emit_clicked();
    wait_for(in_child);
    back.emit_clicked();
    wait_for(|| names() == initial);
    forward.emit_clicked();
    wait_for(in_child);
    forward.emit_clicked();
    wait_for(in_nested);
    assert!(!forward.is_sensitive());

    back.emit_clicked();
    wait_for(in_child);
    assert!(forward.is_sensitive());
    up.emit_clicked();
    wait_for(|| names() == initial);
    assert!(!forward.is_sensitive());
    fs::remove_dir_all(&child).unwrap();
    fs::remove_file(root.join(raw)).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Only hidden items").is_some());
    fs::remove_file(root.join(".hidden")).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Empty folder").is_some());
    let places = find(widget, &|b: &gtk::ToggleButton| {
        b.tooltip_text().as_deref() == Some("Places")
    })
    .expect("Places toggle");
    let sidebar =
        find(widget, &|b: &gtk::Box| b.has_css_class("odyssey-sidebar")).expect("Places sidebar");
    places.set_active(false);
    wait_for(|| !sidebar.is_visible());
    places.set_active(true);
    wait_for(|| sidebar.is_visible());
    let filesystem = find(widget, &|button: &gtk::Button| {
        find(button.upcast_ref(), &|label: &gtk::Label| {
            label.text() == "File System"
        })
        .is_some()
    })
    .expect("File System place");
    filesystem.emit_clicked();
    wait_for(|| !up.is_sensitive() && filesystem.has_css_class("current"));
    assert_eq!(window.title().as_deref(), Some("File System"));
    back.emit_clicked();
    wait_for(|| {
        up.is_sensitive()
            && find(widget, &|label: &gtk::Label| label.text() == "Empty folder").is_some()
    });
    window.close();
    fs::remove_dir(root).unwrap();
}
