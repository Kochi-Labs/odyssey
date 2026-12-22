//! The Properties dialog holds an O_PATH descriptor for the item it describes.
//! Permission changes never reopen the selected row or follow a new pathname.
use std::{
    fs::{self, File, Metadata, Permissions},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::PathBuf,
};

use crate::{jobs::Jobs, undo::PermissionEdit};
use gtk::{gio, glib, prelude::*};

pub(super) const ATTRIBUTES: &str =
    "owner::user,owner::group,unix::uid,unix::gid,unix::device,unix::inode";

pub(super) fn supported(file: &gio::File, info: &gio::FileInfo) -> bool {
    file.is_native()
        && matches!(
            info.file_type(),
            gio::FileType::Regular | gio::FileType::Directory
        )
}

pub(super) fn ownership(info: &gio::FileInfo) -> [(&'static str, String); 2] {
    let name = |attribute: &str, id: &str| {
        info.attribute_string(attribute)
            .map(|s| s.to_string())
            .or_else(|| {
                info.has_attribute(id)
                    .then(|| info.attribute_uint32(id).to_string())
            })
            .unwrap_or_else(|| "Unavailable".into())
    };
    [
        ("Owner", name("owner::user", "unix::uid")),
        ("Group", name("owner::group", "unix::gid")),
    ]
}

#[derive(Clone, Copy)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
    owner: u32,
    group: u32,
}

impl Identity {
    pub(super) fn from_info(info: &gio::FileInfo) -> Option<Self> {
        ["unix::device", "unix::inode", "unix::uid", "unix::gid"]
            .iter()
            .all(|name| info.has_attribute(name))
            .then(|| Self {
                device: u64::from(info.attribute_uint32("unix::device")),
                inode: info.attribute_uint64("unix::inode"),
                owner: info.attribute_uint32("unix::uid"),
                group: info.attribute_uint32("unix::gid"),
            })
    }

    pub(super) fn check(self, metadata: &Metadata) -> io::Result<()> {
        if (metadata.is_file() || metadata.is_dir())
            && self.device == metadata.dev()
            && self.inode == metadata.ino()
            && self.owner == metadata.uid()
            && self.group == metadata.gid()
        {
            return Ok(());
        }
        Err(io::Error::other(
            "The item or its ownership changed. Reopen Properties.",
        ))
    }

    fn editable(self) -> bool {
        // SAFETY: geteuid has no preconditions. The kernel makes the final
        // authorization decision, including on read-only filesystems.
        let user = unsafe { libc::geteuid() };
        user == self.owner || user == 0
    }
}

struct Target {
    path: PathBuf,
    identity: Identity,
    handle: File,
}

pub(super) struct Saved {
    pub(super) mode: u32,
    pub(super) reversible: bool,
}

#[derive(Debug)]
pub(super) enum ApplyError {
    Retry(io::Error),
    Stale,
    Unverified,
}

impl Target {
    fn open(path: PathBuf, identity: Identity) -> io::Result<(Self, u32)> {
        let handle = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&path)?;
        let metadata = handle.metadata()?;
        identity.check(&metadata)?;
        Ok((
            Self {
                path,
                identity,
                handle,
            },
            metadata.mode() & 0o7777,
        ))
    }

    fn verified_mode(&self) -> io::Result<u32> {
        self.identity.check(&fs::symlink_metadata(&self.path)?)?;
        let metadata = self.handle.metadata()?;
        self.identity.check(&metadata)?;
        Ok(metadata.mode() & 0o7777)
    }

    fn apply_recorded(&self, jobs: &Jobs, before: u32, after: u32) -> Result<Saved, ApplyError> {
        let edit = PermissionEdit::prepare(&self.path, &self.handle, before, after);
        let mode = self.apply(before, after)?;
        let receipt = edit.and_then(|edit| edit.finish(&self.path));
        let reversible = receipt.is_some();
        if let Some(batch) = receipt {
            jobs.remember(batch);
        }
        Ok(Saved { mode, reversible })
    }

    fn apply(&self, initial: u32, requested: u32) -> Result<u32, ApplyError> {
        // An exact octal edit must match what the user reviewed, including
        // the special bits that cannot be edited here.
        if !self.identity.editable()
            || requested & !0o777 != initial & 0o7000
            || self.verified_mode().ok() != Some(initial)
        {
            return Err(ApplyError::Stale);
        }
        if requested != initial {
            // Linux fchmod rejects O_PATH. Its procfs descriptor path also
            // works for an owned file with no read or write permission.
            let pinned = format!("/proc/self/fd/{}", self.handle.as_raw_fd());
            let result = fs::set_permissions(pinned, Permissions::from_mode(requested));
            match (result, self.verified_mode()) {
                (Ok(()), Ok(mode)) if mode == requested => {}
                (Err(error), Ok(mode)) if mode == initial => return Err(ApplyError::Retry(error)),
                _ => return Err(ApplyError::Unverified),
            }
        }
        Ok(requested)
    }
}

fn message(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(48)
        .build()
}

pub(super) fn install(
    grid: &gtk::Grid,
    row: i32,
    file: &gio::File,
    info: &gio::FileInfo,
    jobs: &Jobs,
) {
    let status = message("Reading permissions…");
    grid.attach(&status, 0, row, 2, 1);
    let (Some(path), Some(identity)) = (file.path(), Identity::from_info(info)) else {
        status.set_label("Cannot verify the identity of this item.");
        return;
    };
    let directory = info.file_type() == gio::FileType::Directory;
    let jobs = jobs.clone();
    let grid = grid.downgrade();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || Target::open(path, identity)).await;
        let Some(grid) = grid.upgrade() else { return };
        match result {
            Ok(Ok((target, mode))) => {
                grid.remove(&status);
                editor(
                    &grid,
                    row,
                    directory,
                    target.identity.editable(),
                    mode,
                    move |before, after| target.apply_recorded(&jobs, before, after),
                    || {},
                );
            }
            Ok(Err(error)) => status.set_label(&format!("Could not read permissions. {error}")),
            Err(_) => status.set_label("Could not read permissions."),
        }
    });
}

mod editor;
pub(super) use editor::editor;

#[cfg(test)]
mod tests;
