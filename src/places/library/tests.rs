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
    find(panel.upcast_ref(), &|list: &gtk::ListView| {
        list.widget_name() == "odyssey-library-list"
    })
    .unwrap()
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
            assert_eq!(crate::tests::summary(main.upcast_ref()), "0 items");
            let view = find(main.upcast_ref(), &|button: &gtk::MenuButton| {
                button.is_mapped() && button.tooltip_text().as_deref() == Some("View")
            })
            .unwrap();
            view.popup();
            let menu = view.popover().unwrap();
            wait_for(|| menu.is_mapped());
            assert!(
                find(menu.upcast_ref(), &|label: &gtk::Label| {
                    label.text() == "Show Status Bar" && label.is_sensitive()
                })
                .is_some()
            );
            view.popdown();
            navigate("app.show-status-bar");
            assert!(crate::tests::summary(main.upcast_ref()).is_empty());
            navigate("app.show-status-bar");
            sidebar("Recents");
            let recents = library(&main, "Recents");
            assert!(!stars.is_mapped());
            assert_eq!(crate::tests::summary(main.upcast_ref()), "0 items");
            navigate("win.back");
            library(&main, "Starred");
            assert!(!recents.is_mapped());
            navigate("win.back");
            wait_for(|| dir.file().is_some_and(|f| f.equal(&home_folder)) && dir.is_ready());
            navigate("win.forward");
            library(&main, "Starred");
            navigate("win.forward");
            let recents = library(&main, "Recents");
            sidebar("Home");
            wait_for(|| !recents.is_mapped());
            wait_for(|| dir.file().is_some_and(|f| f.equal(&home_folder)));
            wait_for(|| dir.is_ready());
            navigate("win.back");
            library(&main, "Recents");

            sidebar("Red");
            let stars = library(&main, "Starred");
            let query = find(stars.upcast_ref(), &|entry: &gtk::SearchEntry| {
                entry.widget_name() == "odyssey-star-search"
            })
            .unwrap();
            assert_eq!(query.text(), "#Red");
            sidebar("Blue");
            assert_eq!(query.text(), "#Blue");
            sidebar("All Tags…");
            assert_eq!(query.text(), "#");
            sidebar("Starred");
            assert!(query.text().is_empty());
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
            let recent_panel = library(&main, "Recents");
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
            let view = library(&main, "Recents");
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
            let panel = library(&main, "Recents");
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

#[test]
fn star_edits_preserve_uri_records_and_reject_stale_writes_and_unstars() {
    use stars::Annotation;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("stars");
    let target = dir.path().join("example ?#.txt");
    fs::write(&target, "untouched").unwrap();
    let uri = gio::File::for_path(&target).uri();
    stars::add(&store, &uri).unwrap();
    let record = fs::read_dir(&store)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read_to_string(&record).unwrap(), uri.as_str());
    let old = stars::load(&store).unwrap().pop().unwrap();
    assert_eq!(old.annotation, Annotation::default());
    let edit = Annotation::parse(4, "  Straße, Music ,strasse, ,MUSIC  ").unwrap();
    assert_eq!(edit.tags, "Straße, Music");
    stars::update(&store, &old, Some(edit.clone())).unwrap();
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o077,
        0
    );
    stars::add(&store, &uri).unwrap();
    assert!(stars::update(&store, &old, None).is_err());
    assert!(stars::update(&store, &old, Some(Annotation::default())).is_err());
    let current = stars::load(&store).unwrap().pop().unwrap();
    assert_eq!(current.annotation, edit);
    assert_eq!(current.uri, uri.as_str());
    stars::update(&store, &current, None).unwrap();
    assert!(fs::read_dir(&store).unwrap().next().is_none());
    stars::add(&store, &uri).unwrap();
    assert!(stars::update(&store, &current, Some(edit)).is_err());
    assert_eq!(
        stars::load(&store).unwrap()[0].annotation,
        Annotation::default()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
    assert!(Annotation::parse(6, "").is_err());
    assert!(Annotation::parse(0, "oops\ninjection").is_err());
    assert!(Annotation::parse(1, &"a".repeat(65)).is_err());
    assert!(
        Annotation::parse(
            1,
            &(0..17).map(|n| n.to_string()).collect::<Vec<_>>().join(",")
        )
        .is_err()
    );
}

