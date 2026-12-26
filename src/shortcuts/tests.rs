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
            let list = find(help.upcast_ref(), &|_: &gtk::ListBox| true).unwrap();
            wait_for(|| list.row_at_index(1).is_some_and(|row| row.height() > 0));
            assert!(crate::accessibility::has_picker_selection(&query));
            let keys = query
                .observe_controllers()
                .iter::<gtk::glib::Object>()
                .flatten()
                .filter_map(|obj| obj.downcast::<gtk::EventControllerKey>().ok())
                .find(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
                .unwrap();
            let focus = gtk::prelude::RootExt::focus(&help).unwrap();
            assert!(keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::gdk::Key::Down,
                    &0u32,
                    &gtk::gdk::ModifierType::empty()
                ]
            ));
            let second = list.selected_row().unwrap();
            assert_eq!(second.index(), 1);
            assert!(crate::accessibility::has_direct_label(second.upcast_ref()));
            assert_eq!(gtk::prelude::RootExt::focus(&help), Some(focus));
            query.emit_activate();
            assert!(help.is_visible());
            query.set_text("missing shortcut 012345");
            assert!(list.selected_row().is_none());
            assert!(!crate::accessibility::has_picker_selection(&query));
            let empty = find(help.upcast_ref(), &|l: &gtk::Label| {
                l.text() == "No matching shortcuts"
            })
            .unwrap();
            assert_eq!(
                empty.property::<gtk::AccessibleRole>("accessible-role"),
                gtk::AccessibleRole::Status
            );
            let result = |text: &str| {
                find(help.upcast_ref(), &|l: &gtk::Label| l.text() == text)
                    .unwrap()
                    .ancestor(gtk::ListBoxRow::static_type())
                    .unwrap()
            };
            query.set_text("F5 refresh");
            assert!(crate::accessibility::has_picker_selection(&query));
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

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn commands_filter_and_activate_enabled_actions_and_appearance_persists() {
    in_private_trash_session(
        "shortcuts::tests::commands_filter_and_activate_enabled_actions_and_appearance_persists",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.CommandsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("Folder");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("a.txt"), "demo").unwrap();
            let open = || {
                let dir = crate::Directory::for_folder(&gio::File::for_path(&folder));
                crate::show_browser(&app, dir.clone(), &Default::default());
                let win = app
                    .active_window()
                    .and_downcast::<gtk::ApplicationWindow>()
                    .unwrap();
                wait_for(|| dir.is_ready() && win.is_mapped() && win.has_css_class("od-loaded"));
                win
            };
            let window = open();
            let root = window.upcast_ref::<gtk::Widget>();
            let dialog = |title: &str| {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.title().as_deref() == Some(title) && d.is_visible())
                    .unwrap()
            };
            assert_eq!(
                app.actions_for_accel("<Control><Shift>p")[0],
                "win.commands"
            );
            root.activate_action("win.commands", None).unwrap();
            let picker = dialog("Find a Command");
            let input = find(picker.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
            let list = find(picker.upcast_ref(), &|_: &gtk::ListBox| true).unwrap();
            wait_for(|| list.row_at_index(1).is_some_and(|row| row.height() > 0));
            assert!(crate::accessibility::has_direct_label(input.upcast_ref()));
            assert!(crate::accessibility::has_picker_selection(&input));
            let selected = || list.selected_row().unwrap().index();
            let keys = input
                .observe_controllers()
                .iter::<gtk::glib::Object>()
                .flatten()
                .filter_map(|obj| obj.downcast::<gtk::EventControllerKey>().ok())
                .find(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
                .unwrap();
            let key = |key: gtk::gdk::Key, mods: gtk::gdk::ModifierType| {
                keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &mods])
            };
            use gtk::gdk::{Key, ModifierType};
            assert!(!key(Key::Page_Down, ModifierType::CONTROL_MASK));
            assert_eq!(selected(), 0);
            assert!(key(Key::Page_Down, ModifierType::empty()));
            let page = selected();
            assert!(page > 1);
            assert!(key(Key::Page_Up, ModifierType::empty()));
            assert!(selected() < page);
            input.set_text("delete permanently");
            assert!(list.selected_row().is_none());
            assert!(!crate::accessibility::has_picker_selection(&input));
            input.emit_activate();
            assert!(picker.is_visible());
            for key in ["Ctrl+R", "F5", "Ctrl+Tab", "Folder Tree", "Plugins"] {
                input.set_text(key);
                assert!(list.selected_row().is_some(), "No command found for {key}");
                assert!(crate::accessibility::has_picker_selection(&input));
            }
            input.set_text("compact VIEW");
            assert!(list.selected_row().is_some());
            input.emit_activate();
            wait_for(|| window.action_state("view") == Some("compact".to_variant()));
            assert!(gtk::prelude::RootExt::focus(&picker).is_none());
            root.activate_action("win.commands", None).unwrap();
            let picker = dialog("Find a Command");
            let input = find(picker.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
            input.set_text("appearance");
            input.emit_activate();
            assert!(gtk::prelude::RootExt::focus(&picker).is_none());
            let settings = dialog("Appearance");
            wait_for(|| settings.is_sensitive());
            let check = find(settings.upcast_ref(), &|b: &gtk::CheckButton| {
                b.label().is_some_and(|s| s.contains("contrast"))
            })
            .unwrap();
            check.set_active(true);
            settings.response(gtk::ResponseType::Accept);
            wait_for(|| window.has_css_class("od-contrast"));
            assert_eq!(
                fs::read_to_string(gtk::glib::user_config_dir().join("odyssey/views/appearance"))
                    .unwrap(),
                "v1 8\n"
            );
            let second = open();
            assert!(second.has_css_class("od-contrast"));
            root.activate_action("win.appearance", None).unwrap();
            let reset = dialog("Appearance");
            wait_for(|| reset.is_sensitive());
            reset.response(gtk::ResponseType::Other(1));
            reset.response(gtk::ResponseType::Accept);
            wait_for(|| {
                !window.has_css_class("od-contrast") && !second.has_css_class("od-contrast")
            });
            second.close();
            window.close();
        },
    );
}
