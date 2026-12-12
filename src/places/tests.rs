use super::*;
use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    time::{Duration, Instant},
};

fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
    if let Some(result) = widget.downcast_ref::<T>().filter(|w| matches(w)) {
        return Some(result.clone());
    }
    let mut child = widget.first_child();
    while let Some(w) = child {
        if let Some(result) = find(&w, matches) {
            return Some(result);
        }
        child = w.next_sibling();
    }
    None
}

#[track_caller]
fn wait_for(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for Places");
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn typed_path_history_and_missing_bookmarks() {
    // Isolate both the GTK thread and the user's configuration.
    crate::tests::in_private_trash_session(
        "places::tests::typed_path_history_and_missing_bookmarks",
        |home| {
            gtk::init().unwrap();
            let target = home.join("my reports");
            let raw = home.join(OsStr::from_bytes(b"raw-\xff"));
            fs::create_dir(&target).unwrap();
            fs::create_dir(&raw).unwrap();
            fs::write(home.join("note"), b"hello").unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.LocationTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = crate::Directory::for_folder(&gio::File::for_path(home));
            crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let root = window.upcast_ref::<gtk::Widget>();
            let navigate = |action| root.activate_action(action, None).unwrap();
            let current = || directory.file().unwrap().path().unwrap();
            let button = |name: &str| {
                find(root, &|button: &gtk::Button| {
                    find(button.upcast_ref(), &|l: &gtk::Label| l.text() == name).is_some()
                })
            };
            let error = || {
                find(root, &|label: &gtk::Label| {
                    label.is_visible() && label.text().starts_with("Could not open ")
                })
                .is_some()
            };
            let entry = find(root, &|e: &gtk::Entry| {
                e.tooltip_text().as_deref() == Some("Folder location (Ctrl+L)")
            })
            .unwrap();
            assert!(
                app.actions_for_accel("<Control>l")
                    .iter()
                    .any(|s| s == "win.location")
            );
            navigate("win.location");
            assert!(WidgetExt::is_visible(&entry));
            wait_for(|| directory.n_items() >= 3);
            entry.set_text("~/my reports");
            entry.emit_activate();
            // Escape cancels even a valid request before its callback runs.
            let keys = entry
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
                .find(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
                .unwrap();
            assert!(keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::gdk::Key::Escape,
                    &0u32,
                    &gtk::gdk::ModifierType::empty()
                ]
            ));
            assert!(!WidgetExt::is_visible(&entry));
            let list = find(root, &|_: &gtk::ListView| true).unwrap();
            let focused = gtk::prelude::RootExt::focus(&window).unwrap();
            assert!(focused == list || focused.is_ancestor(&list));
            navigate("win.location");
            entry.set_text("~/note");
            entry.emit_activate();
            wait_for(error);
            assert_eq!(current(), home);
            entry.set_text("~/my reports");
            entry.emit_activate();
            wait_for(|| current() == target && !WidgetExt::is_visible(&entry));
            button("Pin Folder").unwrap().emit_clicked();
            wait_for(|| button("my reports").is_some());
            navigate("win.back");
            wait_for(|| current() == home && directory.n_items() >= 3);
            fs::remove_dir(&target).unwrap();
            button("my reports").unwrap().emit_clicked();
            wait_for(error);
            assert_eq!(current(), home);
            // The display replacement character must not become a path component.
            let index = (0..directory.n_items())
                .find(|&i| directory.file_at(i).unwrap().path() == Some(raw.clone()))
                .unwrap();
            list.emit_by_name::<()>("activate", &[&index]);
            wait_for(|| current() == raw);
            navigate("win.location");
            assert!(entry.text().is_empty());
            entry.set_text(home.to_str().unwrap());
            entry.emit_activate();
            wait_for(|| current() == home);
            navigate("win.back");
            wait_for(|| current() == raw);
            window.close();
        },
    );
}
