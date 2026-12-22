use super::*;
use crate::tests::{find, wait_for};
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path};

fn visible_prompt() -> Option<gtk::MessageDialog> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::MessageDialog>().ok())
        .find(|dialog| dialog.is_mapped())
}

#[test]
fn groups_local_uris_with_escaped_and_non_utf8_names() {
    let (folders, _) = requests(
        "ShowItems",
        &[
            "file:///tmp/with%20space/a%23%25".into(),
            "file://localhost/tmp/with%20space/a%23%25".into(),
            "file:///tmp/with%20space/b%FF".into(),
            "file:///tmp/other/child".into(),
        ],
    )
    .unwrap();
    assert_eq!(folders.len(), 2);
    let children = &folders[Path::new("/tmp/with space")];
    assert_eq!(children.len(), 2);
    assert!(children.contains(Path::new("a#%")));
    assert!(children.contains(Path::new(OsStr::from_bytes(b"b\xff"))));
    for invalid in [
        "https://example.com/a",
        "file://other/tmp/a",
        "file:///",
        "file:///tmp/%00",
        "file:///tmp/%2e%2E/a",
    ] {
        assert!(
            requests("ShowItems", &[invalid.into()]).is_none(),
            "{invalid}"
        );
    }
    assert!(requests("ShowItems", &[]).is_none());
}

#[test]
fn show_folders_keeps_the_entire_path_and_accepts_roots() {
    let uris = [
        "file:///",
        "file:///tmp/f%FF%23",
        "file://localhost/tmp/f%FF%23",
        "sftp://sam@[::1]:2222/",
        "sftp://sam@[::1]:2222/x/a%20b%23%3F",
    ]
    .map(String::from);
    let (local, remote) = requests("ShowFolders", &uris).unwrap();
    assert_eq!((local.len(), remote.len()), (2, 2));
    assert!(local[Path::new("/")].is_empty());
    assert!(local[Path::new(OsStr::from_bytes(b"/tmp/f\xff#"))].is_empty());
    for uri in &uris[3..] {
        let folder = gio::File::for_uri(uri);
        assert!(remote[folder.uri().as_str()].is_empty());
    }
    assert!(requests("ShowFolders", &[]).is_none());
    assert!(requests("ShowFolders", &["file:///tmp/%2E%2e".into()]).is_none());
    assert_eq!(requests("ShowItemProperties", &uris), Some((local, remote)));
    assert!(requests("UnknownMethod", &uris).is_none());
}

