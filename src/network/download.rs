//! Resume only a single regular download with a known size and revision.
//! The private directory lives on the destination filesystem. The journal
//! records its identity and a digest of only the fully written prefix.
use super::{
    Item, Journal,
    copy::{self, error},
    journal::owns,
};
use crate::transfer::{Stage, staged::Staged};
use gtk::{gio, glib, prelude::*};
use std::{
    fmt,
    fs::{self, File},
    io::{Read, Seek, Write},
    os::{
        fd::IntoRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, glib::Error>;
const INVALID: &str = "Saved download or destination changed. Discard and select the source again.";

#[derive(Clone)]
pub(super) struct Checkpoint {
    target: PathBuf,
    id: String,
    identity: [u64; 4],
    pub offset: u64,
    digest: String,
}

impl fmt::Display for Checkpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [dev, parent, stage, file] = self.identity;
        write!(
            f,
            "download-v1 {} {dev} {parent} {stage} {file} {} {}",
            self.id, self.offset, self.digest
        )
    }
}

impl Checkpoint {
    pub fn parse(line: &str, target: PathBuf) -> Option<Self> {
        let mut fields = line.split(' ');
        if fields.next()? != "download-v1" {
            return None;
        }
        let id = fields.next()?;
        let mut identity = [0; 4];
        for value in &mut identity {
            *value = fields.next()?.parse().ok()?;
        }
        let offset = fields.next()?.parse().ok()?;
        let digest = fields.next()?;
        (glib::uuid_string_is_valid(id)
            && offset <= i64::MAX as u64
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
            && fields.next().is_none())
        .then(|| Self {
            target,
            id: id.into(),
            identity,
            offset,
            digest: digest.into(),
        })
    }

    pub fn discard(&self) {
        // Never remove a replacement, a link or an unrelated directory tree.
        if let Some(dir) = self.target.parent()
            && let Ok((_parent, mut stage, base, path)) = Stage::download(dir, Some(&self.id))
            && identity(&base, &path) == Some(self.identity)
        {
            let _ = fs::remove_file(path);
            stage.remove_if_empty();
        }
    }

    fn save(&mut self, journal: &Journal, item: &Item, hash: &glib::Checksum) -> Result<()> {
        self.digest = hash.clone().string().unwrap();
        journal
            .save(item, Some(self))
            .map_err(|_| error("Cannot save private recovery information."))
    }
}

fn identity(base: &Path, path: &Path) -> Option<[u64; 4]> {
    let parent = fs::metadata(base).ok()?;
    let stage = fs::metadata(path.parent()?).ok()?;
    let file = fs::symlink_metadata(path).ok()?;
    (file.is_file()
        && file.nlink() == 1
        && file.mode() & 0o077 == 0
        && file.uid() == stage.uid()
        && parent.dev() == stage.dev()
        && file.dev() == stage.dev())
    .then(|| [parent.dev(), parent.ino(), stage.ino(), file.ino()])
}

// A process killed between checkpoints may leave an unverified tail.
// Hash locally with the batch buffer, stopping exactly at the saved offset.
fn verify(
    file: &mut File,
    saved: &Checkpoint,
    hash: &mut glib::Checksum,
    buffer: &mut [u8],
    cancel: &gio::Cancellable,
) -> Result<()> {
    let mut left = saved.offset;
    while left > 0 {
        cancel.set_error_if_cancelled()?;
        let count = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..count])
            .map_err(|_| error(INVALID))?;
        hash.update(&buffer[..count]);
        left -= count as u64;
    }
    if hash.clone().string().as_ref() != Some(&saved.digest) {
        return Err(error(INVALID));
    }
    Ok(())
}

// SFTP and SMB can derive opaque tags from timestamps. Only HTTP defines
// a quoted, non-weak entity tag as a byte-for-byte validator.
fn strong_revision(source: &gio::File, meta: &gio::FileInfo) -> bool {
    (source.has_uri_scheme("dav") || source.has_uri_scheme("davs"))
        && meta.attribute_string("etag::value").is_some_and(|tag| {
            tag.len() > 2
                && tag.starts_with('"')
                && tag.ends_with('"')
                && tag.as_bytes()[1..tag.len() - 1]
                    .iter()
                    .all(|&b| b != b'"' && b > b' ' && b != 0x7f)
        })
}

fn checked_seek(result: Result<()>, position: i64, wanted: i64) -> Result<bool> {
    match result {
        Ok(()) if position == wanted => Ok(true),
        Ok(()) => Err(error("Server did not seek to the saved offset.")),
        Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => Ok(false),
        Err(e) => Err(e),
    }
}

