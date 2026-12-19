use super::*;
use crate::tests::{find, in_private_trash_session, wait_for};
use std::path::Path;
use std::{cell::Cell, fs};

#[test]
fn concurrent_stars_preserve_exact_uris_without_touching_targets() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("starred");
    let target = root.path().join("keep this");
    fs::write(&target, b"document").unwrap();
    let local = gio::File::for_path(&target).uri().to_string();
    let offline = "sftp://offline.invalid/doc%20one";
    assert!(stars::list(&store).unwrap().is_empty());
    assert!(!store.exists());
    std::thread::scope(|scope| {
        for uri in [local.as_str(), offline, local.as_str()] {
            let store = &store;
            scope.spawn(move || stars::add(store, uri).unwrap());
        }
    });
    assert_eq!(stars::list(&store).unwrap(), [local.as_str(), offline]);
    stars::remove(&store, &local).unwrap();
    stars::remove(&store, &local).unwrap();
    assert_eq!(stars::list(&store).unwrap(), [offline]);
    assert_eq!(fs::read(target).unwrap(), b"document");
}

fn library(main: &gtk::Window, title: &str) -> gtk::Box {
    let panel = || {
        find(main.upcast_ref(), &|panel: &gtk::Box| {
            panel.is_mapped() && panel.widget_name() == "odyssey-library"
        })
    };
    wait_for(|| {
        panel().is_some()
            && find(main.upcast_ref(), &|label: &gtk::Label| {
                label.is_mapped()
                    && label.has_css_class("odyssey-folder-title")
                    && label.text() == title
            })
            .is_some()
    });
    assert!(
        gtk::Window::list_toplevels()
            .iter()
            .all(|window| !window.is_visible() || window == main.upcast_ref::<gtk::Widget>())
    );
    panel().unwrap()
}

fn button(panel: &gtk::Box, label: &str) -> gtk::Button {
    find(panel.upcast_ref(), &|b: &gtk::Button| {
        b.label().as_deref() == Some(label)
    })
    .unwrap()
}

fn list(panel: &gtk::Box) -> gtk::ListView {
    find(panel.upcast_ref(), &|_: &gtk::ListView| true).unwrap()
}

fn test_app() -> gtk::Application {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.PlacesLibraryTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    app
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn sidebar_collections_share_the_folder_pane_and_navigation_history() {
    in_private_trash_session(
        "places::library::tests::sidebar_collections_share_the_folder_pane_and_navigation_history",
        |home| {
            let app = test_app();
            let home_folder = gio::File::for_path(home);
            let dir = crate::Directory::for_folder(&home_folder);
            let _tabs = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped() && dir.is_ready());
            let sidebar = |name: &str| {
                find(main.upcast_ref(), &|place: &gtk::Button| {
                    place.is_mapped()
                        && place.has_css_class("odyssey-place")
                        && find(place.upcast_ref(), &|label: &gtk::Label| {
                            label.text() == name
                        })
                        .is_some()
                })
                .unwrap()
                .emit_clicked();
            };
            let navigate =
                |action| gtk::prelude::WidgetExt::activate_action(&main, action, None).unwrap();

            sidebar("Starred");
            library(&main, "Starred");
            sidebar("Starred");
            let stars = library(&main, "Starred");
            sidebar("Recent");
            let recents = library(&main, "Recent");
            assert!(!stars.is_mapped());
            navigate("win.back");
            library(&main, "Starred");
            assert!(!recents.is_mapped());
            navigate("win.back");
            wait_for(|| dir.file().is_some_and(|f| f.equal(&home_folder)) && dir.is_ready());
            navigate("win.forward");
            library(&main, "Starred");
            navigate("win.forward");
            let recents = library(&main, "Recent");
            sidebar("Home");
            wait_for(|| !recents.is_mapped());
            wait_for(|| dir.file().is_some_and(|f| f.equal(&home_folder)));
            wait_for(|| dir.is_ready());
            navigate("win.back");
            library(&main, "Recent");
        },
    );
}

