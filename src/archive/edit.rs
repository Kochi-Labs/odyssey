//! Apply a sequence of member edits in a single rebuild. No member is unpacked
//! onto the filesystem. A second, read-only pass verifies the staged archive.
mod recovery;
#[cfg(test)]
mod tests;

use super::{Format, Transfer, extract::visit_contents, regular, validate};
use crate::job_copy::fd_path;
use flate2::{Compression, Crc, write::GzEncoder};
use rustix::fs::{Access, AtFlags, CWD, RenameFlags, accessat, renameat_with};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{self, BufWriter, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Debug)]
pub(super) enum Change {
    Rename(PathBuf, PathBuf),
    Remove(PathBuf),
    Add(PathBuf, PathBuf),
    Replace(PathBuf, PathBuf),
}

pub(super) fn recover(source: &Path) -> io::Result<()> {
    recovery::recover(source)
}

fn unchanged(before: &Metadata, path: &Path) -> io::Result<()> {
    let after = fs::symlink_metadata(path)?;
    if !after.is_file()
        || before.dev() != after.dev()
        || before.ino() != after.ino()
        || before.len() != after.len()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
    {
        return Err(io::Error::other(
            "An archive input changed. Review the edits and try again.",
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn save(
    source: &Path,
    output: &Path,
    changes: &[Change],
    transfer: &mut Transfer<'_>,
) -> io::Result<()> {
    save_reviewed(source, output, changes, &[], None, transfer)
}

pub(super) fn save_reviewed(
    source: &Path,
    output: &Path,
    changes: &[Change],
    versions: &[Option<super::request::Version>],
    password: Option<&str>,
    transfer: &mut Transfer<'_>,
) -> io::Result<()> {
    transfer.checkpoint()?;
    if password.is_some() && source == output {
        return Err(io::Error::other(
            "Use Save As to export an unencrypted copy.",
        ));
    }
    let (parent, name) = super::destination(output)?;
    let target = fd_path(&parent).join(name);
    let format = Format::of(output)?;
    if !format.capabilities().rewrite {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let replacing = source == output;
    if replacing {
        recover(source)?;
    } else if target.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let original = regular(source)?;
    let before = original.metadata()?;
    if let Some(expected) = transfer.reviewed {
        expected.check_open(source, &before)?;
    }
    // Exchange requires write access to the parent but would happily replace
    // a read-only file or silently detach an archive from its other names.
    // Check effective access on the pinned inode, including ACLs and mounts.
    if replacing {
        if before.nlink() != 1 {
            return Err(io::Error::other(
                "This archive has other hard links. Use Save As to keep them intact.",
            ));
        }
        if before.permissions().readonly()
            || accessat(CWD, fd_path(&original), Access::WRITE_OK, AtFlags::EACCESS).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This archive is read-only. Use Save As to create a writable copy.",
            ));
        }
    }
    let mut edits = Plan::new(changes, transfer)?;
    edits.password = password;
    for (&i, meta) in &edits.inputs {
        if let Some(Some(expected)) = versions.get(i)
            && let Change::Add(_, path) | Change::Replace(_, path) = &changes[i]
        {
            expected.check_open(path, meta)?;
        }
    }
    let workspace = recovery::Workspace::new(&parent, name)?;
    let staged = &workspace.staged;
    let file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(staged)?;
    let mut writer = BufWriter::with_capacity(128 * 1024, &file);
    let expected = match format {
        Format::Zip => {
            let mut zip = ZipWriter::new(&mut writer);
            let result = edits.rebuild(source, transfer, |path, dir, size, input| {
                let name = path.to_str().ok_or_else(|| {
                    io::Error::other("ZIP requires UTF-8 filenames. Choose TAR instead.")
                })?;
                if dir {
                    zip.add_directory(name, SimpleFileOptions::default())?;
                } else {
                    zip.start_file(
                        name,
                        SimpleFileOptions::default().large_file(size >= u32::MAX as u64),
                    )?;
                    io::copy(input, &mut zip)?;
                }
                Ok(())
            })?;
            zip.finish()?;
            result
        }
        Format::Tar => edits.tar(source, transfer, &mut writer)?,
        Format::TarXz => {
            let mut xz =
                lzma_rust2::XzWriter::new(&mut writer, lzma_rust2::XzOptions::with_preset(1))?;
            let result = edits.tar(source, transfer, &mut xz)?;
            xz.finish()?;
            result
        }
        Format::TarZst | Format::Rar | Format::Seven => {
            return Err(io::Error::other("Choose another archive type for Save As."));
        }
        Format::TarGz => {
            let mut gzip = GzEncoder::new(&mut writer, Compression::fast());
            let result = edits.tar(source, transfer, &mut gzip)?;
            gzip.finish()?;
            result
        }
    };
    writer.flush()?;
    drop(writer);
    transfer.checkpoint()?;
    file.sync_all()?;
    let version = file.metadata()?;
    let mut actual = Crc::new();
    let cancel = transfer.cancel;
    let mut verification = Transfer {
        creation: None,
        reviewed: None,
        cancel,
        buffer: Vec::new(),
        progress: &mut |_, _| {},
    };
    visit_contents(
        staged,
        None,
        &mut verification,
        |path, dir, size, reader| {
            let mut data = Member::new(path, dir, size, reader, &mut actual, cancel);
            io::copy(&mut data, &mut io::sink())?;
            Ok(())
        },
    )?;
    if actual.sum() != expected {
        return Err(io::Error::other(
            "The rebuilt archive did not match the planned files.",
        ));
    }
    unchanged(&version, staged)?;
    unchanged(&before, source)?;
    let current = fs::metadata(output.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let pinned = parent.metadata()?;
    if (current.dev(), current.ino()) != (pinned.dev(), pinned.ino()) {
        return Err(io::Error::other("The destination folder changed."));
    }
    transfer.checkpoint()?;
    if replacing {
        recovery::replace(&target, &before, &version, workspace, transfer)
    } else {
        renameat_with(CWD, staged, CWD, target, RenameFlags::NOREPLACE)?;
        Ok(())
    }
}

// Edits use the original member IDs. A rename onto a path that is also
// being removed must not cause the renamed member to be deleted as well.
// Index the draft once so deleting many members doesn't become quadratic.
// A missing source must fail the entire save rather than silently lose an edit.
struct Plan<'a> {
    password: Option<&'a str>,
    changes: &'a [Change],
    inputs: HashMap<usize, Metadata>,
    matched: Vec<bool>,
    actions: HashMap<&'a Path, Vec<usize>>,
}

impl<'a> Plan<'a> {
    fn new(changes: &'a [Change], transfer: &Transfer<'_>) -> io::Result<Self> {
        // Deleting many files should not reserve a Metadata per removal.
        let mut inputs = HashMap::new();
        let mut actions: HashMap<&Path, Vec<usize>> = HashMap::new();
        for (index, change) in changes.iter().enumerate() {
            transfer.checkpoint()?;
            if let Change::Rename(path, _) | Change::Remove(path) | Change::Replace(path, _) =
                change
            {
                let pending = actions.entry(path.as_path()).or_default();
                if pending.iter().any(|&i| {
                    let prior = &changes[i];
                    matches!(prior, Change::Remove(_))
                        || matches!(change, Change::Remove(_))
                        || std::mem::discriminant(prior) == std::mem::discriminant(change)
                }) {
                    return Err(io::Error::other(
                        "Conflicting edits to the same member. Undo the conflicting edit.",
                    ));
                }
                pending.push(index);
            }
            match change {
                Change::Rename(from, to) => {
                    validate(from)?;
                    validate(to)?;
                    if to.starts_with(from) && from != to {
                        return Err(io::Error::other("A folder cannot move into itself."));
                    }
                }
                Change::Remove(path) => validate(path)?,
                Change::Add(path, local) | Change::Replace(path, local) => {
                    validate(path)?;
                    inputs.insert(index, regular(local)?.metadata()?);
                }
            };
        }
        // A removed parent invalidates every child edit, even when queued
        // last. An addition at the exact removed name is a new identity.
        for change in changes {
            transfer.checkpoint()?;
            let (Change::Add(path, _)
            | Change::Remove(path)
            | Change::Rename(path, _)
            | Change::Replace(path, _)) = change;
            if path.ancestors().skip(1).any(|parent| {
                actions.get(parent).is_some_and(|indices| {
                    indices
                        .iter()
                        .any(|&i| matches!(changes[i], Change::Remove(_)))
                })
            }) {
                return Err(io::Error::other(
                    "Cannot edit a member inside a removed folder.",
                ));
            }
        }
        Ok(Self {
            changes,
            inputs,
            password: None,
            matched: vec![false; changes.len()],
            actions,
        })
    }

    fn tar(
        self,
        source: &Path,
        transfer: &mut Transfer<'_>,
        output: &mut dyn Write,
    ) -> io::Result<u32> {
        let mut tar = tar::Builder::new(output);
        let sum = self.rebuild(source, transfer, |path, dir, size, input| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(if dir {
                tar::EntryType::Directory
            } else {
                tar::EntryType::Regular
            });
            header.set_mode(if dir { 0o755 } else { 0o644 });
            header.set_size(size);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            tar.append_data(&mut header, path, input)
        })?;
        tar.finish()?;
        Ok(sum)
    }

    fn rebuild(
        mut self,
        source: &Path,
        transfer: &mut Transfer<'_>,
        mut append: impl FnMut(&Path, bool, u64, &mut dyn Read) -> io::Result<()>,
    ) -> io::Result<u32> {
        let mut crc = Crc::new();
        let cancel = transfer.cancel;
        // Only work on the resulting members counts toward save progress.
        // Decoding discarded members and verifying the rebuilt archive do not.
        let mut scan = Transfer {
            creation: None,
            reviewed: transfer.reviewed,
            cancel,
            buffer: Vec::new(),
            progress: &mut |_, _| {},
        };
        let mut write = |original: &Path,
                         dir: bool,
                         size: u64,
                         input: &mut dyn Read,
                         addition: Option<usize>| {
            let mut path = Cow::Borrowed(original);
            let mut local = addition;
            let mut remove = false;
            for ancestor in original.ancestors() {
                if addition.is_some() && ancestor == original {
                    // An added file is a fresh identity, even if it takes
                    // the name of an original that has been removed.
                    continue;
                }
                let Some(actions) = self.actions.get(ancestor) else {
                    continue;
                };
                let mut rename = None;
                for &index in actions {
                    match &self.changes[index] {
                        Change::Rename(_, to) => rename = Some(to),
                        Change::Remove(_) => remove = true,
                        Change::Replace(..)
                            if ancestor == original && !dir && addition.is_none() =>
                        {
                            local = Some(index)
                        }
                        _ => continue,
                    }
                    self.matched[index] = true;
                }
                if let Some(to) = rename {
                    let rest = path
                        .strip_prefix(ancestor)
                        .map_err(|_| io::Error::other("Conflicting archive edits."))?;
                    path = Cow::Owned(if rest.as_os_str().is_empty() {
                        to.clone()
                    } else {
                        to.join(rest)
                    });
                }
            }
            if remove || local.is_some() {
                // Even discarded data must be consumed and checked by the reader.
                io::copy(
                    &mut Member::new(original, dir, size, input, &mut Crc::new(), cancel),
                    &mut io::sink(),
                )?;
            }
            if remove {
                return Ok(());
            }
            validate(&path)?;
            if let Some(index) = local {
                let (Change::Add(_, file) | Change::Replace(_, file)) = &self.changes[index] else {
                    unreachable!()
                };
                let meta = &self.inputs[&index];
                let mut contents = regular(file)?;
                let active = contents.metadata()?;
                if (active.dev(), active.ino()) != (meta.dev(), meta.ino()) {
                    return Err(io::Error::other("A local file changed before saving."));
                }
                unchanged(meta, file)?;
                let mut reader =
                    Member::new(&path, false, meta.len(), &mut contents, &mut crc, cancel);
                reader.report(transfer.progress);
                append(&path, false, meta.len(), &mut reader)?;
                unchanged(meta, file)
            } else {
                let mut reader = Member::new(&path, dir, size, input, &mut crc, cancel);
                reader.report(transfer.progress);
                append(&path, dir, size, &mut reader)
            }
        };
        let rebuilt = visit_contents(
            source,
            self.password,
            &mut scan,
            |path, dir, size, reader| write(path, dir, size, reader, None),
        );
        scan.checkpoint()?;
        rebuilt?;
        for (index, change) in self.changes.iter().enumerate() {
            if let Change::Add(path, _) = change {
                scan.checkpoint()?;
                write(path, false, 0, &mut io::empty(), Some(index))?;
            }
        }
        if self
            .changes
            .iter()
            .zip(self.matched)
            .any(|(change, done)| !done && !matches!(change, Change::Add(..)))
        {
            return Err(io::Error::other("An edited member no longer exists."));
        }
        Ok(crc.sum())
    }
}

// Frame each path and payload with lengths so consecutive entries cannot
// accidentally compare equal when only their boundaries changed.
struct Member<'a> {
    input: &'a mut dyn Read,
    crc: &'a mut Crc,
    cancel: &'a AtomicBool,
    remaining: u64,
    size: u64,
    progress: Option<&'a mut dyn FnMut(u64, u64)>,
}