fn resume(
    input: &mut gio::FileInputStream,
    source: &gio::File,
    meta: &gio::FileInfo,
    saved: &Checkpoint,
    buffer: &mut [u8],
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(i64, i64, usize),
) -> Result<()> {
    let offset = saved.offset as i64;
    if strong_revision(source, meta) && input.can_seek() {
        let result = input.seek(offset, glib::SeekType::Set, Some(cancel));
        if checked_seek(result, input.tell(), offset)? {
            progress(offset, meta.size(), 0);
            return Ok(());
        }
        // A failed seek leaves the stream position unspecified.
        *input = source.read(Some(cancel))?;
    }

    // A same-length rewrite can retain the previous timestamp. Verify the
    // entire prefix from the same stream that will supply the suffix. Count
    // this traffic, keeping the file position fixed until new data arrives.
    let mut remote = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
    let mut left = saved.offset;
    while left > 0 {
        cancel.set_error_if_cancelled()?;
        let count = left.min(buffer.len() as u64) as usize;
        let n = input.read(&mut buffer[..count], Some(cancel))?;
        if n == 0 {
            return Err(error("Source shortened during recovery. Select it again."));
        }
        remote.update(&buffer[..n]);
        left -= n as u64;
        progress(offset, meta.size(), n);
    }
    if remote.string().as_ref() != Some(&saved.digest) {
        return Err(error(
            "Source contents changed. Discard and select the source again.",
        ));
    }
    Ok(())
}

pub(super) fn close_output(output: File) -> Result<()> {
    // SAFETY: into_raw_fd transfers the only owned descriptor. Linux
    // releases it even if close reports a delayed write error.
    if unsafe { libc::close(output.into_raw_fd()) } != 0 {
        return Err(error("Could not finish writing the private download."));
    }
    Ok(())
}

pub(super) fn transfer(
    item: &Item,
    meta: &gio::FileInfo,
    journal: &Journal,
    buffer: &mut Vec<u8>,
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(i64, i64, usize),
) -> Result<()> {
    let target = item.target.path().unwrap();
    let total = meta.size() as u64;
    let saved = journal.checkpoint();
    let (parent, mut stage, base, path) = Stage::download(
        target.parent().unwrap(),
        saved.as_ref().map(|d| d.id.as_str()),
    )
    .map_err(|_| error("Cannot open the private download folder."))?;
    super::copy::check_reviewed_parent(item, &parent)?;
    if let Some(d) = &saved
        && (d.target != target || d.offset > total || identity(&base, &path) != Some(d.identity))
    {
        return Err(error(INVALID));
    }
    let mut output = File::options()
        .read(true)
        .write(true)
        .create_new(saved.is_none())
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(|_| error("Cannot open the private download file."))?;
    if !owns(&output, &path) {
        return Err(error(INVALID));
    }
    // The server's prefix check can run for minutes. An edit to the
    // verified local prefix in that interval invalidates its digest, even
    // if the length and inode are unchanged. Reuse the two metadata reads
    // already required for recovery. A fresh download needs no snapshot.
    let original = if let Some(d) = &saved {
        let meta = output.metadata().map_err(|_| error(INVALID))?;
        if meta.ino() != d.identity[3] || meta.dev() != d.identity[0] || meta.len() > total {
            return Err(error(INVALID));
        }
        Some(meta)
    } else {
        None
    };
    copy::prepare_buffer(buffer, meta.size());
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
    let mut checkpoint = if let Some(d) = saved {
        verify(&mut output, &d, &mut hash, buffer, cancel)?;
        d
    } else {
        let mut d = Checkpoint {
            target: target.clone(),
            id: stage.id().into(),
            identity: identity(&base, &path).ok_or_else(|| error(INVALID))?,
            offset: 0,
            digest: String::new(),
        };
        if let Err(e) = d.save(journal, item, &hash) {
            // There is no checkpoint to own this new, still empty prefix.
            if output.metadata().is_ok_and(|m| m.len() == 0) && owns(&output, &path) {
                let _ = fs::remove_file(&path);
            }
            return Err(e);
        }
        stage.retain();
        d
    };
    let saved_offset = checkpoint.offset;
    let mut committed = saved_offset;
    let mut final_check_failed = false;
    let result = (|| {
        // A stop between the last write and publication needs no further
        // GET with a strong validator. A Range starting at EOF yields 416.
        if checkpoint.offset < total || !strong_revision(&item.source, meta) {
            let mut input = item.source.read(Some(cancel))?;
            if checkpoint.offset > 0 {
                resume(
                    &mut input,
                    &item.source,
                    meta,
                    &checkpoint,
                    buffer,
                    cancel,
                    progress,
                )?;
            }
            cancel.set_error_if_cancelled()?;
            let current = output.metadata().map_err(|_| error(INVALID))?;
            if current.len() < checkpoint.offset
                || original.as_ref().is_some_and(|before| {
                    !Staged::same_version(before, &current)
                        || stage.verify_location().is_err()
                        || !owns(&output, &path)
                        || identity(target.parent().unwrap(), &path) != Some(checkpoint.identity)
                })
            {
                return Err(error(INVALID));
            }
            if current.len() > checkpoint.offset {
                output
                    .set_len(checkpoint.offset)
                    .map_err(|_| error(INVALID))?;
            }
            loop {
                cancel.set_error_if_cancelled()?;
                let n = input.read(buffer.as_mut_slice(), Some(cancel))?;
                if n == 0 {
                    break;
                }
                if n as u64 > total - checkpoint.offset {
                    return Err(error("The source size changed during transfer."));
                }
                output
                    .write_all(&buffer[..n])
                    .map_err(|_| error("Cannot write the private download file."))?;
                hash.update(&buffer[..n]);
                checkpoint.offset += n as u64;
                if checkpoint.offset - committed >= 8 * 1024 * 1024 {
                    checkpoint.save(journal, item, &hash)?;
                    committed = checkpoint.offset;
                }
                progress(checkpoint.offset as i64, meta.size(), n);
            }
        }
        if checkpoint.offset != total
            || !copy::same_revision(meta, &copy::info(&item.source, cancel)?)
        {
            return Err(error("Source changed during copy. Select it again."));
        }
        let current = output.metadata().map_err(|_| error(INVALID))?;
        // Suffix writes legitimately change timestamps. Recheck the completed
        // contents on resumed transfers so those writes cannot mask a local
        // edit to the already verified prefix. No extra GET or buffer.
        if original.is_some() && saved_offset < total {
            final_check_failed = true;
            if current.len() != total {
                return Err(error(INVALID));
            }
            output.rewind().map_err(|_| error(INVALID))?;
            checkpoint.digest = hash.clone().string().unwrap();
            let mut actual = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
            verify(&mut output, &checkpoint, &mut actual, buffer, cancel)?;
            let after = output.metadata().map_err(|_| error(INVALID))?;
            if !Staged::same_version(&current, &after) {
                return Err(error(INVALID));
            }
            final_check_failed = false;
        }
        if !owns(&output, &path)
            || current.len() != total
            || (saved_offset == total
                && original
                    .as_ref()
                    .is_some_and(|before| !Staged::same_version(before, &current)))
            || stage.verify_location().is_err()
            || identity(target.parent().unwrap(), &path) != Some(checkpoint.identity)
        {
            return Err(error(INVALID));
        }
        close_output(output)?;
        cancel.set_error_if_cancelled()?;
        copy::publish(
            &gio::File::for_path(&path),
            &gio::File::for_path(base.join(target.file_name().unwrap())),
        )
    })();
    if result.is_ok() {
        stage.remove_if_empty();
    } else if !final_check_failed && committed != checkpoint.offset {
        checkpoint.save(journal, item, &hash)?;
    }
    result
}

