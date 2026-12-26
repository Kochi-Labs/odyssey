use super::*;
use crate::{
    jobs::{Operation, Phase},
    tests::{find, wait_for},
};
use std::{fs, sync::mpsc};

fn conflict_dialog() -> gtk::MessageDialog {
    let find = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
            .find(|d| {
                d.is_visible()
                    && d.text().as_deref() == Some("An item with this name already exists")
            })
    };
    wait_for(|| find().is_some());
    find().unwrap()
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn conflict_review_keeps_long_paths_scrollable_and_actions_reachable() {
    crate::tests::in_private_trash_session(
        "transfer_ui::tests::conflict_review_keeps_long_paths_scrollable_and_actions_reachable",
        |_| {
            gtk::init().unwrap();
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_font_name(Some("Sans 20"));
            settings.set_gtk_enable_animations(false);
            crate::style::install();
            let parent = gtk::Window::new();
            parent.present();
            let conflict = conflict::Conflict::new(
                [gio::FileType::Regular; 2],
                "source/".repeat(180),
                "destination/".repeat(120),
                true,
            );
            let description = conflict.description.clone();
            let owner = parent.clone();
            let handle = glib::spawn_future_local(async move {
                conflict.ask(&owner, gio::Cancellable::new()).await
            });
            let dialog = conflict_dialog();
            wait_for(|| dialog.is_mapped());
            let root = dialog.upcast_ref::<gtk::Widget>();
            assert!(root.measure(gtk::Orientation::Horizontal, -1).0 <= 560);
            assert!(root.measure(gtk::Orientation::Vertical, 560).0 <= 420);
            let scroll = find(root, &|_: &gtk::ScrolledWindow| true).unwrap();
            wait_for(|| scroll.vadjustment().upper() > scroll.vadjustment().page_size());
            let details = find(root, &|label: &gtk::Label| label.text() == description).unwrap();
            assert!(details.is_selectable() && details.is_ancestor(&scroll));
            let cancel = dialog
                .widget_for_response(gtk::ResponseType::Cancel)
                .unwrap();
            assert!(cancel.is_focus());
            for text in ["Cancel Batch", "Skip", "Keep Both", "Use New Name"] {
                let button = find(root, &|button: &gtk::Button| {
                    button.label().as_deref() == Some(text)
                })
                .unwrap();
                assert!(button.is_mapped() && !button.is_ancestor(&scroll));
            }
            let entry = find(root, &|_: &gtk::Entry| true).unwrap();
            assert!(entry.grab_focus());
            wait_for(|| scroll.vadjustment().value() > 0.);
            dialog.close();
            let result = glib::MainContext::default().block_on(handle).unwrap();
            assert!(matches!(result, (conflict::Choice::Cancel, None)));
            check_large_conflict_actions(&parent);
            parent.close();
        },
    );
}

