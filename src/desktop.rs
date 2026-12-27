//! Only explicit actions in this dialog can change desktop preferences.
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*};

mod service;
use service::{disable_service, install_service};

const DESKTOP_ID: &str = "io.github.kochi_labs.Odyssey.desktop";
const MIME: &str = "inode/directory";

fn read(path: &Path) -> io::Result<Option<String>> {
    let file = match fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    const LIMIT: u64 = 1024 * 1024;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular settings file."));
    }
    let mut data = String::new();
    if file.take(LIMIT).read_to_string(&mut data)? == LIMIT as usize || data.contains('\0') {
        return Err(io::Error::other("Invalid or oversized settings file."));
    }
    Ok(Some(data))
}

// Publish fully written files. Refuse to replace a file changed since we read it.
fn write(path: &Path, old: Option<&str>, new: &str) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(new.as_bytes())?;
    // The saved handler must reach disk before publishing its replacement.
    temp.as_file().sync_all()?;
    if old.is_none() {
        temp.persist_noclobber(path)?;
    } else if read(path)?.as_deref() == old {
        temp.persist(path)?;
    } else {
        return Err(io::Error::other(
            "Settings changed. Reopen Desktop Integration.",
        ));
    }
    fs::File::open(dir)?.sync_all()
}

#[derive(Clone, Copy, PartialEq)]
enum Preference {
    Folders,
    Xfce,
}

impl Preference {
    fn file(self) -> &'static str {
        match self {
            Self::Folders => "mimeapps.list",
            Self::Xfce => "xfce4/helpers.rc",
        }
    }

    fn backup(self, config: &Path) -> PathBuf {
        config.join(match self {
            Self::Folders => "odyssey/previous-folder-default",
            Self::Xfce => "odyssey/previous-xfce-helper",
        })
    }

    fn key(self) -> (&'static str, &'static str) {
        match self {
            Self::Folders => ("Default Applications", MIME),
            Self::Xfce => ("Helpers", "FileManager"),
        }
    }

    fn value(self) -> &'static str {
        match self {
            Self::Folders => DESKTOP_ID,
            Self::Xfce => "odyssey",
        }
    }

    fn selected(self, value: Option<&str>) -> bool {
        value.is_some_and(|s| {
            s == self.value() || (self == Self::Folders && s.strip_suffix(';') == Some(DESKTOP_ID))
        })
    }

    // Xfce stores its helper entries before any section header.
    fn prefix(self) -> &'static str {
        match self {
            Self::Folders => "",
            Self::Xfce => "[Helpers]\n",
        }
    }

    fn parse(self, source: &str) -> io::Result<(glib::KeyFile, Option<String>)> {
        let file = glib::KeyFile::new();
        let (group, key) = self.key();
        file.load_from_data(
            &format!("{}{source}", self.prefix()),
            glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS,
        )
        .map_err(|_| io::Error::other(format!("Cannot read {}.", self.file())))?;
        let current = file.value(group, key).ok().map(Into::into);
        Ok((file, current))
    }

    fn current(self, config: &Path) -> io::Result<Option<String>> {
        Ok(self
            .parse(&read(&config.join(self.file()))?.unwrap_or_default())?
            .1)
    }

    // Save only the one key we change. A later selection belongs to the user,
    // even when uninstalling Odyssey from another desktop environment.
    fn change(self, config: &Path, enable: bool) -> io::Result<()> {
        let path = config.join(self.file());
        let backup = self.backup(config);
        let saved = read(&backup)?;
        if !enable && saved.is_none() {
            return Ok(());
        }
        let original = read(&path)?;
        let (file, current) = self.parse(original.as_deref().unwrap_or_default())?;
        let (group, key) = self.key();
        if enable {
            if self.selected(current.as_deref()) {
                return Ok(());
            }
            write(
                &backup,
                saved.as_deref(),
                current.as_deref().unwrap_or_default(),
            )?;
            file.set_value(group, key, self.value());
        } else if !self.selected(current.as_deref()) {
            return fs::remove_file(backup);
        } else if let Some(old) = saved.filter(|s| !s.is_empty()) {
            if old.contains(['\n', '\r']) {
                return Err(io::Error::other("Invalid saved desktop preference."));
            }
            file.set_value(group, key, &old);
        } else {
            file.remove_key(group, key).map_err(io::Error::other)?;
        }
        let output = file.to_data();
        let body = output
            .strip_prefix(self.prefix())
            .ok_or_else(|| io::Error::other("Unexpected settings format."))?;
        write(&path, original.as_deref(), body)?;
        if !enable {
            fs::remove_file(backup)?;
        }
        Ok(())
    }
}

const FLATPAK_NOTE: &str = "Use your desktop’s preferred applications to select Odyssey. The native package can configure folder defaults and Show in Folder activation here.";

pub(crate) fn restore() -> Result<(), String> {
    if Path::new("/.flatpak-info").exists() {
        return Err(FLATPAK_NOTE.into());
    }
    let config = glib::user_config_dir();
    let mut errors = Vec::new();
    for pref in [Preference::Folders, Preference::Xfce] {
        if let Err(error) = pref.change(&config, false) {
            errors.push(format!("Could not restore {}: {error}", pref.file()));
        }
    }
    if let Err(error) = disable_service(&glib::user_data_dir()) {
        errors.push(format!(
            "Could not disable FileManager1 activation: {error}"
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn notification_path() -> PathBuf {
    glib::user_config_dir().join("odyssey/notifications-disabled")
}

pub(crate) fn notifications_enabled() -> bool {
    !notification_path().exists()
}

mod dialog;
pub(crate) use dialog::show;

#[cfg(test)]
mod tests;