#[test]
fn concurrent_tag_edits_preserve_the_winning_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path();
    stars::add(store, "sftp://offline.invalid/media").unwrap();
    let item = stars::load(store).unwrap().pop().unwrap();
    let results = std::thread::scope(|scope| {
        let item = &item;
        let handles = ["one", "two"].map(|tag| {
            scope.spawn(move || {
                stars::update(store, item, Some(stars::Annotation::parse(2, tag).unwrap()))
            })
        });
        handles.map(|h| h.join().unwrap().is_ok())
    });
    assert_ne!(results[0], results[1]);
    let winner = if results[0] { "one" } else { "two" };
    assert_eq!(stars::load(store).unwrap()[0].annotation.tags, winner);
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn starred_filters_names_tags_and_rating_and_edits_only_the_selected_row() {
    in_private_trash_session(
        "places::library::tests::starred_filters_names_tags_and_rating_and_edits_only_the_selected_row",
        |home| {
            let app = test_app();
            let target = home.join("A report.txt");
            let uri = gio::File::for_path(&target).uri();
            stars::add(&stars_dir(), &uri).unwrap();
            stars::add(&stars_dir(), "sftp://offline.invalid/strasse").unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
            let panel = library(&main, "Starred");
            let model = list(&panel).model().unwrap();
            wait_for(|| model.n_items() == 2);
            let query = find(panel.upcast_ref(), &|e: &gtk::SearchEntry| {
                e.widget_name() == "odyssey-star-search"
            })
            .unwrap();
            let minimum = find(panel.upcast_ref(), &|e: &gtk::DropDown| {
                e.widget_name() == "odyssey-star-minimum"
            })
            .unwrap();
            query.set_text("report");
            assert_eq!(model.n_items(), 1);
            model.select_item(0, true);
            button(&panel, "Tags & Rating…").emit_clicked();
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("Tags & Rating"))
            };
            wait_for(|| dialog().is_some());
            let editor = dialog().unwrap();
            find(editor.upcast_ref(), &|_: &gtk::Entry| true)
                .unwrap()
                .set_text("Travel, Straße");
            find(editor.upcast_ref(), &|_: &gtk::DropDown| true)
                .unwrap()
                .set_selected(4);
            editor.response(gtk::ResponseType::Accept);
            wait_for(|| {
                find(panel.upcast_ref(), &|l: &gtk::Label| {
                    l.text().contains("★★★★  ·  Travel, Straße")
                })
                .is_some()
            });
            query.set_text("strasse");
            assert_eq!(model.n_items(), 2);
            query.set_text("report #STRASSE");
            assert_eq!(model.n_items(), 1);
            minimum.set_selected(5);
            assert_eq!(model.n_items(), 0);
            minimum.set_selected(4);
            assert_eq!(model.n_items(), 1);
            let tag = catalog::load()
                .unwrap()
                .into_iter()
                .find(|tag| tag.name == "Straße")
                .unwrap();
            catalog::save(Some(&tag), "Research Trip", tag.color, None).unwrap();
            wait_for(|| query.text() == "report #Research Trip" && model.n_items() == 1);
            assert_eq!(minimum.selected(), 4);
            query.emit_stop_search();
            assert_eq!(model.n_items(), 2);
            assert!(!target.exists());
            assert_eq!(stars::load(&stars_dir()).unwrap()[0].annotation.rating, 4);
            main.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn starred_keeps_failed_edits_and_confirms_unstar_for_the_original_record() {
    in_private_trash_session(
        "places::library::tests::starred_keeps_failed_edits_and_confirms_unstar_for_the_original_record",
        |home| {
            let app = test_app();
            stars::add(&stars_dir(), "file:///a").unwrap();
            stars::add(&stars_dir(), "file:///b").unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
            let panel = library(&main, "Starred");
            let model = list(&panel).model().unwrap();
            wait_for(|| model.n_items() == 2);
            model.select_item(0, true);
            button(&panel, "Tags & Rating…").emit_clicked();
            let editor = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("Tags & Rating"))
            };
            wait_for(|| editor().is_some());
            let dialog = editor().unwrap();
            let tags = find(dialog.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
            tags.set_text("My unsaved work");
            let initial = &stars::load(&stars_dir()).unwrap()[0];
            let external = stars::Annotation::parse(3, "Another window").unwrap();
            stars::update(&stars_dir(), initial, Some(external.clone())).unwrap();
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| {
                find(dialog.upcast_ref(), &|l: &gtk::Label| {
                    l.text().contains("Starred changed")
                })
                .is_some()
            });
            assert!(dialog.is_visible() && tags.is_sensitive());
            assert_eq!(tags.text(), "My unsaved work");
            assert_eq!(stars::load(&stars_dir()).unwrap()[0].annotation, external);
            dialog.response(gtk::ResponseType::Cancel);
            wait_for(|| {
                editor().is_none()
                    && find(panel.upcast_ref(), &|l: &gtk::Label| {
                        l.text().contains("Another window")
                    })
                    .is_some()
            });

            let confirmation = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                    .find(|d| d.is_visible())
            };
            let ask = || {
                button(&panel, "Unstar").emit_clicked();
                wait_for(|| confirmation().is_some());
                let confirm = confirmation().unwrap();
                assert_eq!(
                    confirm.default_widget(),
                    confirm.widget_for_response(gtk::ResponseType::Cancel)
                );
                confirm
            };
            ask().response(gtk::ResponseType::Cancel);
            wait_for(|| confirmation().is_none());
            assert_eq!(stars::load(&stars_dir()).unwrap()[0].annotation, external);
            let confirm = ask();
            model.select_item(1, true);
            confirm.response(gtk::ResponseType::Accept);
            wait_for(|| model.n_items() == 1);
            assert_eq!(stars::list(&stars_dir()).unwrap(), ["file:///b"]);
            main.close();
        },
    );
}

