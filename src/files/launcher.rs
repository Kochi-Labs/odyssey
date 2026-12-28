//! Installed launchers supply application artwork, independently of media previews.
//! Read just Desktop Entry metadata. Never launch an app to discover its icon.
use std::{
    fs::File,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
};

use gtk::{gio, glib, prelude::*};

pub(super) const ICON: &str = "odyssey::launcher-icon";
const MAX_ENTRY: u64 = 256 * 1024;

pub(super) fn installed(folder: &Path) -> bool {
    static ROOTS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            std::iter::once(glib::user_data_dir())
                .chain(glib::system_data_dirs())
                .chain([PathBuf::from("/usr/share")])
                .map(|dir| dir.join("applications"))
                .collect()
        })
        .iter()
        .any(|root| folder.starts_with(root))
}

pub(super) fn candidate(info: &gio::FileInfo, file: &gio::File) -> bool {
    file.is_native()
        && info.file_type() == gio::FileType::Regular
        && !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
        && !crate::read_denied(info)
        && file.path().is_some_and(|path| {
            path.extension().is_some_and(|ext| ext == "desktop")
                && path.parent().is_some_and(installed)
        })
}

fn read_icon(path: &Path) -> Option<String> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_ENTRY {
        return None;
    }
    let mut data = String::new();
    file.take(MAX_ENTRY + 1).read_to_string(&mut data).ok()?;
    if data.len() as u64 > MAX_ENTRY || data.contains('\0') {
        return None;
    }
    let entry = glib::KeyFile::new();
    entry.load_from_data(&data, glib::KeyFileFlags::NONE).ok()?;
    if entry.string("Desktop Entry", "Type").ok()? != "Application" {
        return None;
    }
    let value = entry.string("Desktop Entry", "Icon").ok()?;
    let icon = value.trim();
    if icon.is_empty() || icon.chars().any(char::is_control) {
        return None;
    }
    if icon.contains('/') {
        let path = Path::new(icon);
        if !path.is_absolute()
            || !path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 8 << 20)
        {
            return None;
        }
    }
    Some(icon.to_owned())
}

// The model replaces FileInfo on a monitored change. Reuse the icon description
// for that revision only, so GTK can resolve theme and scale on each bind.
pub(super) fn cached(info: &gio::FileInfo) -> Option<gio::Icon> {
    info.attribute_object(ICON).and_downcast::<gio::Icon>()
}

pub(super) async fn resolve(info: &gio::FileInfo, file: &gio::File) -> Option<gio::Icon> {
    if let Some(icon) = cached(info) {
        return Some(icon);
    }
    let path = file.path()?;
    let value = gio::spawn_blocking(move || read_icon(&path)).await.ok()??;
    let icon: gio::Icon = if value.starts_with('/') {
        gio::FileIcon::new(&gio::File::for_path(value)).upcast()
    } else {
        let theme = gtk::IconTheme::for_display(&gtk::gdk::Display::default()?);
        let mut name = value.as_str();
        if !theme.has_icon(name) {
            let (stem, ext) = name.rsplit_once('.')?;
            if !matches!(ext, "png" | "svg" | "xpm") || !theme.has_icon(stem) {
                return None;
            }
            name = stem;
        }
        gio::ThemedIcon::new(name).upcast()
    };
    info.set_attribute_object(ICON, &icon);
    Some(icon)
}

pub(super) fn request(
    info: &gio::FileInfo,
    file: &gio::File,
    image: &gtk::Image,
) -> gio::Cancellable {
    thread_local! { static READS: Rc<super::LocalReads> = Rc::default(); }
    let cancel = gio::Cancellable::new();
    let token = cancel.clone();
    let image = image.downgrade();
    let info = info.clone();
    let file = file.clone();
    READS.with(|reads| {
        reads.submit(cancel.clone(), async move {
            if let Some(icon) = resolve(&info, &file).await
                && !token.is_cancelled()
                && let Some(image) = image.upgrade()
            {
                image.set_from_gicon(&icon);
            }
        })
    });
    cancel
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn reads_only_the_application_icon() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.desktop");
        let entry = |icon: &str| {
            fs::write(&file, format!("[Desktop Entry]\nType=Application\nExec=unused\nIcon={icon}\n[Desktop Action Edit]\nIcon=other\n")).unwrap();
            read_icon(&file)
        };
        assert_eq!(
            entry("org.example.Test").as_deref(),
            Some("org.example.Test")
        );
        let icon = dir.path().join("tést icon.png");
        fs::write(&icon, b"example").unwrap();
        assert_eq!(entry(icon.to_str().unwrap()).as_deref(), icon.to_str());
        for invalid in ["", "../icon.svg", "https://example.org/icon.png", "/"] {
            assert_eq!(entry(invalid), None);
        }
    }

    #[test]
    fn ignores_uninstalled_invalid_and_oversized_launchers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!installed(dir.path()));
        assert!(installed(&glib::user_data_dir().join("applications")));
        assert!(!installed(
            &glib::user_data_dir().join("applications-other")
        ));
        let file = dir.path().join("test.desktop");
        for data in [
            "[Desktop Entry]\nType=Application",
            "[Desktop Entry]\nType=Link\nIcon=folder",
            "invalid",
        ] {
            fs::write(&file, data).unwrap();
            assert_eq!(read_icon(&file), None);
        }
        fs::write(&file, "[Desktop Entry]\nType=Application\nIcon=folder\n#").unwrap();
        let link = dir.path().join("link.desktop");
        symlink(&file, &link).unwrap();
        assert_eq!(read_icon(&link), None);
        File::options()
            .append(true)
            .open(&file)
            .unwrap()
            .set_len(MAX_ENTRY + 1)
            .unwrap();
        assert_eq!(read_icon(&file), None);
    }
}
