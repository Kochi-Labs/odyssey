use crate::tests::{find, in_private_trash_session, wait_for};
use gtk::{gio, prelude::*};
use std::{fs, path::Path};

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn navigation_refresh_and_searchable_guide() {
    in_private_trash_session(
        "shortcuts::tests::navigation_refresh_and_searchable_guide",
        |home| {
            gtk::init().unwrap();
            let folder = home.join("folder");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("keep"), []).unwrap();
            fs::write(folder.join(".dot"), []).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ShortcutsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(&folder));
            crate::show_browser(&app, dir.clone(), &Default::default());
            let win = app.active_window().unwrap();
            let root = win.upcast_ref::<gtk::Widget>();
            let press = |key: &str| {
                let actions = app.actions_for_accel(key);
                assert_eq!(actions.len(), 1, "expected one binding for {key}");
                root.activate_action(actions[0].as_str(), None).unwrap();
            };
            wait_for(|| dir.is_ready() && dir.n_items() == 1);
            press("<Control>h");
            wait_for(|| dir.n_items() == 2);
            let hidden = find(root, &|b: &gtk::ToggleButton| {
                b.tooltip_text().as_deref() == Some("Show hidden")
            })
            .unwrap();
            assert!(hidden.is_active());
            hidden.emit_clicked();
            wait_for(|| dir.n_items() == 1);
            let model = dir.selection_model();
            model.select_item(0, true);

            // Simulate a backend without monitoring. A real refresh must enumerate,
            // keep the selected path when its position moves, and retain the filter.
            dir.stop();
            dir.set_filter_text("keep");
            fs::write(folder.join("a-keep"), []).unwrap();
            press("F5");
            wait_for(|| dir.n_items() == 2);
            assert_eq!(dir.filter_text().as_str(), "keep");
            assert_eq!(model.selection().size(), 1);
            assert_eq!(
                dir.file_at(model.selection().minimum())
                    .unwrap()
                    .path()
                    .unwrap(),
                folder.join("keep")
            );

            press("<Alt>Up");
            wait_for(|| {
                dir.file().and_then(|f| f.path()).as_deref() == Some(home) && dir.is_ready()
            });
            let missing = home.join("missing");
            dir.open(&gio::File::for_path(&missing));
            wait_for(|| dir.has_error());
            fs::create_dir(&missing).unwrap();
            fs::write(missing.join("recovered"), []).unwrap();
            press("<Control>r");
            wait_for(|| dir.is_ready() && dir.n_items() == 1);
            assert_eq!(
                dir.file_at(0).unwrap().basename().as_deref(),
                Some(Path::new("recovered"))
            );

            press("<Control>f");
            let before = gtk::prelude::RootExt::focus(&win).unwrap();
            press("F1");
            let help = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                .find(|d| d.title().as_deref() == Some("Keyboard Shortcuts"))
                .unwrap();
            assert!(help.is_modal());
            let query = find(help.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
            let result = |text: &str| {
                find(help.upcast_ref(), &|l: &gtk::Label| l.text() == text)
                    .unwrap()
                    .ancestor(gtk::ListBoxRow::static_type())
                    .unwrap()
            };
            query.set_text("refresh");
            assert!(result("Refresh folder").is_visible());
            assert!(!result("Show hidden files").is_visible());
            query.set_text("F5");
            assert!(result("Refresh folder").is_visible());
            help.response(gtk::ResponseType::Close);
            wait_for(|| gtk::prelude::RootExt::focus(&win).as_ref() == Some(&before));
            win.close();
        },
    );
}