#[test]
fn independent_notes_keep_tags_across_star_changes_and_refuse_replacements() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store");
    let target = tmp.path().join("example");
    fs::write(&target, "original").unwrap();
    let uri = gio::File::for_path(&target).uri();
    let new = stars::for_edit(&store, &uri).unwrap();
    assert!(!store.exists());
    let edit = stars::Annotation::parse(5, "Travel, travel, Work").unwrap();
    stars::update(&store, &new, Some(edit.clone())).unwrap();
    assert!(stars::load(&store).unwrap().is_empty());
    assert!(stars::update(&store, &new, Some(edit.clone())).is_err());
    stars::add(&store, &uri).unwrap();
    let starred = stars::load(&store).unwrap().pop().unwrap();
    assert_eq!(starred.annotation, edit);
    stars::unstar(&store, &starred).unwrap();
    assert!(stars::unstar(&store, &starred).is_err());
    assert!(stars::load(&store).unwrap().is_empty());
    let note = stars::for_edit(&store, &uri).unwrap();
    assert_eq!(note.annotation, edit);
    fs::rename(&target, tmp.path().join("old")).unwrap();
    fs::write(&target, "replacement").unwrap();
    assert!(stars::for_edit(&store, &uri).is_err());
    assert!(stars::update(&store, &note, Some(edit)).is_err());
    assert!(stars::add(&store, &uri).is_err());
    stars::update(&store, &note, Some(stars::Annotation::default())).unwrap();
    assert!(stars::all(&store).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&target).unwrap(), "replacement");
}

