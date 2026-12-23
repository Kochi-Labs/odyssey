#[cfg(feature = "terminal-panel")]
pub(crate) mod panel;

use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

fn local_path(folder: &gio::File) -> Option<PathBuf> {
    folder
        .path()
        .filter(|p| folder.is_native() && folder.has_uri_scheme("file") && p.is_absolute())
}

// Never guess from the installed emulators. An unavailable explicit choice
// must also go back to the user instead of silently starting another program.
fn program(
    preferred: Option<&OsStr>,
    find: impl Fn(&OsStr) -> Option<PathBuf>,
    configured: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(name) = preferred {
        return find(name);
    }
    find(OsStr::new("xdg-terminal-exec"))
        .or_else(configured)
        .or_else(|| find(OsStr::new("x-terminal-emulator")))
}

// Some desktops write an XDG preference without installing the launcher.
// Accept only a direct terminal executable here. The desktop helper owns
// action IDs, arguments and field codes, never pass them to a shell.
fn configured_terminal() -> Option<PathBuf> {
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let config = glib::user_config_dir();
    configured_in(&config, &desktops, |id| {
        let app = glib::KeyFile::new();
        app.load_from_data_dirs(Path::new("applications").join(id), glib::KeyFileFlags::NONE)
            .ok()?;
        desktop_executable(&app)
    })
}

fn desktop_executable(app: &glib::KeyFile) -> Option<PathBuf> {
    let group = "Desktop Entry";
    if app.string(group, "Type").ok()? != "Application"
        || app.boolean(group, "Hidden").unwrap_or(false)
        || app.boolean(group, "Terminal").unwrap_or(false)
        || !app
            .string(group, "Categories")
            .ok()?
            .split(';')
            .any(|name| name == "TerminalEmulator")
    {
        return None;
    }
    let command = app.string(group, "Exec").ok()?;
    let argv = glib::shell_parse_argv(command.as_str()).ok()?;
    let [program] = argv.as_slice() else {
        return None;
    };
    if !Path::new(program).is_absolute() && program.as_encoded_bytes().contains(&b'/') {
        return None;
    }
    executable(program)
}

fn configured_in(
    config: &Path,
    desktops: &str,
    resolve: impl Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    use std::{fs::File, io::Read, os::unix::fs::OpenOptionsExt};
    let names = desktops
        .split(':')
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
        .map(|s| format!("{}-xdg-terminals.list", s.to_ascii_lowercase()))
        .chain(std::iter::once("xdg-terminals.list".to_owned()));
    for name in names {
        let Ok(file) = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(config.join(name))
        else {
            continue;
        };
        if !file.metadata().ok()?.is_file() {
            continue;
        }
        let mut list = String::new();
        if file.take(65537).read_to_string(&mut list).ok()? > 65536 {
            continue;
        }
        for id in list.lines().map(str::trim) {
            if id.is_empty() || id.starts_with('#') {
                continue;
            }
            if !id.ends_with(".desktop")
                || id.starts_with(['-', '+', '/'])
                || id.contains(['/', '\0'])
            {
                return None;
            }
            if let Some(path) = resolve(id) {
                return Some(path);
            }
        }
    }
    None
}

fn executable(name: &OsStr) -> Option<PathBuf> {
    // Anchor relative paths before changing to the selected folder.
    let path = std::path::absolute(glib::find_program_in_path(name)?).ok()?;
    path.is_file().then_some(path)
}

async fn choose(parent: &gtk::Window, configured: bool) -> Option<gio::File> {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text(tr("Choose a Terminal"))
        .secondary_text(if configured {
            tr("The executable named by TERMINAL is unavailable. Choose a trusted terminal for this launch.")
        } else {
            tr("No default terminal was found. Choose a trusted terminal for this launch or set TERMINAL to its executable.")
        })
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&tr("Choose Executable…"), gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let answer = dialog.run_future().await;
    dialog.close();
    if answer != gtk::ResponseType::Accept || !parent.is_visible() {
        return None;
    }

    let chooser = gtk::FileChooserNative::new(
        Some(&tr("Choose a Terminal Executable")),
        Some(parent),
        gtk::FileChooserAction::Open,
        Some(&tr("Open")),
        Some(&tr("Cancel")),
    );
    chooser.set_modal(true);
    let _ = chooser.set_current_folder(Some(&gio::File::for_path("/usr/bin")));
    let answer = chooser.run_future().await;
    let file = chooser.file();
    chooser.destroy();
    if answer != gtk::ResponseType::Accept || !parent.is_visible() {
        return None;
    }
    file
}

fn launch(path: &Path, executable: &Path) -> Result<gio::Subprocess, glib::Error> {
    #[cfg(test)]
    crate::tests::scroll::TERMINAL.hit();
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
    launcher.set_cwd(path);
    launcher.setenv("PWD", path.as_os_str(), true);
    launcher.spawn(&[executable.as_os_str()])
}

async fn start(
    parent: &gtk::Window,
    folder: &gio::File,
    preferred: Option<&OsStr>,
) -> Result<Option<gio::Subprocess>, String> {
    let path = local_path(folder)
        .ok_or_else(|| tr("Open in Terminal requires a local folder.").to_string())?;
    let preferred = preferred.filter(|name| !name.is_empty());
    let program = match program(preferred, executable, configured_terminal) {
        Some(program) => program,
        None => {
            let Some(selected) = choose(parent, preferred.is_some()).await else {
                return Ok(None);
            };
            local_path(&selected)
                .and_then(|path| executable(path.as_os_str()))
                .ok_or_else(|| tr("Choose a local executable file.").to_string())?
        }
    };
    launch(&path, &program)
        .map(Some)
        .map_err(|error| error.to_string())
}

pub(super) fn open(list: &gtk::Widget, folder: &gio::File) {
    let Some(window) = list.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let folder = folder.clone();
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        let child = {
            let Some(parent) = window.upgrade().filter(|w| w.is_visible()) else {
                return;
            };
            start(&parent, &folder, std::env::var_os("TERMINAL").as_deref()).await
        };

        let message = match child {
            Ok(Some(process)) => match process.wait_check_future().await {
                Ok(()) => return,
                Err(error) => format!("{} {error}", tr("The terminal exited with an error.")),
            },
            Ok(None) => return,
            Err(error) => error,
        };
        if let Some(window) = window.upgrade().filter(|w| w.is_visible()) {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .destroy_with_parent(true)
                .modal(true)
                .text(tr("Terminal unavailable"))
                .secondary_text(message)
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
    });
}

#[cfg(test)]
mod tests;