// Exercise long translations without depending on the host locale or
// installing catalogs in a test's disposable profile.
fn check_large_conflict_actions(parent: &gtk::Window) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .text("Ein Element mit diesem Namen existiert bereits")
        .build();
    let area = crate::style::dialog::body(&dialog, 560);
    area.append(&crate::style::dialog::details(&"Text ".repeat(140)));
    let labels = [
        "Auftrag abbrechen",
        "Überspringen",
        "Beide behalten",
        "Neuen Namen verwenden",
    ];
    let rename = conflict::actions(&dialog, labels, true).unwrap();
    dialog.present();
    wait_for(|| rename.width() > 0);
    let cancel = dialog
        .widget_for_response(gtk::ResponseType::Cancel)
        .unwrap();
    assert!(cancel.is_focus());
    assert_eq!(dialog.default_widget().as_ref(), Some(&cancel));
    assert_ne!(rename.parent(), cancel.parent());
    for text in labels {
        let button = find(dialog.upcast_ref(), &|button: &gtk::Button| {
            button.label().as_deref() == Some(text)
        })
        .unwrap();
        let label = button.first_child().and_downcast::<gtk::Label>().unwrap();
        assert!(button.is_mapped() && button.is_sensitive());
        assert!(label.layout().line_count() <= 2, "{text}");
        let word = label.create_pango_layout(None);
        for part in text.split_whitespace() {
            word.set_text(part);
            assert!(word.pixel_size().0 <= label.width(), "{part}");
        }
    }
    let response = std::rc::Rc::new(std::cell::Cell::new(gtk::ResponseType::None));
    let observed = response.clone();
    dialog.connect_response(move |_, choice| observed.set(choice));
    assert!(rename.grab_focus());
    rename.emit_clicked();
    assert_eq!(response.get(), gtk::ResponseType::Apply);
    dialog.close();
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn guarded_conflicts_revalidate_names_and_never_replace() {
    crate::tests::in_private_trash_session(
        "transfer_ui::tests::guarded_conflicts_revalidate_names_and_never_replace",
        |home| {
            gtk::init().unwrap();
            let window = gtk::Window::new();
            window.present();
            let jobs = Jobs::default();
            let source = home.join("source");
            let target = home.join("target");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&target).unwrap();
            let from = source.join("one");
            let occupied = target.join("one");
            fs::write(&from, "original").unwrap();
            fs::write(&occupied, "occupied").unwrap();
            let submit = |action| {
                jobs.enqueue_guarded_transfer(
                    [from.clone()],
                    target.clone(),
                    action,
                    crate::transfer::DestinationGuard::interactive(&window),
                )
                .unwrap()
            };
            let respond = |text: &str| {
                let dialog = conflict_dialog();
                let name = find(dialog.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
                assert_eq!(
                    dialog.default_widget(),
                    dialog.widget_for_response(gtk::ResponseType::Cancel)
                );
                assert!(crate::accessibility::has_direct_label(name.upcast_ref()));
                name.set_text("../invalid");
                name.emit_activate();
                assert!(dialog.is_visible());
                name.set_text(text);
                name.emit_activate();
                wait_for(|| jobs.is_idle());
            };
            submit(Action::Copy);
            respond("another");
            assert_eq!(fs::read(target.join("another")).unwrap(), b"original");
            assert_eq!(jobs.snapshots()[0].completed, 1);

            submit(Action::Move);
            let dialog = conflict_dialog();
            fs::write(&from, "edited during review").unwrap();
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| jobs.is_idle());
            assert_eq!(jobs.snapshots()[1].failed, 1);
            assert_eq!(fs::read(&from).unwrap(), b"edited during review");

            submit(Action::Move);
            respond("another");
            assert_eq!(jobs.snapshots()[2].failed, 1);
            assert_eq!(fs::read(target.join("another")).unwrap(), b"original");
            assert_eq!(fs::read(&occupied).unwrap(), b"occupied");

            submit(Action::Move);
            conflict_dialog().response(gtk::ResponseType::Cancel);
            wait_for(|| jobs.is_idle());
            assert!(jobs.snapshots()[3].cancelled);
            assert!(from.exists());
            let id = submit(Action::Copy);
            let dialog = conflict_dialog();
            jobs.cancel(id);
            wait_for(|| jobs.is_idle() && !dialog.is_visible());
            assert!(jobs.snapshots()[4].cancelled);

            // Applying Skip to regular-file conflicts must exclude them from
            // Retry Failed even when the original collisions later disappear.
            fs::write(source.join("two"), "another original").unwrap();
            fs::write(target.join("two"), "taken").unwrap();
            let id = jobs
                .enqueue_guarded_transfer(
                    [from.clone(), source.join("two"), source.join("missing")],
                    target.clone(),
                    Action::Copy,
                    crate::transfer::DestinationGuard::interactive(&window),
                )
                .unwrap();
            let dialog = conflict_dialog();
            find(dialog.upcast_ref(), &|_: &gtk::CheckButton| true)
                .unwrap()
                .set_active(true);
            dialog.response(gtk::ResponseType::Reject);
            wait_for(|| jobs.is_idle());
            let summary = jobs.snapshots().pop().unwrap();
            assert_eq!((summary.skipped, summary.failed), (2, 1));
            fs::remove_file(&occupied).unwrap();
            fs::remove_file(target.join("two")).unwrap();
            jobs.retry_copy(id).unwrap();
            wait_for(|| jobs.is_idle());
            assert_eq!(jobs.snapshots().pop().unwrap().total, 1);
            assert!(!occupied.exists() && !target.join("two").exists());
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn local_cut_lifetime_and_desktop_formats() {
    crate::tests::in_private_trash_session(
        "transfer_ui::tests::local_cut_lifetime_and_desktop_formats",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let window = gtk::ApplicationWindow::new(&app);
            let list = gtk::ListView::default();
            window.set_child(Some(&list));
            let jobs = Jobs::default();
            let source = home.join("source");
            let target = home.join("target");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&target).unwrap();
            let name = "move #1";
            let from = source.join(name);
            let to = target.join(name);
            fs::write(&from, "source").unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(&source));
            list.set_model(Some(&directory.selection_model()));
            install(list.upcast_ref(), &directory, &jobs, |_| None);
            let clipboard = list.clipboard();

            wait_for(|| directory.is_ready() && directory.n_items() == 1);
            directory.selection_model().select_item(0, true);
            list.activate_action("transfer.cut", None).unwrap();
            let owner = clipboard.content().unwrap();
            desktop_formats(&clipboard, &owner, &gio::File::for_path(&from));
            directory.open(&gio::File::for_path(&target));
            wait_for(|| directory.is_ready());
            let paste = || list.activate_action("transfer.paste", None).unwrap();

            // A queued cut must stay on the clipboard even before cancellation.
            let block_queue = || {
                let (gate, wait) = mpsc::channel();
                let blocker = jobs
                    .enqueue_operation(
                        Operation::CopyTo(target.clone().into()),
                        [from.clone()],
                        move |_, _, _| {
                            let _ = wait.recv();
                            Ok(())
                        },
                    )
                    .unwrap();
                (gate, blocker)
            };
            let (gate, blocker) = block_queue();
            paste();
            wait_for(|| jobs.snapshots().len() == 2);
            assert_eq!(clipboard.content().as_ref(), Some(&owner));
            let queued = jobs.snapshots()[1].id;
            jobs.cancel(queued);
            gate.send(()).unwrap();
            wait_for(|| jobs.is_idle());
            assert!(jobs.snapshots()[1].cancelled);
            jobs.dismiss(blocker);
            jobs.dismiss(queued);
            assert_eq!(clipboard.content().as_ref(), Some(&owner));

            fs::write(&to, "collision").unwrap();
            paste();
            let dialog = conflict_dialog();
            let message = find(dialog.upcast_ref(), &|label: &gtk::Label| {
                label.is_selectable()
            })
            .expect("selectable source and destination details")
            .text();
            assert!(message.contains("6 bytes") && message.contains("9 bytes"));
            dialog.response(gtk::ResponseType::Reject);
            wait_for(|| {
                jobs.snapshots()
                    .first()
                    .is_some_and(|j| j.phase == Phase::Finished)
            });
            let failed = jobs.snapshots()[0].clone();
            assert_eq!((failed.skipped, failed.failed), (1, 0));
            assert_eq!(clipboard.content().as_ref(), Some(&owner));
            jobs.dismiss(failed.id);
            fs::remove_file(&to).unwrap();

            paste();
            wait_for(|| jobs.is_idle() && clipboard.content().is_none());
            assert!(!from.exists());
            assert_eq!(fs::read(&to).unwrap(), b"source");
            jobs.dismiss(jobs.snapshots()[0].id);

            // A completed job cannot consume a newer clipboard selection.
            fs::rename(&to, &from).unwrap();
            clipboard.set_content(Some(&owner)).unwrap();
            let (gate, _) = block_queue();
            paste();
            wait_for(|| jobs.snapshots().len() == 2);
            clipboard.set_text("new clipboard");
            let replacement = clipboard.content().unwrap();
            gate.send(()).unwrap();
            wait_for(|| jobs.is_idle());
            assert_eq!(fs::read(&to).unwrap(), b"source");
            assert_eq!(clipboard.content().as_ref(), Some(&replacement));
            if std::env::var("ODYSSEY_TEST_DOLPHIN").as_deref() == Ok("1") {
                dolphin_cut(&window, &clipboard, &to);
            }
            directory.stop();
            window.close();
        },
    );
}