#[test]
#[ignore = "requires private XDG data and session bus"]
fn verified_notes_follow_rename_and_undo_but_never_replace_another_note() {
    in_private_trash_session(
        "places::library::tests::verified_notes_follow_rename_and_undo_but_never_replace_another_note",
        |home| {
            let original = home.join("Original");
            let target = home.join("Target");
            let a = gio::File::for_path(&original).uri();
            let b = gio::File::for_path(&target).uri();
            fs::write(&original, b"original").unwrap();
            let store = stars_dir();
            let annotation = stars::Annotation::parse(3, "Red").unwrap();
            let note = stars::for_edit(&store, &a).unwrap();
            stars::update(&store, &note, Some(annotation.clone())).unwrap();
            fs::hard_link(&original, home.join("link")).unwrap();
            assert_eq!(stars::all(&store).unwrap().len(), 1);
            let batch = crate::undo::Batch::rename(original.clone(), target.clone()).unwrap();
            fs::write(&original, b"replacement").unwrap();
            assert_eq!(stars::for_edit(&store, &b).unwrap().annotation, annotation);
            assert_eq!(
                stars::for_edit(&store, &a).unwrap().annotation,
                stars::Annotation::default()
            );
            assert!(batch.reverse(0, |_| panic!("unexpected commit")).1.is_err());
            fs::remove_file(&original).unwrap();
            batch.reverse(0, |_| {}).1.unwrap();
            assert_eq!(stars::for_edit(&store, &a).unwrap().annotation, annotation);
            assert_eq!(stars::all(&store).unwrap().len(), 1);
            stars::add(&store, &b).unwrap();
            crate::undo::Batch::rename(original, target).unwrap();
            assert_eq!(stars::all(&store).unwrap().len(), 2);
            assert_eq!(
                stars::load(&store).unwrap()[0].annotation,
                stars::Annotation::default()
            );
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn unstarred_editor_saves_without_starring_and_tag_filters_are_exact() {
    in_private_trash_session(
        "places::library::tests::unstarred_editor_saves_without_starring_and_tag_filters_are_exact",
        |home| {
            let app = test_app();
            let file = home.join("sample");
            fs::write(&file, "unchanged").unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            annotate(main.clone().downcast().unwrap(), gio::File::for_path(&file));
            let editor = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("Tags & Rating"))
            };
            wait_for(|| editor().is_some());
            let dialog = editor().unwrap();
            find(dialog.upcast_ref(), &|_: &gtk::Entry| true)
                .unwrap()
                .set_text("Redwood, travel");
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| editor().is_none());
            assert!(stars::load(&stars_dir()).unwrap().is_empty());
            assert_eq!(stars::all(&stars_dir()).unwrap().len(), 1);
            gtk::prelude::WidgetExt::activate_action(
                &main,
                "win.starred-tag",
                Some(&"Red".to_variant()),
            )
            .unwrap();
            let panel = library(&main, "Starred");
            let model = list(&panel).model().unwrap();
            let query = find(panel.upcast_ref(), &|e: &gtk::SearchEntry| {
                e.widget_name() == "odyssey-star-search"
            })
            .unwrap();
            wait_for(|| query.text() == "#Red");
            query.set_text("#REDWOOD");
            wait_for(|| model.n_items() == 1);
            query.set_text("#Red");
            assert_eq!(model.n_items(), 0);
            assert_eq!(fs::read_to_string(file).unwrap(), "unchanged");
            main.close();
        },
    );
}

#[test]
#[ignore = "requires private GTK display and D-Bus"]
fn batch_editor_cancel_preserves_mixed_ratings_and_save_adds_the_tag() {
    in_private_trash_session(
        "places::library::tests::batch_editor_cancel_preserves_mixed_ratings_and_save_adds_the_tag",
        |home| {
            let app = test_app();
            let files = vec![home.join("one"), home.join("two")];
            for (i, path) in files.iter().enumerate() {
                fs::write(path, "contents").unwrap();
                let note = stars::for_edit(&stars_dir(), &gio::File::for_path(path).uri()).unwrap();
                stars::update(
                    &stars_dir(),
                    &note,
                    Some(stars::Annotation::parse(i as u8 + 1, "Work").unwrap()),
                )
                .unwrap();
            }
            let before = stars::all(&stars_dir()).unwrap();
            let main = gtk::ApplicationWindow::builder().application(&app).build();
            main.present();
            wait_for(|| main.is_mapped());
            for response in [gtk::ResponseType::Cancel, gtk::ResponseType::Accept] {
                let task =
                    glib::spawn_future_local(edit_selection(main.clone().upcast(), files.clone()));
                let visible = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                        .find(|d| {
                            d.is_visible() && d.title().as_deref() == Some("Tags and Rating…")
                        })
                };
                wait_for(|| visible().is_some());
                let dialog = visible().unwrap();
                find(dialog.upcast_ref(), &|_: &gtk::Entry| true)
                    .unwrap()
                    .set_text("Travel");
                dialog.response(response);
                glib::MainContext::default().block_on(task).unwrap();
                assert!(visible().is_none());
                if response == gtk::ResponseType::Cancel {
                    assert_eq!(stars::all(&stars_dir()).unwrap(), before);
                }
            }
            let after = stars::all(&stars_dir()).unwrap();
            assert_eq!(after.len(), 2);
            for (new, old) in after.iter().zip(before) {
                assert_eq!(new.annotation.rating, old.annotation.rating);
                assert_eq!(new.annotation.tags, "Work, Travel");
                assert!(!new.starred);
            }
            main.close();
        },
    );
}