#[test]
#[ignore = "requires a GTK display and dbus-run-session"]
fn show_items_on_private_bus() {
    crate::tests::in_private_trash_session(
        "file_manager::tests::show_items_on_private_bus",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ShowItemsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
            let registration = register(&bus, &app, &Jobs::default()).unwrap();
            let acquired = Rc::new(Cell::new(false));
            let owner = gio::bus_own_name_on_connection(
                &bus,
                NAME,
                gio::BusNameOwnerFlags::DO_NOT_QUEUE,
                glib::clone!(
                    #[strong]
                    acquired,
                    move |_, _| acquired.set(true)
                ),
                |_, _| {},
            );
            wait_for(|| acquired.get());
            let call = |method: &str, uris: Vec<String>| {
                glib::MainContext::default().block_on(bus.call_future(
                    Some(NAME),
                    PATH,
                    NAME,
                    method,
                    Some(&(uris, "").to_variant()),
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    5000,
                ))
            };
            assert!(call("ShowItems", vec!["file://remote/a".into()]).is_err());
            for method in ["ShowItems", "ShowFolders", "ShowItemProperties"] {
                let error = call(
                    method,
                    vec![
                        "file:///tmp/local".into(),
                        "sftp://sam@host.invalid/path".into(),
                        "davs://sam:secret@host.invalid/path".into(),
                    ],
                )
                .unwrap_err();
                assert!(!error.message().contains("secret"));
            }
            assert!(app.windows().is_empty());

            let folder = home.join("Demo Downloads");
            fs::create_dir(&folder).unwrap();
            for i in 0..250 {
                fs::write(folder.join(i.to_string()), []).unwrap();
            }
            let first = folder.join("z Final #1.sh");
            let second = folder.join(OsStr::from_bytes(b"z Notes-\xff"));
            let hidden = home.join(".notes");
            for path in [&first, &second, &hidden] {
                fs::write(path, []).unwrap();
            }
            let uri = |path: &Path| gio::File::for_path(path).uri().to_string();
            call("ShowFolders", vec![uri(&folder), uri(&folder)]).unwrap();
            assert_eq!(app.windows().len(), 1);
            let browse = app.windows().pop().unwrap();
            let list =
                find::<gtk::ListView>(browse.upcast_ref(), &|w| w.has_css_class("odyssey-list"))
                    .unwrap();
            let model = list.model().unwrap();
            wait_for(|| model.n_items() == 252);
            assert!(model.selection().is_empty());
            browse.close();

            call("ShowItemProperties", vec![uri(&first), uri(&first)]).unwrap();
            assert_eq!(app.windows().len(), 1);
            let properties = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Dialog>().ok())
                    .find(|dialog| dialog.title().as_deref() == Some("Properties"))
            };
            wait_for(|| {
                properties().is_some_and(|dialog| {
                    find::<gtk::Label>(dialog.upcast_ref(), &|label| {
                        label.text() == "z Final #1.sh"
                    })
                    .is_some()
                })
            });
            properties().unwrap().response(gtk::ResponseType::Close);
            app.windows().pop().unwrap().close();

            // Keep the socket open so any premature connection is observable.
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            server.set_nonblocking(true).unwrap();
            let target = format!("dav://{}/requested", server.local_addr().unwrap());
            call("ShowFolders", vec![target.clone()]).unwrap();

            wait_for(|| visible_prompt().is_some());
            let dialog = visible_prompt().unwrap();
            assert_eq!(dialog.secondary_text().as_deref(), Some(target.as_str()));
            assert!(dialog.transient_for().is_some());
            dialog.response(gtk::ResponseType::Cancel);
            wait_for(|| visible_prompt().is_none());
            // Keep this reference past parent teardown, as a caller can do.
            assert!(dialog.transient_for().is_none());
            assert_eq!(
                server.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            for window in app.windows() {
                window.close();
            }
            call("ShowItemProperties", vec![target.clone()]).unwrap();
            wait_for(|| visible_prompt().is_some());
            let dialog = visible_prompt().unwrap();
            assert_eq!(dialog.secondary_text().as_deref(), Some(target.as_str()));
            dialog.response(gtk::ResponseType::Cancel);
            wait_for(|| visible_prompt().is_none());
            assert!(properties().is_none());
            assert_eq!(
                server.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            app.windows().pop().unwrap().close();

            call(
                "ShowItems",
                vec![
                    uri(&first),
                    uri(&second),
                    uri(&first),
                    uri(&folder.join("absent")),
                    uri(&hidden),
                    uri(&home.join("gone")),
                ],
            )
            .unwrap();
            assert_eq!(app.windows().len(), 2);
            let window = app
                .windows()
                .into_iter()
                .find(|w| w.title().as_deref() == Some("Demo Downloads"))
                .unwrap();
            let list =
                find::<gtk::ListView>(window.upcast_ref(), &|w| w.has_css_class("odyssey-list"))
                    .unwrap();
            let model = list.model().unwrap();
            wait_for(|| model.selection().size() == 2 && list.vadjustment().unwrap().value() > 0.);
            let name = |pos| {
                model
                    .item(pos)
                    .and_downcast::<gio::FileInfo>()
                    .unwrap()
                    .name()
            };
            assert_eq!(
                name(model.selection().minimum()),
                first.file_name().unwrap()
            );
            assert_eq!(
                name(model.selection().maximum()),
                second.file_name().unwrap()
            );
            assert!(
                find::<gtk::Label>(window.upcast_ref(), &|label| label
                    .text()
                    .contains("1 of 3 requested items unavailable"))
                .is_some()
            );
            let other = app.windows().into_iter().find(|w| w != &window).unwrap();
            let list =
                find::<gtk::ListView>(other.upcast_ref(), &|w| w.has_css_class("odyssey-list"))
                    .unwrap();
            let model = list.model().unwrap();
            wait_for(|| model.selection().size() == 1);
            assert_eq!(
                model
                    .item(model.selection().minimum())
                    .and_downcast::<gio::FileInfo>()
                    .unwrap()
                    .name(),
                Path::new(".notes")
            );

            assert!(
                find::<gtk::Label>(other.upcast_ref(), &|label| label
                    .text()
                    .contains("1 of 2 requested items unavailable"))
                .is_some()
            );
            // Navigate before dispatching pending scan results. A matching name
            // under the new location must never inherit a stale request.
            fs::write(home.join(first.file_name().unwrap()), []).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(folder));
            let page =
                crate::show_browser(&app, directory.clone(), &Jobs::default()).initial_page();
            after_load(&page, HashSet::from([first.file_name().unwrap().into()]));
            directory.open(&gio::File::for_path(home));
            call("ShowItems", vec![uri(&hidden)]).unwrap();
            assert_eq!(app.windows().len(), 4);
            wait_for(|| directory.is_ready());
            assert!(directory.selection_model().selection().is_empty());
            directory.set_filter_text("unmatched");
            after_load(&page, HashSet::from([first.file_name().unwrap().into()]));
            wait_for(|| directory.selection_model().selection().size() == 1);
            assert!(directory.filter_text().is_empty());
            for w in app.windows() {
                w.close();
            }
            gio::bus_unown_name(owner);
            bus.unregister_object(registration).unwrap();
        },
    );
}

