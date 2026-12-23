//! Remote modes are opt-in per backend. GIO has no conditional chmod, so
//! revalidate immediately before the no-follow write and verify its result.
use std::io;

use gtk::{gio, glib, prelude::*};

use super::permissions::{ApplyError, Saved};
use crate::Directory;

pub(super) const ATTRIBUTES: &str = "standard::type,standard::is-symlink,id::file,etag::value,access::can-read,access::can-write,owner::user,owner::group,unix::uid,unix::gid,unix::mode";
const FLAGS: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;

#[derive(Clone, Debug, PartialEq)]
struct Target {
    id: String,
    directory: bool,
    ownership: [(&'static str, String); 2],
    uid: Option<u32>,
    gid: Option<u32>,
    etag: Option<String>,
    mode: u32,
}

impl Target {
    fn from_info(info: &gio::FileInfo) -> Option<Self> {
        if !info.boolean("access::can-write") {
            return None;
        }
        Self::snapshot(info)
    }

    fn snapshot(info: &gio::FileInfo) -> Option<Self> {
        let number = |key| info.has_attribute(key).then(|| info.attribute_uint32(key));
        let mode = number("unix::mode")? & 0o7777;
        let id = info.attribute_string("id::file")?;
        if id.is_empty()
            || info.boolean("standard::is-symlink")
            || !matches!(info.file_type(), gio::FileType::Regular | gio::FileType::Directory)
            // Do not clear or reapply special bits remotely.
            || mode > 0o777
        {
            return None;
        }
        Some(Self {
            id: id.to_string(),
            directory: info.file_type() == gio::FileType::Directory,
            ownership: super::permissions::ownership(info),
            uid: number("unix::uid"),
            gid: number("unix::gid"),
            etag: info.attribute_string("etag::value").map(|s| s.to_string()),
            mode,
        })
    }

    fn apply(
        &self,
        file: &gio::File,
        requested: u32,
        cancel: &gio::Cancellable,
    ) -> Result<u32, ApplyError> {
        if requested > 0o777 || !supported(file, cancel) {
            return Err(ApplyError::Retry(io::Error::other(
                "The server does not allow this change.",
            )));
        }
        let query = || file.query_info(ATTRIBUTES, FLAGS, Some(cancel)).ok();
        let current = query().as_ref().and_then(Self::from_info);
        if current.as_ref() != Some(self) {
            return Err(ApplyError::Stale);
        }
        file.set_attribute_uint32("unix::mode", requested, FLAGS, Some(cancel))
            .map_err(|_| ApplyError::Unverified)?;
        // The write may change the etag or revoke our write access, but it
        // must not change the identity, type or ownership of the item.
        if !query()
            .as_ref()
            .and_then(Self::snapshot)
            .is_some_and(|saved| {
                saved.id == self.id
                    && saved.directory == self.directory
                    && saved.uid == self.uid
                    && saved.gid == self.gid
                    && saved.ownership == self.ownership
                    && saved.mode == requested
            })
        {
            return Err(ApplyError::Unverified);
        }
        Ok(requested)
    }
}

fn supported(file: &gio::File, cancel: &gio::Cancellable) -> bool {
    file.query_settable_attributes(Some(cancel))
        .ok()
        .and_then(|list| list.lookup("unix::mode"))
        .is_some_and(|attr| attr.type_() == gio::FileAttributeType::Uint32)
        && file
            .query_filesystem_info("filesystem::readonly", Some(cancel))
            .is_ok_and(|info| !info.boolean("filesystem::readonly"))
}

pub(super) fn install(
    grid: &gtk::Grid,
    row: i32,
    file: &gio::File,
    info: &gio::FileInfo,
    directory: &Directory,
    request: &gio::Cancellable,
    jobs: &crate::jobs::Jobs,
) {
    let Some(target) = Target::from_info(info) else {
        return;
    };
    let grid = grid.downgrade();
    let directory = directory.downgrade();
    let file = file.clone();
    let request = request.clone();
    let jobs = jobs.clone();
    glib::spawn_future_local(async move {
        let worker = file.clone();
        let cancel = request.clone();
        if !matches!(
            gio::spawn_blocking(move || supported(&worker, &cancel)).await,
            Ok(true)
        ) || request.is_cancelled()
        {
            return;
        }
        let Some(view) = grid.upgrade() else { return };
        let worker = file.clone();
        let cancel = request.clone();
        super::permissions::editor(
            &view,
            row,
            target.directory,
            true,
            target.mode,
            move |_, after| {
                target.apply(&worker, after, &cancel).map(|mode| Saved {
                    mode,
                    reversible: false,
                })
            },
            move || {
                let (Some(grid), Some(directory)) = (grid.upgrade(), directory.upgrade()) else {
                    return;
                };
                if directory
                    .file()
                    .is_some_and(|folder| file.has_parent(Some(&folder)))
                {
                    directory.refresh();
                }
                super::load_properties(&grid, &directory, &file, &request, &jobs);
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn no_editor_for_unknown_identity_links_special_modes_or_read_only_items() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_attribute_uint32("unix::mode", 0o100644);
        info.set_attribute_boolean("access::can-write", true);
        assert!(Target::from_info(&info).is_none());
        info.set_attribute_string("id::file", "remote-1");
        assert_eq!(Target::from_info(&info).unwrap().mode, 0o644);
        info.set_is_symlink(true);
        assert!(Target::from_info(&info).is_none());
        info.set_is_symlink(false);
        info.set_attribute_uint32("unix::mode", 0o4644);
        assert!(Target::from_info(&info).is_none());
        info.set_attribute_uint32("unix::mode", 0o644);
        info.set_attribute_boolean("access::can-write", false);
        assert!(Target::from_info(&info).is_none());
    }

    #[test]
    fn gio_mode_changes_revalidate_and_preserve_concurrent_edits() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let file = gio::File::for_path(temp.path());
        let cancel = gio::Cancellable::new();
        let read = || file.query_info(ATTRIBUTES, FLAGS, Some(&cancel)).unwrap();
        let original = Target::from_info(&read()).unwrap();
        assert_eq!(original.apply(&file, 0o640, &cancel).unwrap(), 0o640);
        let current = Target::from_info(&read()).unwrap();
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .unwrap();
        assert!(matches!(
            current.apply(&file, 0o644, &cancel),
            Err(ApplyError::Stale)
        ));
        assert_eq!(read().attribute_uint32("unix::mode") & 0o7777, 0o600);
        cancel.cancel();
        assert!(original.apply(&file, 0o644, &cancel).is_err());
    }

    #[test]
    fn gio_mode_edit_rejects_replacement_and_symlink_with_matching_mode() {
        use std::{fs, os::unix::fs::symlink};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("item");
        let original = root.path().join("original");
        let file = gio::File::for_path(&path);
        let cancel = gio::Cancellable::new();
        let create = || {
            fs::write(&path, []).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        create();
        let info = file.query_info(ATTRIBUTES, FLAGS, Some(&cancel)).unwrap();
        let target = Target::from_info(&info).unwrap();
        fs::rename(&path, &original).unwrap();
        create();
        assert!(target.apply(&file, 0o644, &cancel).is_err());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        fs::remove_file(&path).unwrap();
        symlink(&original, &path).unwrap();
        assert!(target.apply(&file, 0o644, &cancel).is_err());
        assert_eq!(
            fs::metadata(&original).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }
}
