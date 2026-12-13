use super::*;
use crate::tests::{find, wait_for};
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path};

#[test]
fn groups_local_uris_with_escaped_and_non_utf8_names() {
    let folders = group(&[
        "file:///tmp/with%20space/a%23%25".into(),
        "file://localhost/tmp/with%20space/a%23%25".into(),
        "file:///tmp/with%20space/b%FF".into(),
        "file:///tmp/other/child".into(),
    ])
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
        assert!(group(&[invalid.into()]).is_none(), "{invalid}");
    }
    assert!(group(&[]).is_none());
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
            let registration = register(&bus, &app).unwrap();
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
            let call = |uris: Vec<String>| {
                glib::MainContext::default().block_on(bus.call_future(
                    Some(NAME),
                    PATH,
                    NAME,
                    "ShowItems",
                    Some(&(uris, "").to_variant()),
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    5000,
                ))
            };
            assert!(call(vec!["file://remote/a".into()]).is_err());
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
            call(vec![
                uri(&first),
                uri(&second),
                uri(&first),
                uri(&folder.join("absent")),
                uri(&hidden),
                uri(&home.join("gone")),
            ])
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
            call(vec![uri(&hidden)]).unwrap();
            assert_eq!(app.windows().len(), 4);
            wait_for(|| directory.is_ready());
            assert!(directory.selection_model().selection().is_empty());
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
        "sftp://sam@one.invalid:2222/x/a%20b",
        "sftp://sam@two.invalid:2222/x/a%20b",
        "file:///tmp/a",
    ]
    .map(String::from);
    let (local, remote) = requests(&uris).unwrap();
    assert_eq!((local.len(), remote.len()), (1, 2));
    assert!(
        remote
            .values()
            .all(|names| names.contains(Path::new("a b")))
    );
    assert!(requests(&[uris[0].clone(), "davs://me:secret@host/x".into()]).is_none());
}
