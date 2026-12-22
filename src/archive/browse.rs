//! Read-only archive inspection. Stream headers instead of building a ZIP
//! extraction index. TAR is sequential, so cap both the raw and decoded stream.
mod dialog;

use super::{Format, Transfer, extract, regular};
use crate::Directory;
use flate2::read::MultiGzDecoder;
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::{Action, Backend, Capabilities, Identity};
use std::{
    collections::BTreeMap,
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_ROWS: usize = 10_000;
const MAX_NAMES: usize = 2 * 1024 * 1024;
const TAR_BUDGET: u64 = 256 * 1024 * 1024;
const ZIP_BUDGET: u64 = 32 * 1024 * 1024;

fn archive_path(dir: &Directory, pos: u32) -> Option<PathBuf> {
    if !dir.capabilities().allows(Action::BrowseArchive)
        || !dir.is_regular_file_at(pos)
        || !dir.may_open(pos)
    {
        return None;
    }
    let path = dir.file_at(pos)?.path()?;
    Format::of(&path).ok()?;
    Some(path)
}

pub(crate) fn can_browse(dir: &Directory, pos: u32) -> bool {
    archive_path(dir, pos).is_some()
}

pub(super) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
) {
    let action = gio::SimpleAction::new("browse-archive", None);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        #[weak]
        directory,
        move |_, _| {
            let selection = directory.selection_model().selection();
            if selection.size() == 1
                && let Some(source) = archive_path(&directory, selection.minimum())
            {
                dialog::show(&window, source);
            }
        }
    ));
    actions.add_action(&action);
}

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
            return Err(io::Error::other("Archive exceeds the browsing read limit."));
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

// ZIP jumps between the central directory and local headers. Buffering
// below the limiter would read an unaccounted block after every seek.
fn zip_input(inner: impl Read + Seek, cancel: &AtomicBool) -> impl Read + Seek {
    Limited {
        inner,
        remaining: ZIP_BUDGET,
        cancel,
    }
}

#[derive(Default, Debug)]
struct Listing {
    entries: BTreeMap<PathBuf, Option<u64>>,
    total: u64,
    names: usize,
}

impl Listing {
    // The container can be writable while every entry in this view is read-only.
    const ACCESS: Capabilities = Backend::Archive.capabilities();

    fn add(&mut self, path: PathBuf, dir: bool, size: u64) -> io::Result<()> {
        if dir && size != 0 {
            return Err(io::Error::other(
                "An archive folder contains unexpected data.",
            ));
        }
        if self.entries.len() >= MAX_ROWS {
            return Err(io::Error::other("Browsing is limited to 10,000 entries."));
        }
        let len = path.as_os_str().len();
        if len > 4096 || len > MAX_NAMES - self.names {
            return Err(io::Error::other("Archive paths exceed the browsing limit."));
        }
        let std::collections::btree_map::Entry::Vacant(entry) = self.entries.entry(path) else {
            return Err(io::Error::other(
                "Duplicate archive entry names are unsupported.",
            ));
        };
        self.total = self
            .total
            .checked_add(size)
            .ok_or(io::ErrorKind::InvalidData)?;
        self.names += len;
        entry.insert((!dir).then_some(size));
        Ok(())
    }
}

fn scan(source: &Path, cancel: &AtomicBool) -> io::Result<Listing> {
    let mut transfer = Transfer {
        cancel,
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    transfer.checkpoint()?;
    let format = Format::of(source)?;
    let file = regular(source)?;
    let before = file.metadata()?;
    let mut listing = Listing::default();
    match format {
        Format::Zip => {
            // ZIP headers are compared with their local counterparts. No
            // payloads are inflated and no claim is made about their CRCs.
            let reader = zip_input(&file, cancel);
            let mut zip = zip::unstable::read::ZipIterable::try_new(reader, Default::default())?
                .enforce_header_consistency(true);
            if zip.len() > MAX_ROWS {
                return Err(io::Error::other("Browsing is limited to 10,000 entries."));
            }
            for entry in zip.files()? {
                transfer.checkpoint()?;
                let entry = entry?;
                let name = entry.name()?;
                let path = Path::new(name.as_ref());
                extract::check_zip_entry(path, &entry)?;
                listing.add(path.to_owned(), entry.is_dir(), entry.size())?;
            }
        }
        Format::Tar | Format::TarGz => {
            let input = BufReader::new(Limited {
                inner: &file,
                remaining: TAR_BUDGET,
                cancel,
            });
            let reader: Box<dyn Read + '_> = if format == Format::TarGz {
                Box::new(Limited {
                    inner: MultiGzDecoder::new(input),
                    remaining: TAR_BUDGET,
                    cancel,
                })
            } else {
                Box::new(input)
            };
            extract::visit_tar(
                reader,
                Path::new(""),
                &mut transfer,
                |path, dir, size, transfer, entry| {
                    listing.add(path, dir, size)?;
                    transfer.copy(entry, io::sink(), size)
                },
            )?;
        }
    }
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
