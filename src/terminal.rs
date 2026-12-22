#[cfg(feature = "terminal-panel")]
pub(crate) mod panel;

use std::{ffi::OsStr, path::PathBuf};

use gtk::{gio, glib, prelude::*};

fn program(
    preferred: Option<&OsStr>,
    find: impl Fn(&OsStr) -> Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(name) = preferred.filter(|name| !name.is_empty()) {
        return find(name).ok_or_else(|| {
            format!(
                "TERMINAL must name an installed executable. Could not find {}.",
                name.to_string_lossy()
            )
        });
    }
    [
        "xdg-terminal-exec",
        "x-terminal-emulator",
        "kgx",
        "gnome-terminal",
        "konsole",
        "xfce4-terminal",
        "mate-terminal",
        "alacritty",
        "kitty",
        "xterm",
    ]
    .into_iter()
    .find_map(|name| find(OsStr::new(name)))
    .ok_or_else(|| {
        "No terminal was found. Install a terminal or set TERMINAL to its executable.".into()
    })
}

fn launch(folder: &gio::File, preferred: Option<&OsStr>) -> Result<gio::Subprocess, String> {
    #[cfg(test)]
    crate::tests::scroll::TERMINAL.hit();
    let Some(path) = folder.path().filter(|_| folder.is_native()) else {
        return Err("Open in Terminal requires a local folder. Virtual locations such as Trash have no local working directory.".into());
    };
    // Resolve the executable before changing directory. Neither the selection
    // nor the configured program is interpreted as shell command text.
    let executable = program(preferred, |name| glib::find_program_in_path(name))?;
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
    launcher.set_cwd(&path);
    launcher.setenv("PWD", path.as_os_str(), true);
    launcher
        .spawn(&[executable.as_os_str()])
        .map_err(|error| error.to_string())
}

pub(super) fn open(list: &gtk::Widget, folder: &gio::File) {
    let Some(window) = list.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let window = window.downgrade();
    let child = launch(folder, std::env::var_os("TERMINAL").as_deref());
    glib::spawn_future_local(async move {
        let message = match child {
            Ok(process) => match process.wait_check_future().await {
                Ok(()) => return,
                Err(error) => format!("The terminal exited with an error. {error}"),
            },
            Err(error) => error,
        };
        if let Some(window) = window.upgrade().filter(|w| w.is_visible()) {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .destroy_with_parent(true)
                .modal(true)
                .text("Terminal unavailable")
                .secondary_text(message)
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    };

    #[test]
    fn terminal_receives_only_the_exact_working_directory() {
        let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-terminal-XXXXXX")).unwrap();
        let folder = root.join(OsStr::from_bytes(
            b"two words ; ' $HOME $(echo text) [*] \xff",
        ));
        fs::create_dir(&folder).unwrap();
        let terminal = root.join("test terminal");
        fs::write(
            &terminal,
            "#!/bin/sh\n[ \"$#\" = 0 ] || exit 42\npwd -P > received\n",
        )
        .unwrap();
        fs::set_permissions(&terminal, fs::Permissions::from_mode(0o700)).unwrap();
        let file = gio::File::for_path(&folder);
        launch(&file, Some(terminal.as_os_str()))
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
    fn terminal_resolution_prefers_desktop_and_reports_missing_or_virtual_locations() {
        assert_eq!(
            program(None, |name| Some(name.into())).unwrap(),
            PathBuf::from("xdg-terminal-exec")
        );
        assert!(program(None, |_| None).unwrap_err().contains("No terminal"));
        assert!(
            program(Some(OsStr::new("missing")), |_| None)
                .unwrap_err()
                .contains("TERMINAL")
        );
        let virtual_folder = gio::File::for_uri("trash:///");
        assert!(
            launch(&virtual_folder, Some(OsStr::new("missing")))
                .unwrap_err()
                .contains("local folder")
        );
    }
}
