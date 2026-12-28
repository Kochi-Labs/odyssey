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
pub(super) fn wait_for(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for Places");
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn special_places_only_build_buttons_for_directories_in_sidebar_order() {
    crate::tests::in_private_trash_session(
        "places::tests::special_places_only_build_buttons_for_directories_in_sidebar_order",
        |home| {
            gtk::init().unwrap();

            // Complete pending directory checks in reverse order, leaving a
            // missing folder between them. Reservations must not create widgets.
            let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let section = Section::new(&host, "Favorites");
            let first = section.reserve();
            let _missing = section.reserve();
            let last = section.reserve();
            assert_eq!(host.first_child(), host.last_child());
            let documents = gtk::Button::new();
            let desktop = gtk::Button::new();
            section.insert(&host, last, "documents", documents.clone());
            section.insert(&host, first, "desktop", desktop.clone());
            assert_eq!(
                desktop.next_sibling().as_ref(),
                Some(documents.upcast_ref())
            );
            assert_eq!(host.last_child().as_ref(), Some(documents.upcast_ref()));

            fs::create_dir(home.join("Public")).unwrap();
            fs::create_dir(home.join("Desktop")).unwrap();
            fs::create_dir(home.join("Documents")).unwrap();
            fs::write(home.join("Downloads"), b"regular file").unwrap();
            fs::create_dir(home.join("Videos")).unwrap();
            let directory = crate::Directory::for_folder(&gio::File::for_path(home.join("Videos")));
            let location = Location::new(&directory, || {});
            let Sidebar {
                widget: places,
                mounts: _watch,
                ..
            } = sidebar(
                &location,
                &crate::jobs::Jobs::default(),
                &gio::SimpleActionGroup::new(),
            );
            let button = |name: &str| {
                find(places.upcast_ref(), &|button: &gtk::Button| {
                    button.has_css_class("odyssey-place")
                        && find(button.upcast_ref(), &|l: &gtk::Label| l.text() == name).is_some()
                })
            };
            wait_for(|| {
                ["Shared", "Applications", "Desktop", "Documents", "Movies"]
                    .iter()
                    .all(|name| button(name).is_some())
            });
            assert!(button("Downloads").is_none());
            assert!(button("Music").is_none());
            let menu = button("Home").unwrap().parent().unwrap();
            let rows = std::iter::successors(menu.first_child(), |w| w.next_sibling())
                .filter(|w| {
                    w.has_css_class("odyssey-place") || w.has_css_class("odyssey-section-label")
                })
                .map(|w| find(&w, &|_: &gtk::Label| true).unwrap().text().to_string())
                .collect::<Vec<_>>();
            assert_eq!(
                rows,
                [
                    "Recents",
                    "Shared",
                    "Favorites",
                    "Applications",
                    "Desktop",
                    "Documents",
                    "Movies",
                    "Starred",
                    "Locations",
                    "Home",
                    "File System",
                    "Trash",
                    "Connect to Server",
                    "Pin Folder",
                    "Tags",
                    "Red",
                    "Orange",
                    "Yellow",
                    "Green",
                    "Blue",
                    "Purple",
                    "Gray",
                    "All Tags…",
                ]
            );
            let videos = button("Movies").unwrap();
            assert!(videos.has_css_class("current"));
            let documents = button("Documents").unwrap();
            documents.emit_clicked();
            wait_for(|| documents.has_css_class("current"));
            assert!(!videos.has_css_class("current"));
            let shared = button("Shared").unwrap();
            assert!(shared.is_sensitive());
            shared.emit_clicked();
            wait_for(|| shared.has_css_class("current"));
            assert_eq!(directory.file().unwrap().path(), Some(home.join("Public")));
            // Absent XDG folders must not keep a heading alive when the user
            // hides every remaining shortcut, including async folder buttons.
            for (title, names) in [
                (
                    "Favorites",
                    &["Applications", "Desktop", "Documents", "Movies", "Starred"][..],
                ),
                (
                    "Locations",
                    &["Home", "File System", "Trash", "Connect to Server"][..],
                ),
            ] {
                let heading = find(&menu, &|label: &gtk::Label| label.text() == title).unwrap();
                assert!(heading.get_visible());
                for name in names {
                    button(name).unwrap().set_visible(false);
                }
                assert!(!heading.get_visible());
                button(names[0]).unwrap().set_visible(true);
                assert!(heading.get_visible());
            }
        },
    );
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
            let address = || {
                find(root, &|e: &gtk::Entry| {
                    e.tooltip_text().as_deref() == Some("Folder location (Ctrl+L)")
                })
            };
            assert!(address().is_none());
            assert!(
                app.actions_for_accel("<Control>l")
                    .iter()
                    .any(|s| s == "win.location")
            );
            navigate("win.location");
            let entry = address().unwrap();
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

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn folder_tree_expands_one_level_and_discards_collapsed_requests() {
    crate::tests::in_private_trash_session(
        "places::tests::folder_tree_expands_one_level_and_discards_collapsed_requests",
        |home| {
            gtk::init().unwrap();
            let start = home.join("root");
            let branch = start.join("branch");
            let leaf = branch.join("leaf");
            fs::create_dir_all(&leaf).unwrap();
            fs::create_dir(start.join(".private")).unwrap();
            fs::write(start.join("regular"), b"").unwrap();
            std::os::unix::fs::symlink(&start, branch.join("loop")).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.FolderTreeTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = crate::Directory::for_folder(&gio::File::for_path(&start));
            crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let root = window.upcast_ref::<gtk::Widget>();
            let sidebar = find(root, &|b: &gtk::Box| b.has_css_class("odyssey-sidebar")).unwrap();
            assert!(
                find(root, &|button: &gtk::ToggleButton| button
                    .label()
                    .as_deref()
                    == Some("Folder Tree"))
                .is_none()
            );
            let toggle = || root.activate_action("win.folder-tree", None).unwrap();
            let view = || {
                find(root, &|list: &gtk::ListView| {
                    list.has_css_class("odyssey-tree")
                })
            };
            let previous = find(sidebar.upcast_ref(), &|_: &gtk::ScrolledWindow| true).unwrap();
            assert!(previous.get_visible());
            assert!(view().is_none());
            toggle();
            let list = view().unwrap();
            let selection = list.model().and_downcast::<gtk::SingleSelection>().unwrap();
            let tree = selection
                .model()
                .and_downcast::<gtk::TreeListModel>()
                .unwrap();
            let row = tree.row(0).unwrap();
            assert!(row.children().is_none());
            let keys = list
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
                .find(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
                .unwrap();
            let press = |key: gtk::gdk::Key| {
                assert!(keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&key, &0u32, &gtk::gdk::ModifierType::empty()]
                ));
            };
            press(gtk::gdk::Key::Right);
            assert!(row.is_expanded());
            let placeholder = tree
                .row(1)
                .unwrap()
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .unwrap();
            let tree::Node::Loading(cancel) = &*placeholder.borrow::<tree::Node>() else {
                panic!()
            };
            press(gtk::gdk::Key::Left);
            assert!(cancel.is_cancelled());
            assert!(row.children().is_none());
            press(gtk::gdk::Key::Right);
            let child = |row: &gtk::TreeListRow, expected: &std::path::Path| {
                row.child_row(0).and_then(|r| r.item()).and_downcast::<glib::BoxedAnyObject>()
                    .is_some_and(|item| matches!(&*item.borrow::<tree::Node>(), tree::Node::Folder(p) if p == expected))
            };
            wait_for(|| child(&row, &branch));
            assert_eq!(row.children().unwrap().n_items(), 1);
            let sub = row.child_row(0).unwrap();
            assert!(sub.children().is_none());
            sub.set_expanded(true);
            wait_for(|| child(&sub, &leaf));
            assert_eq!(sub.children().unwrap().n_items(), 1);
            assert_eq!(directory.file().unwrap().path().unwrap(), start);
            list.emit_by_name::<()>("activate", &[&sub.position()]);
            wait_for(|| directory.file().unwrap().path().unwrap() == branch);
            root.activate_action("win.back", None).unwrap();
            wait_for(|| directory.file().unwrap().path().unwrap() == start);
            fs::remove_dir(&leaf).unwrap();
            list.emit_by_name::<()>("activate", &[&sub.child_row(0).unwrap().position()]);
            wait_for(|| {
                find(root, &|l: &gtk::Label| {
                    l.text().starts_with("Could not open ")
                })
                .is_some()
            });
            assert_eq!(directory.file().unwrap().path().unwrap(), start);
            sub.set_expanded(false);
            sub.set_expanded(true);
            wait_for(|| {
                find(list.upcast_ref(), &|l: &gtk::Label| {
                    l.text() == "No subfolders"
                })
                .is_some()
            });
            toggle();
            assert!(view().is_none());
            assert!(previous.get_visible());
            let storage = sidebar.last_child().unwrap();
            assert!(
                storage
                    .first_child()
                    .unwrap()
                    .has_css_class("odyssey-storage")
            );
            let scroll = storage.prev_sibling().unwrap();
            assert!(!scroll.is_visible());
            toggle();
            assert_eq!(storage.prev_sibling().unwrap(), scroll);
            assert_ne!(view().unwrap(), list);
            assert!(!previous.get_visible());
            root.activate_action("win.toggle-places", None).unwrap();
            assert!(!sidebar.get_visible());
            assert!(view().is_none());
            assert!(previous.get_visible());
            toggle();
            assert!(sidebar.get_visible());
            assert!(view().is_some());
            window.close();
        },
    );
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn breadcrumbs_jump_to_raw_ancestors_and_go_back_once() {
    crate::tests::in_private_trash_session(
        "places::tests::breadcrumbs_jump_to_raw_ancestors_and_go_back_once",
        |home| {
            gtk::init().unwrap();
            let raw = home.join(OsStr::from_bytes(b"raw & <tag>_\xff"));
            let deep = raw.join("middle").join("wide".repeat(50));
            fs::create_dir_all(&deep).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.BreadcrumbTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = crate::Directory::for_folder(&gio::File::for_path(&deep));
            crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            window.set_default_size(640, 420);
            let root = window.upcast_ref::<gtk::Widget>();
            let current = || directory.file().unwrap().path().unwrap();
            let path = find(root, &|label: &gtk::Label| {
                label.has_css_class("odyssey-path")
            })
            .unwrap();
            wait_for(|| path.is_mapped() && path.layout().is_ellipsized());

            // A clipped component must remain reachable by keyboard.
            let parents = find(root, &|menu: &gtk::MenuButton| {
                menu.tooltip_text().as_deref() == Some("Parent Folders")
            })
            .expect("a keyboard route to clipped ancestors");
            assert!(parents.grab_focus());
            window.emit_by_name::<()>("activate-focus", &[]);
            wait_for(|| parents.popover().is_some_and(|p| p.is_mapped()));
            let menu = parents.popover().unwrap();
            let target = || {
                gtk::prelude::RootExt::focus(&window).is_some_and(|item| {
                    item.is_ancestor(&menu)
                        && find(&item, &|label: &gtk::Label| {
                            label.text() == glib::filename_display_basename(&raw)
                        })
                        .is_some()
                })
            };
            for _ in 0..4 {
                if target() {
                    break;
                }
                menu.child_focus(gtk::DirectionType::Down);
            }
            assert!(target(), "focus reached the ancestor despite path clipping");
            window.emit_by_name::<()>("activate-focus", &[]);
            wait_for(|| current() == raw);
            root.activate_action("win.back", None).unwrap();
            wait_for(|| current() == deep);
            let window = window.downcast::<gtk::ApplicationWindow>().unwrap();
            assert!(!window.is_action_enabled("back"));
            assert!(window.is_action_enabled("forward"));

            gtk::prelude::WidgetExt::activate_action(
                &window,
                "win.view",
                Some(&"icons".to_variant()),
            )
            .unwrap();
            let grid = find(window.upcast_ref(), &|grid: &gtk::GridView| {
                grid.is_visible()
            })
            .unwrap();
            // Tab from Home to the raw ancestor and activate the actual link.
            directory.open(&gio::File::for_path(deep.parent().unwrap()));
            wait_for(|| !path.layout().is_ellipsized());
            assert!(path.text().contains("raw & <tag>_"));
            assert!(path.grab_focus());
            assert!(path.child_focus(gtk::DirectionType::TabForward));
            path.emit_activate_current_link();
            wait_for(|| current() == raw);
            wait_for(|| {
                gtk::prelude::RootExt::focus(&window)
                    .is_some_and(|w| w == grid || w.is_ancestor(&grid))
            });
            assert!(path.grab_focus());
            path.emit_activate_current_link();
            wait_for(|| current() == home);
            gtk::prelude::WidgetExt::activate_action(&window, "win.location", None).unwrap();
            assert!(!path.is_visible() && !parents.is_visible());
            let entry = find(window.upcast_ref(), &|e: &gtk::Entry| {
                e.tooltip_text().as_deref() == Some("Folder location (Ctrl+L)")
            })
            .unwrap();
            assert_eq!(entry.text(), home.to_str().unwrap());
            entry.set_text("/");
            entry.emit_activate();
            wait_for(|| current() == std::path::Path::new("/"));
            assert!(path.is_visible() && !parents.is_visible());
            assert_eq!(path.text(), "/");
            directory.open(&gio::File::for_uri("trash:///"));
            assert!(!parents.is_visible());
            assert_eq!(path.text(), "Trash");

            // A dummy GFile lets us inspect remote paths without a network.
            let remote = gio::Vfs::local()
                .file_for_uri("dav://sam@example.invalid:8080/April%20notes/Part%201");
            directory.open_with_listing(&remote, None);
            assert_eq!(
                path.text(),
                "dav://sam@example.invalid:8080/April notes/Part 1"
            );
            assert!(parents.is_visible());
            assert_eq!(path.tooltip_text(), Some(remote.uri()));
            window.close();
        },
    );
}
