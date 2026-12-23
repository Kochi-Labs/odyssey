use super::service::{service_contents, service_path};
use super::*;

#[test]
fn folder_restore_preserves_other_changes_and_previous_fallbacks() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("mimeapps.list");
    let original = "[Default Applications]\ninode/directory=other.desktop;fallback.desktop;\ntext/plain=editor.desktop;\n";
    fs::write(&path, original).unwrap();
    let pref = Preference::Folders;
    pref.change(root.path(), true).unwrap();
    pref.change(root.path(), true).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains(&format!("inode/directory={DESKTOP_ID}")));
    let normalized = saved.replace(DESKTOP_ID, &format!("{DESKTOP_ID};"));
    fs::write(&path, normalized.replace("editor.desktop", "later.desktop")).unwrap();
    pref.change(root.path(), false).unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        original.replace("editor.desktop", "later.desktop")
    );
}

#[test]
fn restore_keeps_manual_choices_and_removes_only_our_overrides() {
    let root = tempfile::tempdir().unwrap();
    for pref in [Preference::Folders, Preference::Xfce] {
        let path = root.path().join(pref.file());
        pref.change(root.path(), true).unwrap();
        pref.change(root.path(), false).unwrap();
        assert_eq!(pref.current(root.path()).unwrap(), None);
        pref.change(root.path(), true).unwrap();
        let later = fs::read_to_string(&path)
            .unwrap()
            .replace(pref.value(), "later");
        fs::write(&path, &later).unwrap();
        pref.change(root.path(), false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), later);
        let ours = later.replace("later", pref.value());
        fs::write(&path, &ours).unwrap();
        pref.change(root.path(), false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), ours);
    }
}

#[test]
fn activation_requires_an_install_and_never_clobbers_another_provider() {
    let root = tempfile::tempdir().unwrap();
    let exe = Path::new("/home/Name With Space/.local/bin/odyssey");
    let path = service_path(root.path());
    for invalid in [
        "odyssey",
        "/project/target/release/odyssey",
        "/bin/odyssey-test",
        "/unsafe\n/bin/odyssey",
    ] {
        assert!(service_contents(Path::new(invalid)).is_err());
    }
    install_service(root.path(), exe, true).unwrap_err();
    assert!(!path.exists());
    install_service(root.path(), exe, false).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .ends_with(" --file-manager1-service\n")
    );
    disable_service(root.path()).unwrap();
    assert!(!path.exists());
    fs::write(&path, "another manager").unwrap();
    install_service(root.path(), exe, false).unwrap_err();
    disable_service(root.path()).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "another manager");
    let alternate = path.with_file_name("dolphin.service");
    fs::rename(&path, &alternate).unwrap();
    fs::write(
        &alternate,
        "[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=/bin/another",
    )
    .unwrap();
    install_service(root.path(), exe, false).unwrap_err();
    assert!(!path.exists());
}

#[test]
fn xfce_prefers_the_file_manager_without_changing_other_helpers() {
    let root = tempfile::tempdir().unwrap();
    let pref = Preference::Xfce;
    let path = root.path().join(pref.file());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "WebBrowser=firefox\nFileManager=Thunar\nTerminalEmulator=xfce4-terminal\n";
    fs::write(&path, original).unwrap();
    pref.change(root.path(), true).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original.replace("Thunar", "odyssey")
    );
    pref.change(root.path(), false).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn dialog_and_restore_use_private_desktop_settings() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "desktop::tests::dialog_and_restore_use_private_desktop_settings",
        |_| {
            let data = glib::user_data_dir();
            let config = glib::user_config_dir();
            let apps = data.join("applications");
            fs::create_dir_all(&apps).unwrap();
            for (id, name) in [(DESKTOP_ID, "Odyssey"), ("previous.desktop", "Previous")] {
                fs::write(apps.join(id), format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/true %U\nMimeType=inode/directory;\n"
                )).unwrap();
            }
            fs::write(
                apps.join("mimeinfo.cache"),
                format!("[MIME Cache]\ninode/directory=previous.desktop;{DESKTOP_ID};\n"),
            )
            .unwrap();
            let original = "[Default Applications]\ninode/directory=previous.desktop;\n";
            let path = config.join("mimeapps.list");
            fs::write(&path, original).unwrap();

            gtk::init().unwrap();
            let parent = gtk::Window::new();
            parent.present();
            show(&parent);
            let dialog = gtk::Window::list_toplevels()
                .into_iter()
                .find_map(|w| {
                    w.downcast::<gtk::Dialog>()
                        .ok()
                        .filter(|d| d.title().as_deref() == Some("Desktop Integration"))
                })
                .unwrap();
            let button = |name: &str| {
                find(dialog.upcast_ref(), &|b: &gtk::Button| {
                    b.label().as_deref() == Some(name) && b.is_sensitive()
                })
            };
            let effective = || gio::AppInfo::default_for_type(MIME, false).and_then(|app| app.id());
            wait_for(|| button("Use Odyssey for Folders").is_some());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            assert!(!service_path(&data).exists());
            assert!(!service::active().unwrap());
            let notify = find(dialog.upcast_ref(), &|b: &gtk::CheckButton| {
                b.label().as_deref() == Some("Notify me about background file operations")
            })
            .unwrap();
            let scroll = find(dialog.upcast_ref(), &|_: &gtk::ScrolledWindow| true).unwrap();
            assert_eq!(scroll.hscrollbar_policy(), gtk::PolicyType::Never);
            assert!(notify.is_ancestor(&scroll));
            assert!(
                !dialog
                    .widget_for_response(gtk::ResponseType::Close)
                    .unwrap()
                    .is_ancestor(&scroll)
            );
            assert!(find(notify.upcast_ref(), &|l: &gtk::Label| l.wraps()).is_some());
            assert!(notify.is_active());
            notify.set_active(false);
            assert!(!notifications_enabled());
            notify.set_active(true);
            assert!(notifications_enabled());

            button("Use Odyssey for Folders").unwrap().emit_clicked();
            wait_for(|| {
                button("Restore Previous Default").is_some()
                    && effective().as_deref() == Some(DESKTOP_ID)
            });
            assert!(
                find(dialog.upcast_ref(), &|l: &gtk::Label| l.text()
                    == "Current folder handler: Odyssey.")
                .is_some()
            );
            button("Restore Previous Default").unwrap().emit_clicked();
            wait_for(|| {
                button("Use Odyssey for Folders").is_some()
                    && effective().as_deref() == Some("previous.desktop")
            });
            assert!(
                find(dialog.upcast_ref(), &|l: &gtk::Label| l.text()
                    == "Current folder handler: Previous.")
                .is_some()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            Preference::Folders.change(&config, true).unwrap();
            install_service(&data, Path::new("/opt/bin/odyssey"), false).unwrap();
            restore().unwrap();
            assert!(!service_path(&data).exists());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            dialog.close();
            parent.close();
        },
    );
}