#[test]
#[ignore = "uses private GTK, D-Bus and shared desktop history"]
fn disabled_history_is_neither_read_nor_recorded_and_clearing_needs_confirmation() {
    in_private_trash_session(
        "places::library::tests::disabled_history_is_neither_read_nor_recorded_and_clearing_needs_confirmation",
        |home| {
            let app = test_app();
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_recent_files_enabled(true);
            let manager = gtk::RecentManager::default();
            let path = home.join("document.txt");
            fs::write(&path, b"recent").unwrap();
            let file = gio::File::for_path(&path);
            remember(&file);
            wait_for(|| manager.has_item(&file.uri()));
            let private =
                gtk::RecentData::new(None, None, "text/plain", "another", "true %u", &[], true);
            let private_uri = "file:///private-test-document";
            assert!(manager.add_full(private_uri, &private));
            remember(&gio::File::for_uri(private_uri));
            assert!(
                manager
                    .lookup_item(private_uri)
                    .unwrap()
                    .unwrap()
                    .is_private_hint()
            );
            assert!(recent().contains(&file.uri().to_string()));
            assert!(
                !recent()
                    .iter()
                    .any(|s| s == "file:///private-test-document")
            );
            let directory = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, directory, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.recent-files", None).unwrap();
            let recent_panel = library(&main, "Recent");
            let model = list(&recent_panel).model().unwrap();
            assert_eq!(model.n_items(), 1);
            manager.remove_item(&file.uri()).unwrap();
            wait_for(|| model.n_items() == 0);
            remember(&file);
            wait_for(|| model.n_items() == 1);
            settings.set_gtk_recent_files_enabled(false);
            wait_for(|| model.n_items() == 0);
            let ignored = gio::File::for_path(home.join("new.txt"));
            remember(&ignored);
            assert!(!manager.has_item(&ignored.uri()));
            settings.set_gtk_recent_files_enabled(true);
            remember(&file);
            wait_for(|| manager.has_item(&file.uri()));
            let ask = |response| {
                button(&recent_panel, "Clear Recent History…").emit_clicked();
                let get = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                        .find(|w| w.is_visible())
                };
                wait_for(|| get().is_some());
                get().unwrap().response(response);
                wait_for(|| get().is_none());
            };
            ask(gtk::ResponseType::Cancel);
            assert!(manager.has_item(&file.uri()));
            ask(gtk::ResponseType::Accept);
            wait_for(|| recent().is_empty());
            assert_eq!(fs::read(path).unwrap(), b"recent");
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn starred_places_are_lazy_and_reveal_or_remove_stale_references() {
    in_private_trash_session(
        "places::library::tests::starred_places_are_lazy_and_reveal_or_remove_stale_references",
        |home| {
            use rustix::fs::inotify;
            let app = test_app();
            let folder = home.join("folder");
            fs::create_dir(&folder).unwrap();
            let target = folder.join("one.txt");
            fs::write(&target, b"test").unwrap();
            let file = gio::File::for_path(&target);
            let offline = "odyssey-fixture://offline/sample";
            stars::add(&stars_dir(), offline).unwrap();
            let remote = Rc::new(Cell::new(0));
            assert!(gio::Vfs::default().register_uri_scheme(
                "odyssey-fixture",
                Some(Box::new(glib::clone!(
                    #[strong]
                    remote,
                    move |_, _| {
                        remote.set(remote.get() + 1);
                        None
                    }
                ))),
                None
            ));
            let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&watch, stars_dir(), inotify::WatchFlags::ACCESS).unwrap();
            // A second watch detects an unexpected recursive scan of home.
            let untouched = home.join("untouched");
            fs::create_dir(&untouched).unwrap();
            inotify::add_watch(&watch, &untouched, inotify::WatchFlags::ACCESS).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(&folder));
            let _tabs = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped() && dir.is_ready());
            let mut buf = [std::mem::MaybeUninit::uninit(); 256];
            assert_eq!(
                inotify::Reader::new(&watch, &mut buf).next().unwrap_err(),
                rustix::io::Errno::AGAIN
            );
            star(&dir, &file);
            wait_for(|| stars::list(&stars_dir()).unwrap().len() == 2);
            let open = || {
                gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
                let view = library(&main, "Starred");
                let model = list(&view).model().unwrap();
                wait_for(|| model.n_items() == 2);
                (view, model)
            };
            let (view, model) = open();
            let other = "odyssey-fixture://offline/other";
            stars::add(&stars_dir(), other).unwrap();
            wait_for(|| model.n_items() == 3);
            stars::remove(&stars_dir(), other).unwrap();
            wait_for(|| model.n_items() == 2);
            assert_eq!(remote.get(), 0);
            model.select_item(0, true);
            let copy = button(&view, "Copy Location (URI)");
            assert!(copy.is_sensitive());
            copy.emit_clicked();
            assert_eq!(
                glib::MainContext::default()
                    .block_on(copy.clipboard().read_text_future())
                    .unwrap()
                    .as_deref(),
                Some(file.uri().as_str())
            );
            button(&view, "Show in Folder").emit_clicked();
            wait_for(|| !view.is_mapped());
            wait_for(|| dir.file().and_then(|f| f.path()).as_ref() == Some(&folder));
            wait_for(|| dir.selection_model().is_selected(0));
            let (view, model) = open();
            fs::rename(&target, folder.join("renamed")).unwrap();
            model.select_item(0, true);
            button(&view, "Open").emit_clicked();
            wait_for(|| {
                find(view.upcast_ref(), &|l: &gtk::Label| {
                    l.text().starts_with("File unavailable")
                })
                .is_some()
            });
            button(&view, "Unstar").emit_clicked();
            wait_for(|| model.n_items() == 1);
            assert_eq!(fs::read(folder.join("renamed")).unwrap(), b"test");
            assert_eq!(stars::list(&stars_dir()).unwrap(), [offline]);
            assert_eq!(remote.get(), 0);
            main.close();
        },
    );
}