#[test]
fn strong_webdav_etag_seeks_without_prefix_reads() {
    let source = gio::File::for_uri("davs://example.org/file");
    let meta = gio::FileInfo::new();
    meta.set_size(7);
    for tag in ["", "123", "W/\"weak\"", "\"one\", \"two\""] {
        meta.set_attribute_string("etag::value", tag);
        assert!(!strong_revision(&source, &meta));
    }
    meta.set_attribute_string("etag::value", "\"strong\"");
    assert!(strong_revision(&source, &meta));
    assert!(!strong_revision(
        &gio::File::for_uri("sftp://example.org/file"),
        &meta
    ));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, b"abcdefg").unwrap();
    let cancel = gio::Cancellable::new();
    let mut input = gio::File::for_path(&path).read(Some(&cancel)).unwrap();
    let checkpoint = Checkpoint {
        target: path,
        id: String::new(),
        identity: [0; 4],
        offset: 4,
        digest: String::new(),
    };
    let mut buffer = [0u8; 3];
    let mut calls = Vec::new();
    resume(
        &mut input,
        &source,
        &meta,
        &checkpoint,
        &mut buffer,
        &cancel,
        &mut |done, total, delta| calls.push((done, total, delta)),
    )
    .unwrap();
    assert_eq!(calls, [(4, 7, 0)]);
    assert_eq!(buffer, [0; 3]);
    assert_eq!(input.read(&mut buffer, Some(&cancel)).unwrap(), 3);
    assert_eq!(&buffer, b"efg");
    assert!(checked_seek(Ok(()), 3, 4).is_err());
    let unsupported = glib::Error::new(gio::IOErrorEnum::NotSupported, "unsupported");
    assert!(!checked_seek(Err(unsupported), 3, 4).unwrap());
}