// Opt in only with a private display. The test session supplies its own home,
// D-Bus and single-file directory. Read the real offer without moving anything.
fn dolphin_cut(
    window: &gtk::ApplicationWindow,
    clipboard: &gdk::Clipboard,
    path: &std::path::Path,
) {
    use std::process::{Child, Command};
    struct Peer(Child);
    impl Drop for Peer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    window.present();
    wait_for(|| window.is_active());
    let peer = Peer(
        Command::new("dolphin")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("QT_NO_XDG_DESKTOP_PORTAL", "1")
            .args(["--new-window", "--select"])
            .arg(path)
            .spawn()
            .unwrap(),
    );
    let name = format!("org.kde.dolphin-{}", peer.0.id());
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let trigger = |name_suffix: &str| {
        bus.call_sync(
            Some(&name),
            &format!("/dolphin/Dolphin_1/actions/edit_{name_suffix}"),
            "org.qtproject.Qt.QAction",
            "trigger",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1000,
            gio::Cancellable::NONE,
        )
    };
    // The D-Bus object appears before the file list is populated. The
    // compositor also requires the sender to have keyboard focus.
    wait_for(|| !window.is_active());
    wait_for(|| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        trigger("select_all").unwrap();
        trigger("cut").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let offered = Command::new("wl-paste")
            .arg("--list-types")
            .output()
            .unwrap();
        String::from_utf8_lossy(&offered.stdout)
            .lines()
            .any(|ty| ty == KDE_CUT)
    });
    window.present();
    wait_for(|| clipboard.formats().contain_mime_type(KDE_CUT));
    let (action, files) = glib::MainContext::default()
        .block_on(read_clipboard(clipboard))
        .unwrap();
    assert_eq!(action, Action::Move);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path().as_deref(), Some(path));
}