#[test]
#[ignore = "uses a private desktop application registry and GTK history"]
fn default_open_records_success_and_recent_can_reopen_it() {
    in_private_trash_session(
        "places::library::tests::default_open_records_success_and_recent_can_reopen_it",
        |home| {
            let apps =
                PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
            fs::create_dir_all(&apps).unwrap();
            let script = home.join("record-open");
            fs::write(&script, r#"printf '%s\n' "$1" >> "$HOME/opened""#).unwrap();
            fs::write(apps.join("test-reader.desktop"),format!(
                "[Desktop Entry]\nType=Application\nName=Reader\nExec=/bin/sh \"{}\" %f\nMimeType=text/plain;\n",
                script.display())).unwrap();
            fs::write(
                apps.join("mimeinfo.cache"),
                "[MIME Cache]\ntext/plain=test-reader.desktop;\n",
            )
            .unwrap();
            fs::write(
                glib::user_config_dir().join("mimeapps.list"),
                "[Default Applications]\ntext/plain=test-reader.desktop;\n",
            )
            .unwrap();

            let app = test_app();
            gtk::Settings::default()
                .unwrap()
                .set_gtk_recent_files_enabled(true);
            let folder = home.join("Documents");
            fs::create_dir(&folder).unwrap();
            let path = folder.join("a ?query#fragment document.txt");
            fs::write(&path, b"hello").unwrap();
            let file = gio::File::for_path(&path);
            let directory = crate::Directory::for_folder(&gio::File::for_path(&folder));
            let _tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped() && directory.is_ready());
            let model = directory.selection_model();
            let files = find(main.upcast_ref(), &|list: &gtk::ListView| {
                list.model().is_some_and(|m| m == model)
            })
            .unwrap();
            assert!(!recent().contains(&file.uri().to_string()));
            files.emit_by_name::<()>("activate", &[&0u32]);
            let received = || fs::read_to_string(home.join("opened")).unwrap_or_default();
            wait_for(|| {
                received().lines().count() == 1 && recent().contains(&file.uri().to_string())
            });
            gtk::prelude::WidgetExt::activate_action(&main, "win.recent-files", None).unwrap();
            let view = library(&main, "Recent");
            list(&view).emit_by_name::<()>("activate", &[&0u32]);
            wait_for(|| received().lines().count() == 2);
            assert!(view.is_mapped());
            assert!(received().lines().all(|p| Path::new(p) == path));
        },
    );
}

#[test]
fn copy_location_preserves_escaped_remote_names_and_excludes_private_entries() {
    for host in ["one.invalid", "two.invalid"] {
        let uri = format!("sftp://{host}/team/%E6%97%A5%20%23%25%3F");
        assert_eq!(copyable_location(&uri).as_deref(), Some(uri.as_str()));
    }
    for uri in [
        "sftp://user@one.invalid/report",
        "sftp://user:password@one.invalid/report",
        "davs://one.invalid/report?token=value",
        "smb://one.invalid/share/report#secret",
        "file://one.invalid/other",
        "custom://one.invalid/other",
    ] {
        assert!(copyable_location(uri).is_none());
    }
}

