use super::*;
use std::{
    fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
};

#[test]
fn terminal_receives_only_the_exact_working_directory() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-terminal-XXXXXX")).unwrap();
    let folder = root.join(OsStr::from_bytes(
        b"two words \n; ' $HOME $(echo text) [*] \xff",
    ));
    fs::create_dir(&folder).unwrap();
    let terminal = root.join("my 'test' terminal");
    fs::write(
        &terminal,
        "#!/bin/sh\n[ \"$#\" = 0 ] || exit 42\npwd -P > received\n",
    )
    .unwrap();
    fs::set_permissions(&terminal, fs::Permissions::from_mode(0o700)).unwrap();
    let file = gio::File::for_path(&folder);
    let selected = program(Some(terminal.as_os_str()), executable, || unreachable!()).unwrap();
    launch(&local_path(&file).unwrap(), &selected)
        .unwrap()
        .wait_check(gio::Cancellable::NONE)
        .unwrap();
    let result = fs::read(folder.join("received")).unwrap();
    assert_eq!(
        result.strip_suffix(b"\n").unwrap(),
        folder.canonicalize().unwrap().as_os_str().as_bytes()
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn explicit_terminal_never_falls_through_or_parses_a_command() {
    let find = |name: &OsStr| match name.to_str()? {
        "konsole" | "xdg-terminal-exec" => Some(Path::new("/usr/bin").join(name)),
        _ => None,
    };
    assert_eq!(
        program(Some(OsStr::new("konsole")), find, || unreachable!()).as_deref(),
        Some(Path::new("/usr/bin/konsole"))
    );
    for value in ["missing", "konsole --new-tab", "konsole ; echo unsafe"] {
        assert_eq!(
            program(Some(OsStr::new(value)), find, || unreachable!()),
            None
        );
    }
}

#[test]
fn only_desktop_helpers_can_be_selected_automatically() {
    assert_eq!(
        program(None, |name| Some(name.into()), || unreachable!()),
        Some(PathBuf::from("xdg-terminal-exec"))
    );
    assert_eq!(
        program(
            None,
            |name| (name != "xdg-terminal-exec").then(|| name.into()),
            || None
        ),
        Some(PathBuf::from("x-terminal-emulator"))
    );
    assert_eq!(program(None, |_| None, || None), None);
    assert_eq!(
        program(
            None,
            |name| {
                assert!(name == "xdg-terminal-exec" || name == "x-terminal-emulator");
                None
            },
            || None
        ),
        None
    );
}

#[test]
fn desktop_preference_precedes_generic_list_and_system_alternative() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path();
    fs::write(
        config.join("xdg-terminals.list"),
        "org.example.Terminal.desktop\n",
    )
    .unwrap();
    fs::write(
        config.join("hyprland-xdg-terminals.list"),
        "# Preferred\nmissing.desktop\nkitty.desktop\n",
    )
    .unwrap();
    let resolve = |id: &str| match id {
        "org.example.Terminal.desktop" => Some(PathBuf::from("/bin/other")),
        "kitty.desktop" => Some(PathBuf::from("/bin/kitty")),
        _ => None,
    };
    let fallback = |name: &OsStr| (name == "x-terminal-emulator").then(|| name.into());
    assert_eq!(
        program(None, fallback, || configured_in(
            config, "Hyprland", resolve
        )),
        Some("/bin/kitty".into())
    );
    assert_eq!(
        configured_in(config, "GNOME", resolve),
        Some("/bin/other".into())
    );
    for invalid in [
        "../evil.desktop",
        "run me",
        "kitty.desktop:action",
        "-kitty.desktop",
    ] {
        fs::write(config.join("xdg-terminals.list"), invalid).unwrap();
        assert!(configured_in(config, "../Hyprland", |_| panic!("unexpected lookup")).is_none());
    }
}

#[test]
fn terminal_requires_a_local_folder_and_an_executable_file() {
    for uri in [
        "trash:///",
        "recent:///",
        "smb://server/share/",
        "sftp://host/tmp",
        "ssh://host/tmp",
    ] {
        assert_eq!(local_path(&gio::File::for_uri(uri)), None);
    }
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("not executable");
    fs::write(&file, b"").unwrap();
    assert_eq!(executable(file.as_os_str()), None);
    assert_eq!(executable(directory.path().as_os_str()), None);
}

#[test]
#[ignore = "requires GTK and private D-Bus"]
fn missing_override_offers_a_cancellable_choice() {
    use crate::tests::{in_private_trash_session, wait_for};
    use std::{cell::RefCell, rc::Rc};

    in_private_trash_session(
        "terminal::tests::missing_override_offers_a_cancellable_choice",
        |home| {
            gtk::init().unwrap();
            let parent = gtk::Window::new();
            parent.present();
            let done = Rc::new(RefCell::new(None));
            let result = done.clone();
            let window = parent.clone();
            let folder = gio::File::for_path(home);
            let missing = home.join("missing terminal");
            glib::spawn_future_local(async move {
                let child = start(&window, &folder, Some(missing.as_os_str())).await;
                *result.borrow_mut() = Some(child);
            });
            let prompt = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                    .find(|d| {
                        d.is_mapped() && d.widget_for_response(gtk::ResponseType::Accept).is_some()
                    })
            };
            wait_for(|| prompt().is_some());
            prompt().unwrap().response(gtk::ResponseType::Cancel);
            wait_for(|| done.borrow().is_some());
            assert!(done.borrow_mut().take().unwrap().unwrap().is_none());
            parent.close();
        },
    );
}

#[test]
fn desktop_file_must_name_a_direct_terminal() {
    let resolve = |categories: &str, exec: &str| {
        let app = glib::KeyFile::new();
        app.set_string("Desktop Entry", "Type", "Application");
        app.set_string("Desktop Entry", "Categories", categories);
        app.set_string("Desktop Entry", "Exec", exec);
        desktop_executable(&app)
    };
    assert_eq!(
        resolve("System;TerminalEmulator;", "/bin/true"),
        Some("/bin/true".into())
    );
    assert!(resolve("Utility;", "/bin/true").is_none());
    for command in ["sh -c whoami", "true %U", "./true", "echo && true"] {
        assert!(resolve("TerminalEmulator;", command).is_none());
    }
}