#[test]
fn recursive_filter_checks_identity_exact_tag_rating_and_content() {
    use crate::{directory::SearchOptions, search};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    let store = tmp.path().join("records");
    fs::create_dir_all(root.join("nested")).unwrap();
    for (name, tag, rating, text) in [
        ("nested/keep.txt", "Straße West, Home", 4, "invoice"),
        ("nested/excluded.txt", "Straße Western", 5, "invoice"),
        ("low.txt", "Straße West", 3, "invoice"),
        ("bad.txt", "Straße West", 5, "unrelated"),
        ("other.log", "Straße West", 4, "invoice"),
        ("changed.txt", "Straße West", 5, "invoice"),
        (".hidden.txt", "Straße West", 5, "invoice"),
    ] {
        let path = root.join(name);
        fs::write(&path, text).unwrap();
        let uri = gio::File::for_path(&path).uri();
        let item = stars::for_edit(&store, &uri).unwrap();
        stars::update(
            &store,
            &item,
            Some(stars::Annotation::parse(rating, tag).unwrap()),
        )
        .unwrap();
    }
    fs::rename(root.join("changed.txt"), root.join("original")).unwrap();
    fs::write(root.join("changed.txt"), "invoice").unwrap();
    let cancel = gio::Cancellable::new();
    // A v1 record stores a location only. It must stay in Starred for review
    // and never appear as a verified search result for the next occupant.
    let legacy = root.join("legacy.txt");
    fs::write(&legacy, "invoice").unwrap();
    let uri = gio::File::for_path(&legacy).uri();
    let key = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, &uri).unwrap();
    fs::write(
        store.join(key.as_str()),
        format!("odyssey-star-v1\n5\nStraße West\n{uri}"),
    )
    .unwrap();
    fs::rename(&legacy, root.join("old")).unwrap();
    fs::write(&legacy, "invoice").unwrap();
    assert!(
        stars::load(&store)
            .unwrap()
            .iter()
            .any(|item| item.uri == uri)
    );
    let filter = NoteMatches::read(&store, &root, "STRASSE west", 4, &cancel).unwrap();
    let hits = search::note_hits(&root, ".txt", SearchOptions::default(), "invoice", &filter);
    assert_eq!(hits, [root.join("nested/keep.txt")]);
    cancel.cancel();
    assert!(NoteMatches::read(&store, &root, "", 1, &cancel).is_err());
}

