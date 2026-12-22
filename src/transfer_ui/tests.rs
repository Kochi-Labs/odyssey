use super::*;
use crate::{
    jobs::{Operation, Phase},
    tests::wait_for,
};
use std::{fs, sync::mpsc};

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
            wait_for(|| {
                jobs.snapshots()
                    .first()
                    .is_some_and(|j| j.phase == Phase::Finished)
            });
            let failed = jobs.snapshots()[0].clone();
            assert_eq!(failed.failed, 1);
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
