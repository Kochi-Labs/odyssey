//! Read-only Linux file details, fetched only on explicit request.
mod acl;

use std::{
    ffi::OsStr,
    fmt::Write,
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
};

use gtk::{gio, glib, prelude::*};
use rustix::{
    fs::{getxattr, listxattr, major, minor},
    io::Errno,
};

use super::permissions::{self, Identity};

const MAX_NAMES: usize = 128;
const NAME_BYTES: usize = 32 * 1024;

fn problem(error: Errno) -> String {
    match error {
        Errno::NOTSUP => "Unsupported by this filesystem.\n".into(),
        Errno::RANGE | Errno::TOOBIG => "Too large to display.\n".into(),
        _ => format!("Unavailable. {}\n", io::Error::from(error)),
    }
}

fn names(bytes: &[u8]) -> String {
    let mut text = String::new();
    for (i, name) in bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        if i == MAX_NAMES {
            writeln!(text, "Showing only the first {MAX_NAMES} names.").unwrap();
            break;
        }
        writeln!(text, "{:?}", OsStr::from_bytes(name)).unwrap();
    }
    if text.is_empty() {
        text.push_str("No visible attributes.\n");
    }
    text
}

fn read_acl(pinned: &str, access_mode: Option<u32>) -> String {
    let key = if access_mode.is_some() {
        "system.posix_acl_access"
    } else {
        "system.posix_acl_default"
    };
    let mut data = [0; acl::LIMIT];
    match getxattr(pinned, key, &mut data[..]) {
        Ok(len) => {
            acl::describe(&data[..len]).unwrap_or_else(|| "Unrecognized POSIX ACL.\n".into())
        }
        Err(Errno::NODATA) => {
            access_mode.map_or_else(|| "No default ACL.\n".into(), acl::from_mode)
        }
        Err(e) => problem(e),
    }
}

fn snapshot(path: &Path, identity: Identity) -> io::Result<String> {
    let handle = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)?;
    let before = handle.metadata()?;
    identity.check(&before)?;
    // O_PATH avoids opening a replacement device or FIFO for reading. Linux
    // xattr syscalls reject O_PATH fds directly, so use their pinned procfs path.
    let pinned = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let mut text = format!(
        "Device  {}:{}\nInode  {}\nHard links  {}\nAllocated  {} bytes\nOwner UID  {}\nGroup GID  {}\nMode  {:04o}\n",
        major(before.dev()),
        minor(before.dev()),
        before.ino(),
        before.nlink(),
        before.blocks().saturating_mul(512),
        before.uid(),
        before.gid(),
        before.mode() & 0o7777
    );
    text.push_str("\nAccess ACL\n");
    text.push_str(&read_acl(&pinned, Some(before.mode())));
    if before.is_dir() {
        text.push_str("\nDefault ACL for new children\n");
        text.push_str(&read_acl(&pinned, None));
    }
    text.push_str("\nExtended attribute names\n");
    let mut bytes = vec![0; NAME_BYTES];
    match listxattr(pinned.as_str(), &mut bytes[..]) {
        Ok(len) => text.push_str(&names(&bytes[..len])),
        Err(e) => text.push_str(&problem(e)),
    }

    let after = fs::symlink_metadata(path)?;
    identity.check(&after)?;
    if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
        return Err(io::Error::other(
            "Attributes changed while reading. Refresh to try again.",
        ));
    }
    Ok(text)
}

pub(super) fn install(grid: &gtk::Grid, row: i32, file: &gio::File, info: &gio::FileInfo) -> i32 {
    if !permissions::supported(file, info) || info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
    {
        return row;
    }
    let (Some(path), Some(identity)) = (file.path(), Identity::from_info(info)) else {
        return row;
    };
    let show = gtk::Button::builder()
        .label("Show File Attributes")
        .tooltip_text(
            "Inspect disk usage, hard links, access control lists and extended attribute names",
        )
        .halign(gtk::Align::Start)
        .build();
    show.connect_clicked(move |button| {
        let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let dialog = gtk::Dialog::builder()
            .title("File Attributes")
            .transient_for(&parent)
            .destroy_with_parent(true)
            .modal(true)
            .default_width(460)
            .default_height(440)
            .build();
        let body = dialog.content_area();
        let title = gtk::Label::builder()
            .label(glib::filename_display_basename(&path))
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .margin_top(8)
            .margin_bottom(8)
            .css_classes(["heading"])
            .build();
        body.append(&title);
        let text = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::Char)
            .left_margin(12)
            .right_margin(12)
            .top_margin(8)
            .bottom_margin(8)
            .build();
        body.append(
            &gtk::ScrolledWindow::builder()
                .vexpand(true)
                .child(&text)
                .build(),
        );
        let refresh = gtk::Button::with_label("Refresh");
        let target = path.clone();
        let load = move |button: &gtk::Button| {
            button.set_sensitive(false);
            text.buffer().set_text("Reading file attributes…");
            let path = target.clone();
            let button = button.downgrade();
            let text = text.downgrade();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || snapshot(&path, identity)).await;
                let (Some(text), Some(button)) = (text.upgrade(), button.upgrade()) else {
                    return;
                };
                let message = match result {
                    Ok(Ok(summary)) => summary,
                    Ok(Err(error)) => format!("Could not read file attributes. {error}"),
                    Err(_) => "The file attributes worker stopped.".into(),
                };
                text.buffer().set_text(&message);
                text.scroll_to_iter(&mut text.buffer().start_iter(), 0., true, 0., 0.);
                button.set_sensitive(true);
            });
        };
        load(&refresh);
        refresh.connect_clicked(load);
        body.append(&refresh);
        dialog.add_button("Close", gtk::ResponseType::Close);
        dialog.connect_response(|dialog, _| dialog.close());
        dialog.present();
    });
    grid.attach(&show, 0, row, 2, 1);
    row + 1
}

#[cfg(test)]
mod tests;