#[test]
fn remote_requests_preserve_hosts_and_reject_mixed_unsafe_input() {
    let uris = [
        "sftp://sam@one.invalid:2222/x/a%20b%23%E6%97%A5",
        "sftp://sam@two.invalid:2222/x/a%20b%23%E6%97%A5",
        "file:///tmp/a",
    ]
    .map(String::from);
    let (local, remote) = requests("ShowItems", &uris).unwrap();
    assert_eq!((local.len(), remote.len()), (1, 2));
    assert!(
        remote
            .values()
            .all(|names| names.contains(Path::new("a b#日")))
    );
    assert!(
        requests(
            "ShowItems",
            &[uris[0].clone(), "davs://me:secret@host/x".into()]
        )
        .is_none()
    );
}

// Called only by the disposable SFTP fixture, after its first sign-in.
pub(crate) fn check_remote_launches(root: &gio::File) {
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.RemoteLaunchTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let home = gio::File::for_path(glib::home_dir());
    let accept = || {
        wait_for(|| visible_prompt().is_some());
        visible_prompt()
            .unwrap()
            .response(gtk::ResponseType::Accept);
        wait_for(|| visible_prompt().is_none());
    };
    for desktop in [false, true] {
        let page = crate::show_browser(&app, Directory::for_folder(&home), &Jobs::default())
            .initial_page();
        let target = crate::launch_folder(OsStr::new(root.uri().as_str())).unwrap();
        crate::open_launch(&page, &target, desktop);
        if desktop {
            assert!(page.directory.file().unwrap().equal(&home));
            accept();
        }
        wait_for(|| page.directory.file().unwrap().equal(root) && page.directory.is_ready());
        assert_eq!(page.directory.n_items(), 3);
        app.windows().pop().unwrap().close();
    }

    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let registration = register(&bus, &app, &Jobs::default()).unwrap();
    let item = root.child("Quarter Notes.txt");
    for (method, uri) in [("ShowFolders", root.uri()), ("ShowItems", item.uri())] {
        glib::MainContext::default()
            .block_on(bus.call_future(
                bus.unique_name().as_deref(),
                PATH,
                NAME,
                method,
                Some(&(vec![uri.to_string()], "").to_variant()),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                5000,
            ))
            .unwrap();
        accept();
        let window = app.windows().pop().unwrap();
        let list = find::<gtk::ListView>(window.upcast_ref(), &|w| w.has_css_class("odyssey-list"))
            .unwrap();
        let model = list.model().unwrap();
        let requested = |pos| {
            model
                .item(pos)
                .and_downcast::<gio::FileInfo>()
                .unwrap()
                .name()
                == Path::new("Quarter Notes.txt")
        };
        wait_for(|| model.n_items() == 3 && (0..3).any(requested));
        if method == "ShowItems" {
            wait_for(|| model.selection().size() == 1);
            assert!(requested(model.selection().minimum()));
        } else {
            assert!(model.selection().is_empty());
        }
        window.close();
    }
    bus.unregister_object(registration).unwrap();
}