fn desktop_formats(clipboard: &gdk::Clipboard, owner: &gdk::ContentProvider, source: &gio::File) {
    let target = drop_target();
    assert_eq!(target.actions(), gdk::DragAction::COPY);
    let formats = target.formats().unwrap();
    assert!(formats.contain_mime_type(URIS));
    assert!(formats.contain_mime_type(COPIED));
    glib::MainContext::default().block_on(async {
        let (stream, _) = clipboard
            .read_future(&[KDE_CUT], glib::Priority::DEFAULT)
            .await
            .unwrap();
        let marker = stream
            .read_bytes_future(8, glib::Priority::DEFAULT)
            .await
            .unwrap();
        assert_eq!(marker.as_ref(), b"1");

        let uris = gdk::ContentProvider::for_bytes(
            URIS,
            &glib::Bytes::from_owned(format!("{}\r\n", source.uri())),
        );
        for (flag, action) in [(b"1", Action::Move), (b"0", Action::Copy)] {
            let offer = gdk::ContentProvider::new_union(&[
                uris.clone(),
                gdk::ContentProvider::for_bytes(KDE_CUT, &glib::Bytes::from_static(flag)),
            ]);
            clipboard.set_content(Some(&offer)).unwrap();
            let (actual, files) = read_clipboard(clipboard).await.unwrap();
            assert_eq!(actual, action);
            assert_eq!(files.len(), 1);
            assert!(files[0].equal(source));
        }
        for invalid in ["", "2", "10"] {
            let offer = gdk::ContentProvider::new_union(&[
                uris.clone(),
                gdk::ContentProvider::for_bytes(
                    KDE_CUT,
                    &glib::Bytes::from_static(invalid.as_bytes()),
                ),
            ]);
            clipboard.set_content(Some(&offer)).unwrap();
            assert!(read_clipboard(clipboard).await.is_err());
        }
        clipboard.set_content(Some(owner)).unwrap();
        // Newer GTK versions can exchange typed lists via URI serialization.
        if gtk::check_version(4, 6, 0).is_none() {
            let ty = glib::Type::from_name("GdkFileList").unwrap();
            assert!(formats.contains_type(ty));
            let value = clipboard
                .read_value_future(ty, glib::Priority::DEFAULT)
                .await
                .unwrap();
            clipboard
                .set_content(Some(&gdk::ContentProvider::for_value(&value)))
                .unwrap();
            let (action, files) = read_clipboard(clipboard).await.unwrap();
            assert_eq!(action, Action::Copy);
            assert_eq!(files.len(), 1);
            assert!(files[0].equal(source));
            clipboard.set_content(Some(owner)).unwrap();
        }
    });
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn paste_into_a_single_folder_preserves_current_folder_shortcuts() {
    crate::tests::in_private_trash_session(
        "transfer_ui::tests::paste_into_a_single_folder_preserves_current_folder_shortcuts",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let window = gtk::ApplicationWindow::new(&app);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let entry = gtk::Entry::new();
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_setup(|_, item| item.set_child(Some(&gtk::Label::new(Some("File")))));
            let list = gtk::ListView::new(None::<gtk::SelectionModel>, Some(factory));
            files.append(&entry);
            files.append(&list);
            content.append(&files);
            window.set_child(Some(&content));
            let source = home.join("sample");
            fs::write(&source, b"from clipboard").unwrap();
            let target = home.join("target");
            let child = target.join("child");
            fs::create_dir_all(&child).unwrap();
            std::os::unix::fs::symlink(&child, target.join("link")).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(&target));
            let selection = directory.selection_model();
            let jobs = Jobs::default();
            list.set_model(Some(&selection));
            install(list.upcast_ref(), &directory, &jobs, |_| None);
            shortcuts(&content, &list, &files);
            let duplicate = gio::SimpleAction::new("duplicate", None);
            let called = Rc::new(Cell::new(false));
            duplicate.connect_activate(glib::clone!(
                #[strong]
                called,
                move |_, _| called.set(true)
            ));
            let group = gio::SimpleActionGroup::new();
            group.add_action(&duplicate);
            files.insert_action_group("siblings", Some(&group));
            window.present();
            wait_for(|| directory.is_ready() && selection.n_items() == 2 && list.is_mapped());
            let keys = content
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .find_map(|c| c.downcast::<gtk::EventControllerKey>().ok())
                .unwrap();
            let ctrl = |key: gdk::Key| {
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&key, &0u32, &gdk::ModifierType::CONTROL_MASK],
                )
            };
            let uri = gio::File::for_path(&source).uri();
            let offer = gdk::ContentProvider::for_bytes(
                COPIED,
                &glib::Bytes::from_owned(format!("copy\n{uri}")),
            );
            list.clipboard().set_content(Some(&offer)).unwrap();
            let paste_into = || list.activate_action("transfer.paste-into", None).unwrap();
            let position = |name: &str| {
                directory
                    .find_child(std::path::Path::new(name))
                    .unwrap()
                    .1
                    .unwrap()
            };
            selection.select_all();
            paste_into();
            selection.select_item(position("link"), true);
            paste_into();
            selection.select_item(position("child"), true);
            assert!(entry.grab_focus());
            assert!(!ctrl(gdk::Key::d) && !ctrl(gdk::Key::v));
            assert!(!called.get());
            assert!(list.grab_focus());
            selection.select_item(position("child"), true);
            assert!(ctrl(gdk::Key::d) && called.get());
            paste_into();
            wait_for(|| jobs.is_idle() && child.join("sample").exists());
            assert_eq!(jobs.snapshots().len(), 1);
            assert!(!target.join("sample").exists());
            assert!(ctrl(gdk::Key::v));
            wait_for(|| jobs.is_idle() && target.join("sample").exists());
            assert_eq!(jobs.snapshots().len(), 2);
            assert_eq!(fs::read(child.join("sample")).unwrap(), b"from clipboard");
            assert_eq!(fs::read(target.join("sample")).unwrap(), b"from clipboard");
            assert!(
                directory
                    .file()
                    .unwrap()
                    .equal(&gio::File::for_path(target))
            );
            directory.stop();
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn queued_moves_reject_replaced_destinations_and_sources() {
    crate::tests::in_private_trash_session(
        "transfer_ui::tests::queued_moves_reject_replaced_destinations_and_sources",
        |home| {
            gtk::init().unwrap();
            let window = gtk::Window::new();
            let jobs = Jobs::default();
            let source = home.join("letter");
            let target = home.join("target");
            let unrelated = home.join("unrelated");
            fs::write(&source, b"original").unwrap();
            fs::create_dir(&target).unwrap();
            fs::create_dir(&unrelated).unwrap();
            let choose = || {
                glib::MainContext::default()
                    .block_on(chosen_folder(&window, &gio::File::for_path(&target)))
            };
            let guard = choose().unwrap();
            fs::rename(&target, home.join("saved")).unwrap();
            std::os::unix::fs::symlink(&unrelated, &target).unwrap();
            assert!(choose().is_none());
            jobs.enqueue_guarded_transfer([source.clone()], target.clone(), Action::Move, guard)
                .unwrap();
            wait_for(|| jobs.is_idle());
            assert_eq!(jobs.snapshots()[0].failed, 1);
            assert_eq!(fs::read(&source).unwrap(), b"original");
            assert!(!unrelated.join("letter").exists());

            fs::remove_file(&target).unwrap();
            fs::create_dir(&target).unwrap();
            let original =
                crate::transfer::EntryIdentity::from_meta(&fs::symlink_metadata(&source).unwrap());
            fs::rename(&source, home.join("old")).unwrap();
            fs::write(&source, b"replacement").unwrap();
            jobs.submit_moves(
                target.clone().into(),
                choose().unwrap(),
                std::iter::once((source.clone(), Some(original))),
            )
            .unwrap();
            wait_for(|| jobs.is_idle());
            assert_eq!(jobs.snapshots()[1].failed, 1);
            assert_eq!(fs::read(&source).unwrap(), b"replacement");
            assert!(!target.join("letter").exists());
        },
    );
}
