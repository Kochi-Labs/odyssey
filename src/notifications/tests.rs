use super::*;
use crate::jobs::Phase;

#[test]
#[ignore = "requires a GTK display and dbus-run-session"]
fn background_copy_on_private_bus() {
    use crate::tests::{in_private_trash_session, wait_for};
    use std::{cell::RefCell, fs, rc::Rc};

    in_private_trash_session(
        "notifications::tests::background_copy_on_private_bus",
        |home| {
            let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
            let interface = gio::DBusNodeInfo::for_xml(
                r#"
            <node><interface name="org.gtk.Notifications">
                <method name="AddNotification">
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="a{sv}" direction="in"/>
                </method>
            </interface></node>"#,
            )
            .unwrap()
            .lookup_interface("org.gtk.Notifications")
            .unwrap();
            let messages = Rc::new(RefCell::new(Vec::new()));
            let received = messages.clone();
            let registration = bus
                .register_object("/org/gtk/Notifications", &interface)
                .method_call(move |_, _, _, _, _, params, reply| {
                    received.borrow_mut().push(params.print(true).to_string());
                    reply.return_value(None);
                })
                .build()
                .unwrap();
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                Some(&("org.gtk.Notifications", 4u32).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .unwrap();

            let app = gtk::Application::new(
                Some(crate::file_manager::activation::APP_ID),
                gio::ApplicationFlags::IS_SERVICE,
            );
            app.register(gio::Cancellable::NONE).unwrap();
            let jobs = Jobs::default();
            install(&app, &jobs);
            let dest = home.join("private-target");
            fs::create_dir(&dest).unwrap();
            let enqueue = |name: &str| {
                let source = home.join(name);
                fs::write(&source, b"test").unwrap();
                jobs.enqueue_transfer([source], dest.clone(), crate::transfer::Action::Copy)
                    .unwrap()
            };
            enqueue("private-name");
            wait_for(|| !messages.borrow().is_empty());
            assert!(dest.join("private-name").exists());
            // Mute the next completion, then use an error to ensure all earlier
            // notifications on the same connection have reached our service.
            let mute = glib::user_config_dir().join("odyssey/notifications-disabled");
            fs::create_dir_all(mute.parent().unwrap()).unwrap();
            fs::write(&mute, b"v1\n").unwrap();
            let muted = enqueue("private-muted");
            wait_for(|| {
                jobs.snapshots()
                    .iter()
                    .any(|job| job.id == muted && job.phase == Phase::Finished)
            });
            // Let the normal-priority queue observer consume the completed
            // snapshot before switching notifications on again.
            glib::MainContext::default().block_on(glib::timeout_future_with_priority(
                glib::Priority::LOW,
                std::time::Duration::ZERO,
            ));
            fs::remove_file(mute).unwrap();
            jobs.enqueue_transfer(
                [home.join("private-missing")],
                dest,
                crate::transfer::Action::Copy,
            )
            .unwrap();
            wait_for(|| messages.borrow().len() >= 2);
            // A successful folder duplicate cannot be undone. Report the gap
            // without disclosing the source path in the desktop notification.
            use crate::transfer::siblings::{Kind, Plan};
            let folder = home.join("private-folder");
            fs::create_dir(&folder).unwrap();
            Plan::prepare(home, std::iter::once(folder), Kind::Duplicate)
                .unwrap()
                .submit(&jobs)
                .unwrap();
            wait_for(|| messages.borrow().len() >= 3);
            let messages = messages.borrow();
            assert_eq!(messages.len(), 3);
            assert!(messages[2].contains("needs attention"));
            assert!(messages[2].contains("Excluded from Undo: 1"));
            assert!(messages[0].contains("File operation complete"));
            assert!(messages[1].contains("needs attention"));
            assert!(
                messages
                    .iter()
                    .all(|m| !m.contains("private-") && !m.contains("view-operations"))
            );
            bus.unregister_object(registration).unwrap();
        },
    );
}

#[test]
fn secondary_instances_cannot_route_actions_to_the_primary_queue() {
    assert!(!actionable(gio::ApplicationFlags::NON_UNIQUE, true));
    assert!(!actionable(gio::ApplicationFlags::HANDLES_OPEN, false));
    assert!(actionable(gio::ApplicationFlags::IS_SERVICE, true));
}

#[test]
fn only_new_background_results_are_announced() {
    use crate::transfer::Action;
    let jobs = Jobs::default();
    let mut cursor = CompletionCursor::default();
    let root = tempfile::tempdir().unwrap();
    let enqueue = |name: &str| {
        jobs.enqueue_transfer(
            [root.path().join(name)],
            root.path().to_owned(),
            Action::Copy,
        )
        .unwrap()
    };
    // Two errors before the foreground observer drains its update.
    let first = enqueue("one");
    let second = enqueue("two");
    let wait = |id| glib::MainContext::new().block_on(jobs.wait_for_success(id));
    assert!(!wait(second));
    let foreground = jobs.completions(&mut cursor).unwrap();
    assert_eq!(
        foreground.iter().map(|job| job.id).collect::<Vec<_>>(),
        [first, second]
    );
    assert!(foreground.iter().all(|job| !job.complete()));
    assert!(jobs.completions(&mut cursor).is_none());
    jobs.dismiss(first);
    let third = enqueue("three");
    assert!(!wait(third));
    let next = jobs.completions(&mut cursor).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].id, third);
    assert!(jobs.completions(&mut cursor).is_none());
}