#[test]
fn remote_display_and_star_records_exclude_sensitive_uri_components() {
    let root = tempfile::tempdir().unwrap();
    let uri = "sftp://fixture-user:fixture-password@host.invalid/report?key=fixture-query#fixture-fragment";
    assert_eq!(label_for_uri(uri), "sftp://host.invalid/report");
    assert!(stars::add(root.path(), uri).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let local = gio::File::for_path(root.path().join("x?login#hash"));
    assert_eq!(
        label_for_uri(&local.uri()),
        local.path().unwrap().display().to_string()
    );
    stars::add(root.path(), &local.uri()).unwrap();
    assert_eq!(stars::list(root.path()).unwrap(), [local.uri().as_str()]);
}

#[test]
fn starred_change_bursts_schedule_at_most_one_follow_up() {
    let state = Cell::new(StarRead::Idle);
    assert!(StarRead::request(&state));
    for _ in 0..1000 {
        assert!(!StarRead::request(&state));
    }
    assert!(StarRead::next(&state));
    assert!(!StarRead::next(&state));
    assert!(StarRead::request(&state));
    assert!(!StarRead::request(&state));
    state.set(StarRead::Closed);
    assert!(!StarRead::next(&state));
    assert!(!StarRead::request(&state));
}

#[test]
#[ignore = "requires private GTK history and D-Bus"]
fn sensitive_external_recent_is_displayed_safely_and_only_used_on_open() {
    in_private_trash_session(
        "places::library::tests::sensitive_external_recent_is_displayed_safely_and_only_used_on_open",
        |home| {
            let app = test_app();
            gtk::Settings::default()
                .unwrap()
                .set_gtk_recent_files_enabled(true);
            let manager = gtk::RecentManager::default();
            let uri = "odyssey-private://fake-user:fake-credential@offline.invalid/report?key=fake-key#fake-fragment";
            let file = gio::File::for_uri(uri);
            // GIO can strip a password when canonicalizing an unknown scheme.
            assert!(file.uri().contains("fake-key"));
            remember(&file);
            assert!(manager.items().is_empty());
            let public = "odyssey-private://offline.invalid/report";
            let external = gtk::RecentData::new(
                None,
                None,
                "text/plain",
                "Fixture Reader",
                "true %u",
                &[],
                false,
            );
            manager.add_full(uri, &external);
            let requests = Rc::new(RefCell::new(Vec::new()));
            let missing = home.join("fake-credential in backend error");
            assert!(gio::Vfs::default().register_uri_scheme(
                "odyssey-private",
                Some(Box::new(glib::clone!(
                    #[strong]
                    requests,
                    move |_, requested| {
                        requests.borrow_mut().push(requested.to_string());
                        Some(gio::File::for_path(&missing))
                    }
                ))),
                None
            ));
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.recent-files", None).unwrap();
            let panel = library(&main, "Recent");
            let row_label = || {
                find(panel.upcast_ref(), &|label: &gtk::Label| {
                    label.text() == public
                })
            };
            wait_for(|| row_label().is_some());
            assert_eq!(row_label().unwrap().tooltip_text().as_deref(), Some(public));
            assert!(requests.borrow().is_empty());
            let copy = button(&panel, "Copy Location (URI)");
            assert!(!copy.is_sensitive());
            copy.clipboard().set_text("unchanged");
            copy.emit_clicked();
            assert_eq!(
                glib::MainContext::default()
                    .block_on(copy.clipboard().read_text_future())
                    .unwrap()
                    .as_deref(),
                Some("unchanged")
            );
            assert!(requests.borrow().is_empty());
            button(&panel, "Open").emit_clicked();
            wait_for(|| {
                find(panel.upcast_ref(), &|label: &gtk::Label| {
                    label.text().starts_with("File unavailable")
                })
                .is_some()
            });
            assert_eq!(&*requests.borrow(), &[uri]);
            for secret in ["fake-user", "fake-credential", "fake-key", "fake-fragment"] {
                assert!(
                    find(panel.upcast_ref(), &|l: &gtk::Label| l
                        .text()
                        .contains(secret)
                        || l.tooltip_text().is_some_and(|t| t.contains(secret)))
                    .is_none()
                );
            }
        },
    );
}
