use super::*;
use std::{
    ffi::OsStr,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
};

fn fixture(root: &Path) -> PathBuf {
    let dir = root.join("odyssey");
    fs::create_dir_all(&dir).unwrap();
    for path in [root, &dir] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = dir.join("actions.conf");
    fs::write(&file, "").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    file
}

#[test]
fn accepts_only_trusted_bounded_settings_and_absolute_programs() {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let load = || config::load(root.path());
    assert!(load().unwrap().is_empty());
    let file = fixture(root.path());
    for bad in [
        "[Missing]",
        "[Relative]\nProgram=editor",
        "[Duplicate]\nProgram=/bin/true\nProgram=/bin/false",
        "[Control]\nProgram=/bin/true\nArg=bad\0value",
        "[Script]\nCommand=foo",
        &"#".repeat(65537),
    ] {
        fs::write(&file, bad).unwrap();
        assert!(load().is_err());
    }
    fs::write(&file, "[Example]\nProgram=/usr/bin/true").unwrap();
    assert_eq!(load().unwrap().len(), 1);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o620)).unwrap();
    assert!(load().is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let target = root.path().join("target");
    fs::rename(&file, &target).unwrap();
    symlink(target, &file).unwrap();
    assert!(load().is_err());
    let dir = root.path().join("odyssey");
    fs::rename(&dir, root.path().join("old")).unwrap();
    symlink("old", &dir).unwrap();
    assert!(load().is_err());
}

#[test]
fn selected_paths_stay_literal_and_replacements_stop_the_action() {
    let root = tempfile::tempdir().unwrap();
    let file = fixture(root.path());
    let args = "--name=two words; $PATH";
    fs::write(
        file,
        format!("[Example]\nProgram=/opt/Test Tool\nArg={args}"),
    )
    .unwrap();
    let items = config::load(root.path()).unwrap();
    let action = &items[0];
    let path = root.path().join(OsStr::from_bytes(b"--odd\n; $(text)\xff"));
    fs::write(&path, "old").unwrap();
    let targets = [Target::read(path.clone()).unwrap()];
    let cmd = command(action, &targets).unwrap();
    assert_eq!(cmd.get_program(), "/opt/Test Tool");
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [OsStr::new(args), path.as_os_str()]
    );
    let old = root.path().join("old");
    fs::rename(&path, &old).unwrap();
    fs::write(&path, "old").unwrap();
    assert!(command(action, &targets).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&old, &path).unwrap();
    assert!(command(action, &targets).is_err());
    assert!(Target::read(path).is_err());
    assert!(Target::read(root.path().to_owned()).is_ok());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn menu_reviews_literal_arguments_and_requires_confirmation() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "custom_actions::tests::menu_reviews_literal_arguments_and_requires_confirmation",
        |home| {
            gtk::init().unwrap();
            let marker = home.join("marker");
            let config = fixture(&glib::user_config_dir());
            fs::write(
                config,
                format!(
                    "[First]\nProgram=/usr/bin/true\n[Second]\nProgram=/usr/bin/touch\nArg={}",
                    marker.display()
                ),
            )
            .unwrap();
            let folder = home.join("folder");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("a b"), "").unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(folder));
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let window = gtk::Window::builder().child(&list).build();
            window.present();
            wait_for(|| list.is_mapped() && directory.n_items() == 1);
            let open = || {
                let actions = gio::SimpleActionGroup::new();
                let menu = gio::Menu::new();
                offer(
                    &actions,
                    &menu,
                    list.upcast_ref(),
                    &directory,
                    &gtk::Bitset::new_range(0, 1),
                );
                assert_eq!(menu.n_items(), 1);
                actions.activate_action("custom-actions", None);
                let dialog = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                        .find(|d| d.is_visible() && d.title().as_deref() == Some("Custom Actions"))
                };
                wait_for(|| dialog().is_some());
                let dialog = dialog().unwrap();
                let dropdown = find(dialog.upcast_ref(), &|_: &gtk::DropDown| true).unwrap();
                let buffer = find(dialog.upcast_ref(), &|_: &gtk::TextView| true)
                    .unwrap()
                    .buffer();
                assert!(
                    buffer
                        .text(&buffer.start_iter(), &buffer.end_iter(), false)
                        .contains("/usr/bin/true")
                );
                dropdown.set_selected(1);
                let review = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                assert!(
                    review.contains("/usr/bin/touch")
                        && review.contains("marker")
                        && review.contains("a b")
                );
                assert!(!marker.exists());
                dialog
            };
            let dialog = open();
            dialog.response(gtk::ResponseType::Cancel);
            wait_for(|| !dialog.is_visible());
            open().response(gtk::ResponseType::Accept);
            wait_for(|| marker.exists());
            window.close();
        },
    );
}
