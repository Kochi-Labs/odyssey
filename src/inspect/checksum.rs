//! Read file contents only when Calculate is activated in Properties.
mod panel;
pub(super) use panel::install;

use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

use gtk::{gio, glib, prelude::*};

const REMOTE_ATTRIBUTES: &str = "standard::type,id::file,etag::value,access::can-read";
const CHANGED: &str = "The file changed. Calculate its SHA-256 again.";

#[derive(Clone)]
enum Target {
    Local {
        path: PathBuf,
        device: u64,
        inode: u64,
    },
    Remote {
        file: gio::File,
        selected_id: Option<String>,
    },
}

#[derive(PartialEq)]
enum Revision {
    Local {
        device: u64,
        inode: u64,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    },
    Remote {
        etag: String,
        id: Option<String>,
    },
}

impl Target {
    fn from_info(file: &gio::File, info: &gio::FileInfo) -> Option<Self> {
        if info.file_type() != gio::FileType::Regular || crate::read_denied(info) {
            return None;
        }
        if !file.is_native() {
            return Some(Self::Remote {
                file: file.clone(),
                selected_id: info.attribute_string("id::file").map(|id| id.to_string()),
            });
        }
        Some(Self::Local {
            path: file.path()?,
            device: u64::from(
                info.has_attribute("unix::device")
                    .then(|| info.attribute_uint32("unix::device"))?,
            ),
            inode: info
                .has_attribute("unix::inode")
                .then(|| info.attribute_uint64("unix::inode"))?,
        })
    }

    fn revision(&self, cancel: &gio::Cancellable) -> io::Result<Revision> {
        match self {
            Self::Local {
                path,
                device,
                inode,
            } => local_revision(&fs::symlink_metadata(path)?, *device, *inode),
            Self::Remote { file, selected_id } => {
                let info = file
                    .query_info(
                        REMOTE_ATTRIBUTES,
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        Some(cancel),
                    )
                    .map_err(io::Error::other)?;
                remote_revision(&info, selected_id.as_deref())
            }
        }
    }

    fn calculate(&self, cancel: &gio::Cancellable) -> io::Result<Digest> {
        cancel.set_error_if_cancelled().map_err(io::Error::other)?;
        let (revision, text) = match self {
            Self::Local {
                path,
                device,
                inode,
            } => {
                let mut file = File::options()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
                    .open(path)?;
                let before = file.metadata()?;
                let revision = local_revision(&before, *device, *inode)?;
                // Bound a growing file's work to its original extent. The final
                // revision check rejects truncation, growth and in-place edits.
                let mut input = (&mut file).take(before.len().saturating_add(1));
                let (text, bytes) = stream(cancel, |buf| input.read(buf))?;
                if bytes != before.len()
                    || local_revision(&file.metadata()?, *device, *inode)? != revision
                {
                    return Err(io::Error::other(CHANGED));
                }
                (revision, text)
            }
            Self::Remote { file, selected_id } => {
                let revision = self.revision(cancel)?;
                let input = file.read(Some(cancel)).map_err(io::Error::other)?;
                let opened = input
                    .query_info(REMOTE_ATTRIBUTES, Some(cancel))
                    .map_err(io::Error::other)?;
                if remote_revision(&opened, selected_id.as_deref())? != revision {
                    return Err(io::Error::other(CHANGED));
                }
                let (text, _) = stream(cancel, |buf| {
                    input.read(buf, Some(cancel)).map_err(io::Error::other)
                })?;
                (revision, text)
            }
        };
        let digest = Digest { text, revision };
        digest.check(self, cancel)?;
        Ok(digest)
    }
}

fn local_revision(meta: &Metadata, device: u64, inode: u64) -> io::Result<Revision> {
    if !meta.is_file() || meta.dev() != device || meta.ino() != inode {
        return Err(io::Error::other(
            "The selected item was replaced. Reopen Properties.",
        ));
    }
    Ok(Revision::Local {
        device,
        inode,
        size: meta.len(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

fn remote_revision(info: &gio::FileInfo, selected_id: Option<&str>) -> io::Result<Revision> {
    if crate::read_denied(info) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The server denied read access.",
        ));
    }
    if !info.has_attribute("standard::type") || info.file_type() != gio::FileType::Regular {
        return Err(io::Error::other(CHANGED));
    }
    let id = info.attribute_string("id::file").map(|v| v.to_string());
    if selected_id.is_some() && selected_id != id.as_deref() {
        return Err(io::Error::other(CHANGED));
    }
    let etag = info
        .attribute_string("etag::value")
        .filter(|v| !v.is_empty() && !v.starts_with("W/"))
        .ok_or_else(|| {
            io::Error::other(
                "This location does not provide a file version for checksum verification.",
            )
        })?;
    Ok(Revision::Remote {
        etag: etag.to_string(),
        id,
    })
}

fn stream(
    cancel: &gio::Cancellable,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<(String, u64)> {
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).expect("GLib supports SHA-256");
    let mut buf = [0; 64 * 1024];
    let mut total = 0;
    loop {
        cancel.set_error_if_cancelled().map_err(io::Error::other)?;
        let n = match read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hash.string().expect("SHA-256 produces a hex digest"), total))
}

struct Digest {
    text: String,
    revision: Revision,
}

impl Digest {
    fn check(&self, target: &Target, cancel: &gio::Cancellable) -> io::Result<()> {
        if self.revision != target.revision(cancel)? {
            return Err(io::Error::other(CHANGED));
        }
        Ok(())
    }

    fn compare(&self, expected: &str) -> &'static str {
        let expected = expected.trim();
        if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
            "Invalid SHA-256. Enter 64 hexadecimal digits."
        } else if self.text.eq_ignore_ascii_case(expected) {
            "SHA-256 matches."
        } else {
            "SHA-256 mismatch."
        }
    }
}

#[cfg(test)]
mod tests;
