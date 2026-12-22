//! Read-only archive inspection. Stream headers instead of building a ZIP
//! extraction index. TAR is sequential, so cap both the raw and decoded stream.
mod actions;
#[cfg(test)]
mod benchmark;
mod dialog;
mod index;

pub(in crate::archive) use index::Index;
use index::{Builder, MAX_ROWS};

pub(crate) use actions::{can_browse, install};

use super::{Format, Transfer, extract, regular};
#[cfg(test)]
use crate::Directory;

#[cfg(test)]
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::{Action, Backend, Capabilities, Identity};
use std::{
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const TAR_BUDGET: u64 = 256 * 1024 * 1024;
// Entries are read-only. Editing a draft separately replaces the enclosing file.
const MEMBER_ACCESS: Capabilities = Backend::Archive.capabilities();
const STREAM_LIMIT: u64 = 1 << 40;
struct Controlled<'a, R> {
    inner: Limited<'a, R>,
    check: &'a dyn Fn(u64) -> io::Result<()>,
}
impl<R: Read> Read for Controlled<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (self.check)(self.inner.remaining)?;
        self.inner.read(buf)
    }
}
const ZIP_BUDGET: u64 = 32 * 1024 * 1024;

// A hard error (not EOF or Interrupted) prevents truncated input from being
// accepted as a complete stream, and keeps read_exact from retrying forever.
struct Limited<'a, R> {
    inner: R,
    remaining: u64,
    cancel: &'a AtomicBool,
}

impl<R> Limited<'_, R> {
    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Archive scan cancelled."));
        }
        Ok(())
    }
}

impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let len = self.remaining.min(buf.len() as u64) as usize;
        if len == 0 && !buf.is_empty() {
            // Probe once for EOF at the exact boundary. Never feed an
            // extra byte to the decoder or turn a truncated stream into EOF.
            return match self.inner.read(&mut [0])? {
                0 => Ok(0),
                _ => Err(io::Error::other("Archive exceeds the browsing read limit.")),
            };
        }
        let n = self.inner.read(&mut buf[..len])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

impl<R: Seek> Seek for Limited<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.check()?;
        self.inner.seek(pos)
    }
}

// ZIP central and local headers alternate. Keep the cursor in userspace so
// random access needs one pread per read and no seek syscall.
struct Positioned<'a> {
    file: &'a std::fs::File,
    position: u64,
    len: u64,
}
impl Read for Positioned<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::os::unix::fs::FileExt;
        let n = self.file.read_at(buf, self.position)?;
        self.position += n as u64;
        Ok(n)
    }
}
impl Seek for Positioned<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

// ZIP jumps between the central directory and local headers. Buffering
// below the limiter would read an unaccounted block after every seek.
fn zip_input(inner: impl Read + Seek, cancel: &AtomicBool) -> impl Read + Seek {
    Limited {
        inner,
        remaining: ZIP_BUDGET,
        cancel,
    }
}

#[cfg(test)]
fn scan(source: &Path, cancel: &AtomicBool) -> io::Result<Index> {
    scan_progress(source, cancel, |_| Ok(()))
}

#[cfg(test)]
pub(in crate::archive) fn scan_progress(
    source: &Path,
    cancel: &AtomicBool,
    progress: impl FnMut(&Index) -> io::Result<()>,
) -> io::Result<Index> {
    scan_session(source, cancel, None, None, progress)
}

fn scan_session(
    source: &Path,
    cancel: &AtomicBool,
    password: Option<&str>,
    checkpoint: Option<&dyn Fn(bool) -> io::Result<()>>,
    mut progress: impl FnMut(&Index) -> io::Result<()>,
) -> io::Result<Index> {
    let mut transfer = Transfer {
        creation: None,
        reviewed: None,
        cancel,
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    transfer.checkpoint()?;
    let format = Format::of(source)?;
    let file = regular(source)?;
    let before = file.metadata()?;
    let mut listing = Builder::new(cancel);
    let mut report_at = 1;
    let mut report = |index: &Index| -> io::Result<()> {
        if index.len() >= report_at {
            progress(index)?;
            report_at = (index.len() / 1024 + 1) * 1024;
        }
        Ok(())
    };
    match format {
        Format::Rar => {
            super::rar::list(&file, password, cancel, |path, dir, size| {
                listing.add(path, dir, size)?;
                report(&listing.index)
            })?;
        }
        Format::Seven => {
            listing.protected = true;
            super::seven::list(source, &file, password, cancel, |path, dir, size| {
                listing.add(path, dir, size)?;
                report(&listing.index)
            })?;
        }
        Format::Zip => {
            // ZIP headers are compared with their local counterparts. No
            // payloads are inflated and no claim is made about their CRCs.
            let reader = zip_input(
                Positioned {
                    file: &file,
                    position: 0,
                    len: before.len(),
                },
                cancel,
            );
            let mut zip = zip::unstable::read::ZipIterable::try_new(reader, Default::default())?
                .enforce_header_consistency(true);
            if zip.len() > MAX_ROWS {
                return Err(io::Error::other(
                    "Browsing is limited to 200,000 entries including folders.",
                ));
            }
            for entry in zip.files()? {
                transfer.checkpoint()?;
                let entry = entry?;
                let name = entry.name()?;
                let path = Path::new(name.as_ref());
                extract::check_zip_entry(path, &entry)?;
                listing.protected |= entry.encrypted();
                listing.add(path, entry.is_dir(), entry.size())?;
                report(&listing.index)?;
            }
        }
        Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst => {
            // Pause once for consent before spending more than the normal
            // browsing budget on either side of a sequential decoder.
            let confirmed = std::cell::Cell::new(false);
            let stream = |remaining: u64| -> io::Result<()> {
                if let Some(check) = checkpoint {
                    let ask = remaining <= STREAM_LIMIT - TAR_BUDGET && !confirmed.replace(true);
                    check(ask)?;
                }
                Ok(())
            };
            let budget = if checkpoint.is_some() {
                STREAM_LIMIT
            } else {
                TAR_BUDGET
            };
            let input = BufReader::new(Controlled {
                check: &stream,
                inner: Limited {
                    inner: &file,
                    remaining: budget,
                    cancel,
                },
            });
            let reader = Controlled {
                check: &stream,
                inner: Limited {
                    inner: super::codec::decode(format, input)?,
                    remaining: budget,
                    cancel,
                },
            };
            extract::visit_tar(
                reader,
                Path::new(""),
                &mut transfer,
                |path, dir, size, transfer, entry| {
                    listing.add(&path, dir, size)?;
                    report(&listing.index)?;
                    transfer.copy(entry, io::sink(), size)
                },
            )?;
        }
    }
    transfer.checkpoint()?;
    let listing = listing.finish();
    transfer.checkpoint()?;
    let unchanged = |after: std::fs::Metadata| {
        after.is_file()
            && Identity::native(&after) == Identity::native(&before)
            && after.len() == before.len()
            && after.ctime() == before.ctime()
            && after.ctime_nsec() == before.ctime_nsec()
    };
    if !unchanged(file.metadata()?) || !unchanged(source.symlink_metadata()?) {
        return Err(io::Error::other(
            "Archive changed while reading. Open it again.",
        ));
    }
    Ok(listing)
}

#[cfg(test)]
mod tests;
