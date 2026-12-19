//! The Properties dialog holds an O_PATH descriptor for the item it describes.
//! Permission changes never reopen the selected row or follow a new pathname.
use std::{
    cell::Cell,
    fs::{self, File, Metadata, Permissions},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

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
struct Identity {
    device: u64,
    inode: u64,
    owner: u32,
    group: u32,
}

impl Identity {
    fn from_info(info: &gio::FileInfo) -> Option<Self> {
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

    fn check(self, metadata: &Metadata) -> io::Result<()> {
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
            metadata.mode() & 0o777,
        ))
    }

    fn apply(&self, initial: u32, requested: u32) -> io::Result<u32> {
        self.identity.check(&fs::symlink_metadata(&self.path)?)?;
        let metadata = self.handle.metadata()?;
        self.identity.check(&metadata)?;
        let current = metadata.mode() & 0o7777;
        // Preserve special bits and changes made elsewhere since opening.
        let changed = (initial ^ requested) & 0o777;
        let mode = (current & !changed) | (requested & changed);
        if mode != current {
            // Linux fchmod rejects O_PATH. Its procfs descriptor path also
            // works for an owned file with no read or write permission.
            let pinned = format!("/proc/self/fd/{}", self.handle.as_raw_fd());
            fs::set_permissions(pinned, Permissions::from_mode(mode))?;
            if self.handle.metadata()?.mode() & 0o7777 != mode {
                return Err(io::Error::other(
                    "Some permissions changed unexpectedly. Reopen Properties to review them.",
                ));
            }
        }
        Ok(mode & 0o777)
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

pub(super) fn install(grid: &gtk::Grid, row: i32, file: &gio::File, info: &gio::FileInfo) {
    let status = message("Reading permissions…");
    grid.attach(&status, 0, row, 2, 1);
    let (Some(path), Some(identity)) = (file.path(), Identity::from_info(info)) else {
        status.set_label("Cannot verify the identity of this item.");
        return;
    };
    let directory = info.file_type() == gio::FileType::Directory;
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
                    move |before, after| target.apply(before, after),
                    || {},
                );
            }
            Ok(Err(error)) => status.set_label(&format!("Could not read permissions. {error}")),
            Err(_) => status.set_label("Could not read permissions."),
        }
    });
}

pub(super) fn editor(
    grid: &gtk::Grid,
    row: i32,
    directory: bool,
    editable: bool,
    mode: u32,
    change: impl Fn(u32, u32) -> io::Result<u32> + Send + Sync + 'static,
    saved: impl Fn() + 'static,
) {
    let title = message("Permissions");
    title.add_css_class("heading");
    title.set_margin_top(8);
    grid.attach(&title, 0, row, 2, 1);
    let matrix = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(4)
        .sensitive(editable)
        .build();
    grid.attach(&matrix, 0, row + 1, 2, 1);
    let apply = gtk::Button::builder()
        .label("Apply Permissions")
        .halign(gtk::Align::End)
        .sensitive(false)
        .build();
    let baseline = Rc::new(Cell::new(mode));
    let requested = Rc::new(Cell::new(mode));
    let status = message("");
    let mut checks = Vec::new();
    for (y, class) in ["Owner", "Group", "Others"].into_iter().enumerate() {
        matrix.attach(&message(class), 0, y as i32, 1, 1);
        for (x, label) in ["Read", "Write", "Execute"].into_iter().enumerate() {
            let bit = 0o400 >> (3 * y + x);
            let check = gtk::CheckButton::builder()
                .label(label)
                .tooltip_text(format!("{class} {label}"))
                .active(mode & bit != 0)
                .build();
            check.connect_toggled(glib::clone!(
                #[weak]
                apply,
                #[strong]
                baseline,
                #[strong]
                requested,
                #[strong]
                status,
                move |check| {
                    status.set_label("");
                    let mode = requested.get() & !bit;
                    requested.set(if check.is_active() { mode | bit } else { mode });
                    apply.set_sensitive(requested.get() != baseline.get());
                }
            ));
            matrix.attach(&check, x as i32 + 1, y as i32, 1, 1);
            checks.push((check, bit));
        }
    }
    let explanation = if directory {
        "Execute allows entering this folder and reaching items by name. Read lists their names. Write and execute together allow adding or removing items."
    } else {
        "Execute allows running the file as a program. Only enable it for files you trust."
    };
    grid.attach(&message(explanation), 0, row + 2, 2, 1);
    if !editable {
        grid.attach(
            &message("Only the owner or an administrator can change these permissions."),
            0,
            row + 3,
            2,
            1,
        );
        return;
    }
    grid.attach(&status, 0, row + 3, 2, 1);
    grid.attach(&apply, 0, row + 4, 2, 1);
    let change = Arc::new(change);
    let saved = Rc::new(saved);
    apply.connect_clicked(move |button| {
        button.set_sensitive(false);
        matrix.set_sensitive(false);
        status.set_label("Applying permissions…");
        let change = change.clone();
        let saved = saved.clone();
        let before = baseline.get();
        let after = requested.get();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            button,
            #[strong]
            checks,
            #[strong]
            matrix,
            #[strong]
            baseline,
            #[strong]
            requested,
            #[strong]
            status,
            async move {
                let result = gio::spawn_blocking(move || change(before, after)).await;
                matrix.set_sensitive(true);
                match result {
                    Ok(Ok(mode)) => {
                        baseline.set(mode);
                        requested.set(mode);
                        for (check, bit) in checks {
                            check.set_active(mode & bit != 0);
                        }
                        status.set_label("Permissions saved.");
                        saved();
                    }
                    failure => {
                        let error = failure.ok().and_then(Result::err).map_or_else(
                            || "Reopen Properties and try again.".into(),
                            |e| e.to_string(),
                        );
                        status.set_label(&format!("Could not save permissions. {error}"));
                        button.set_sensitive(true);
                    }
                }
            }
        ));
    });
}

#[cfg(test)]
mod tests;