fn check_starred_permissions(popup: &gtk::PopoverMenu, jobs: &crate::jobs::Jobs, path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    popup.activate_action("starred.properties", None).unwrap();
    popup.popdown();
    let editor = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.title().as_deref() == Some("Properties"))
    };
    wait_for(|| editor().is_some());
    let dialog = editor().unwrap();
    let save = || {
        find(dialog.upcast_ref(), &|b: &gtk::Button| {
            b.label().as_deref() == Some("Apply Permissions")
        })
    };
    wait_for(|| save().is_some());
    let apply = save().unwrap();
    let write = find(dialog.upcast_ref(), &|b: &gtk::CheckButton| {
        b.tooltip_text().as_deref() == Some("Owner Write")
    })
    .unwrap();
    let mode = || fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let before = mode();
    write.set_active(!write.is_active());
    apply.emit_clicked();
    wait_for(|| write.is_sensitive() && !apply.is_sensitive());
    assert_eq!(mode(), before ^ 0o200);
    dialog.response(gtk::ResponseType::Close);
    // The dialog must share the browser's undo history on supported filesystems.
    if crate::local_recovery::supported(&fs::File::open(path).unwrap()) {
        let edit = jobs.latest_undo().expect("missing Starred permission edit");
        jobs.undo(&edit).unwrap();
        wait_for(|| jobs.latest_redo().is_some());
        assert_eq!(mode(), before);
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn starred_menu_targets_clicked_item_and_preserves_grid_selection() {
    in_private_trash_session(
        "places::library::tests::starred_menu_targets_clicked_item_and_preserves_grid_selection",
        |home| {
            let app = test_app();
            let mut uris = Vec::new();
            for name in ["a", "b", "c"] {
                let path = home.join(name);
                fs::create_dir(&path).unwrap();
                let file = path.join("same.txt");
                fs::write(&file, name).unwrap();
                let uri = gio::File::for_path(file).uri().to_string();
                stars::add(&stars_dir(), &uri).unwrap();
                uris.push(uri);
            }
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let jobs = crate::jobs::Jobs::default();
            let _tabs = crate::show_browser(&app, dir, &jobs);
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
            let panel = library(&main, "Starred");
            let list = list(&panel);
            let model = list.model().unwrap();
            wait_for(|| model.n_items() == 3 && list.width() > 0);
            assert!(list.enables_rubberband());
            let click = list
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
                .find(|c| c.button() == gtk::gdk::BUTTON_SECONDARY)
                .expect("Starred rows need a secondary-click handler");
            model.select_item(0, true);
            let bounds = || {
                find(list.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.width() > 0 && l.text().contains("/b/same.txt")
                })
                .and_then(|l| l.compute_bounds(&list))
            };
            wait_for(|| bounds().is_some());
            let rect = bounds().unwrap();
            let x = f64::from(rect.x() + rect.width() / 2.);
            let y = f64::from(rect.y() + rect.height() / 2.);
            click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            assert_eq!(model.selection().size(), 1);
            assert!(model.is_selected(1));
            let popup = find(list.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
            for label in ["Unstar", "Properties", "Open With…", "Tags & Rating…"] {
                assert!(
                    find(popup.upcast_ref(), &|l: &gtk::Label| l.text() == label).is_some(),
                    "{label}"
                );
            }
            check_starred_permissions(&popup, &jobs, &home.join("b/same.txt"));
            wait_for(|| popup.parent().is_none());
            click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            let popup = find(list.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
            popup.activate_action("starred.unstar", None).unwrap();
            popup.popdown();
            wait_for(|| model.n_items() == 2);
            assert_eq!(
                stars::list(&stars_dir()).unwrap(),
                [uris[0].clone(), uris[2].clone()]
            );
            model.select_all();
            assert_eq!(model.selection().size(), 2);
            button(&panel, "Icons").emit_clicked();
            wait_for(|| {
                find(panel.upcast_ref(), &|grid: &gtk::GridView| {
                    grid.is_mapped() && grid.model().as_ref() == Some(&model)
                })
                .is_some()
            });
            assert_eq!(model.selection().size(), 2);
            for parent in ["a", "c"] {
                assert!(
                    find(panel.upcast_ref(), &|l: &gtk::Label| l.is_mapped()
                        && l.text() == parent)
                    .is_some()
                );
            }
            let grid = find(panel.upcast_ref(), &|g: &gtk::GridView| g.is_mapped()).unwrap();
            wait_for(|| grid.height() > 180);
            assert!(grid.enables_rubberband());
            let background = grid
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
                .find(|c| {
                    c.button() == gtk::gdk::BUTTON_PRIMARY
                        && c.propagation_phase() == gtk::PropagationPhase::Capture
                })
                .expect("Starred background click");
            let x = f64::from(grid.width() - 30);
            let y = f64::from(grid.height() - 20);
            background.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            assert!(model.selection().is_empty());
            model.select_all();
            button(&panel, "Unstar").emit_clicked();
            wait_for(|| model.n_items() == 0);
            for name in ["a", "b", "c"] {
                assert_eq!(
                    fs::read_to_string(home.join(name).join("same.txt")).unwrap(),
                    name
                );
            }
            main.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn starred_thumbnails_follow_the_visible_view_and_opt_out() {
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
    in_private_trash_session(
        "places::library::tests::starred_thumbnails_follow_the_visible_view_and_opt_out",
        |home| {
            let app = test_app();
            let image = home.join("photo.png");
            let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 800, 400).unwrap();
            pixels.fill(0x13dd42ff);
            fs::write(&image, pixels.save_to_bufferv("png", &[]).unwrap()).unwrap();
            stars::add(&stars_dir(), &gio::File::for_path(&image).uri()).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
            let panel = library(&main, "Starred");
            let texture = || {
                find(panel.upcast_ref(), &|i: &gtk::Image| {
                    i.is_mapped() && i.paintable().is_some_and(|p| p.is::<gtk::gdk::Texture>())
                })
            };
            wait_for(|| texture().is_some());
            button(&panel, "Icons").emit_clicked();
            wait_for(|| texture().is_some() && !list(&panel).is_mapped());
            let preview = find(panel.upcast_ref(), &|c: &gtk::CheckButton| {
                c.label().as_deref() == Some("Thumbnails")
            })
            .unwrap();
            preview.set_active(false);
            wait_for(|| texture().is_none());
            preview.set_active(true);
            wait_for(|| texture().is_some());
            main.close();
        },
    );
}