impl<'a> Member<'a> {
    fn new(
        path: &Path,
        dir: bool,
        size: u64,
        input: &'a mut dyn Read,
        crc: &'a mut Crc,
        cancel: &'a AtomicBool,
    ) -> Self {
        let bytes = path.as_os_str().as_bytes();
        let bytes = bytes.strip_suffix(b"/").unwrap_or(bytes);
        crc.update(&(bytes.len() as u64).to_le_bytes());
        crc.update(bytes);
        crc.update(&[dir as u8]);
        crc.update(&size.to_le_bytes());
        Self {
            input,
            crc,
            cancel,
            remaining: size,
            size,
            progress: None,
        }
    }

    fn report(&mut self, progress: &'a mut dyn FnMut(u64, u64)) {
        if self.remaining == 0 {
            progress(0, 0)
        } else {
            self.progress = Some(progress);
        }
    }
}

impl Read for Member<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Archive save cancelled."));
        }
        let n = self.input.read(buf)?;
        if n == 0 && !buf.is_empty() && self.remaining != 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining = self
            .remaining
            .checked_sub(n as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        self.crc.update(&buf[..n]);
        if n != 0
            && let Some(progress) = &mut self.progress
        {
            progress(self.size - self.remaining, self.size);
        }
        Ok(n)
    }
}
