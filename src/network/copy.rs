//! The target name is never opened for writing. Publish a complete sibling
//! with no overwrite and no copy/delete fallback, even across two servers.
use super::{Item, Journal};
use crate::transfer::staged::{Staged, Visit};
use crate::transfer_ui::conflict::Conflict;
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::{Action, Identity};
use std::path::Path;

pub(super) const ATTRS: &str = "standard::name,standard::type,standard::is-symlink,standard::size,id::file,etag::value,time::modified,time::modified-usec,access::can-read,access::can-delete,access::can-rename,access::can-trash";
const NO_FOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
type Result<T> = std::result::Result<T, glib::Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, glib::ErrorDomain)]
#[error_domain(name = "odyssey-transfer")]
enum TransferError {
    Failed,
}

pub(super) fn error(message: &str) -> glib::Error {
    glib::Error::new(TransferError::Failed, message)
}

pub(super) fn info(file: &gio::File, cancel: &gio::Cancellable) -> Result<gio::FileInfo> {
    file.query_info(ATTRS, NO_FOLLOW, Some(cancel))
}

pub(crate) fn revision(value: &gio::FileInfo) -> Option<String> {
    if !value.has_attribute("time::modified") && !value.has_attribute("etag::value") {
        return None;
    }
    let mut digest = glib::Checksum::new(glib::ChecksumType::Sha256)?;
    for key in [
        "standard::type",
        "standard::size",
        "id::file",
        "etag::value",
        "time::modified",
        "time::modified-usec",
    ] {
        if let Some(field) = value.attribute_as_string(key) {
            digest.update(field.as_bytes());
        }
        digest.update(&[0]);
    }
    digest.string()
}

// Compare the same fields used by the durable checkpoint. A child
// needs no serialized fingerprint while both snapshots are still in memory.
pub(super) fn same_revision(a: &gio::FileInfo, b: &gio::FileInfo) -> bool {
    a.file_type() == b.file_type()
        && ["standard::size", "time::modified", "time::modified-usec"]
            .iter()
            .all(|key| a.has_attribute(key) == b.has_attribute(key))
        && (!a.has_attribute("standard::size") || a.size() == b.size())
        && (!a.has_attribute("time::modified")
            || a.attribute_uint64("time::modified") == b.attribute_uint64("time::modified"))
        && (!a.has_attribute("time::modified-usec")
            || a.attribute_uint32("time::modified-usec")
                == b.attribute_uint32("time::modified-usec"))
        && a.attribute_string("id::file") == b.attribute_string("id::file")
        && a.attribute_string("etag::value") == b.attribute_string("etag::value")
}

pub(super) fn valid_component(name: &Path) -> bool {
    name.file_name()
        .is_some_and(|base| base == name.as_os_str())
}

pub(super) fn publish(from: &gio::File, to: &gio::File) -> Result<()> {
    if from.is_native() && to.is_native() {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        return renameat_with(
            CWD,
            from.path().unwrap(),
            CWD,
            to.path().unwrap(),
            RenameFlags::NOREPLACE,
        )
        .map_err(|e| {
            glib::Error::new(
                if e == rustix::io::Errno::EXIST {
                    gio::IOErrorEnum::Exists
                } else {
                    gio::IOErrorEnum::Failed
                },
                "Could not publish the copy.",
            )
        });
    }
    from.move_(
        to,
        gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE | gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
        None,
    )
}

fn regular_or_folder(meta: &gio::FileInfo) -> Result<()> {
    if crate::read_denied(meta)
        || meta.boolean("standard::is-symlink")
        || !matches!(
            meta.file_type(),
            gio::FileType::Regular | gio::FileType::Directory
        )
    {
        return Err(error(
            "Only readable files and folders can be copied. Links and special files stop this item.",
        ));
    }
    Ok(())
}

// Retain one high-water buffer for the batch. Exact growth keeps
// intermediate sizes below the cap.
pub(super) fn prepare_buffer(buffer: &mut Vec<u8>, total: i64) {
    const MAX: usize = 128 * 1024;
    let needed = usize::try_from(total)
        .unwrap_or(MAX)
        .clamp(4096, MAX)
        .next_power_of_two();
    if buffer.len() < needed {
        buffer.reserve_exact(needed - buffer.len());
        buffer.resize(needed, 0);
    }
}

enum Target<'a> {
    Native(&'a Path, &'a mut Staged),
    Remote(&'a gio::File),
}

fn staging_error(cause: std::io::Error) -> glib::Error {
    const MESSAGE: &str = "Cannot write or verify the private download. Check the destination.";
    match cause.raw_os_error() {
        Some(code) => glib::Error::new(gio::io_error_from_errno(code), MESSAGE),
        None => error(MESSAGE),
    }
}

fn copy_tree(
    from: &gio::File,
    to: Target<'_>,
    meta: &gio::FileInfo,
    depth: usize,
    buffer: &mut Vec<u8>,
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(i64, i64, usize),
) -> Result<()> {
    cancel.set_error_if_cancelled()?;
    regular_or_folder(meta)?;
    if depth > 64 {
        return Err(error("Folder nesting exceeds 64 levels."));
    }
    if meta.file_type() == gio::FileType::Regular {
        // Keep /proc/self/fd in this process. GIO's server-side copy
        // optimization would resolve the descriptor in the GVfs daemon.
        let mut local = None;
        let mut remote = None;
        if from.is_native() {
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(from.path().unwrap())
                .map_err(|_| error("Cannot open local source."))?;
            if !file.metadata().is_ok_and(|m| m.is_file()) {
                return Err(error("Source changed."));
            }
            local = Some(file);
        } else {
            remote = Some(from.read(Some(cancel))?);
        }

        let total = if meta.has_attribute("standard::size") {
            meta.size()
        } else {
            -1
        };
        prepare_buffer(buffer, total);
        let mut bytes = 0;
        let mut pump = |write: &mut dyn FnMut(&[u8]) -> Result<()>| -> Result<()> {
            loop {
                cancel.set_error_if_cancelled()?;
                let n = if let Some(file) = &mut local {
                    std::io::Read::read(file, buffer)
                        .map_err(|_| error("Cannot read local source."))?
                } else {
                    remote
                        .as_ref()
                        .unwrap()
                        .read(buffer.as_mut_slice(), Some(cancel))?
                };
                if n == 0 {
                    break;
                }
                write(&buffer[..n])?;
                bytes += n as i64;
                progress(bytes, total, n);
            }
            Ok(())
        };
        match to {
            Target::Native(path, manifest) => {
                use std::{fs::File, io::Write, os::unix::fs::OpenOptionsExt};
                let mut file = File::options()
                    // Never overwrite an unexpected suffix between a metadata
                    // check and the write. An extra byte also fails the size check.
                    .append(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)
                    .map_err(staging_error)?;
                let mut stamp = None;
                let mut written = 0_u64;
                let result = pump(&mut |mut chunk| {
                    // Keep an exact byte count even if the disk fills mid-chunk.
                    while !chunk.is_empty() {
                        if let Some(previous) = &stamp
                            && !Staged::same_version(
                                previous,
                                &file.metadata().map_err(staging_error)?,
                            )
                        {
                            return Err(error("The downloaded file changed during transfer."));
                        }
                        let n = match file.write(chunk) {
                            Ok(0) => return Err(error("Short write.")),
                            Ok(n) => n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(e) => return Err(staging_error(e)),
                        };
                        written += n as u64;
                        chunk = &chunk[n..];
                        // Stamp the open descriptor before the progress callback.
                        // A subsequent edit or substitution must survive rollback.
                        stamp = Some(file.metadata().map_err(staging_error)?);
                    }
                    Ok(())
                });
                let meta = match stamp {
                    Some(meta) => meta,
                    None => file.metadata().map_err(staging_error)?,
                };
                if meta.len() != written {
                    return Err(error("The downloaded file changed during transfer."));
                }
                manifest
                    .record(path.file_name().unwrap(), &meta)
                    .map_err(staging_error)?;
                result?;
                super::download::close_output(file)?;
            }
            Target::Remote(to) => {
                let output = to.create(gio::FileCreateFlags::PRIVATE, Some(cancel))?;
                pump(&mut |chunk| {
                    let (written, partial) = output.write_all(chunk, Some(cancel))?;
                    if let Some(e) = partial {
                        return Err(e);
                    }
                    if written != chunk.len() {
                        return Err(error("Short write."));
                    }
                    Ok(())
                })?;
                output.close(Some(cancel))?;
                let target = info(to, cancel)?;
                if target.file_type() != gio::FileType::Regular
                    || (meta.has_attribute("standard::size")
                        && target.has_attribute("standard::size")
                        && meta.size() != target.size())
                {
                    return Err(error("The copy could not be verified."));
                }
            }
        }
        if total >= 0 && bytes != total {
            return Err(error("The source size changed during transfer."));
        }
    } else {
        let mut descend = |mut parent: Target<'_>| -> Result<()> {
            let children = from.enumerate_children(ATTRS, NO_FOLLOW, Some(cancel))?;
            while let Some(child) = children.next_file(Some(cancel))? {
                let name = child.name();
                if !valid_component(&name) {
                    return Err(error("Invalid filename returned by server."));
                }
                let local;
                let remote;
                let child_target = match &mut parent {
                    Target::Native(path, manifest) => {
                        local = path.join(&name);
                        Target::Native(&local, manifest)
                    }
                    Target::Remote(file) => {
                        remote = file.child(&name);
                        Target::Remote(&remote)
                    }
                };
                copy_tree(
                    &from.child(&name),
                    child_target,
                    &child,
                    depth + 1,
                    buffer,
                    cancel,
                    progress,
                )?;
            }
            Ok(())
        };
        match to {
            Target::Native(path, manifest) => {
                let (_pin, base) = manifest.download_folder(path).map_err(staging_error)?;
                let result = descend(Target::Native(&base, manifest));
                // Close incomplete subtrees too, so rollback can visit their children.
                manifest.leave().map_err(staging_error)?;
                result?;
            }
            Target::Remote(file) => {
                file.make_directory(Some(cancel))?;
                descend(Target::Remote(file))?;
            }
        }
    }
    if (meta.has_attribute("time::modified") || meta.has_attribute("etag::value"))
        && !same_revision(meta, &info(from, cancel)?)
    {
        return Err(error("Source changed during copy. Select it again."));
    }
    Ok(())
}

// An untrusted backend can echo credentials in its diagnostic. Display
// only application-authored messages and mapped GIO codes.
pub(super) fn diagnostic(e: &glib::Error) -> String {
    if e.domain() == glib::Quark::from_str("odyssey-transfer") {
        return e.message().into();
    }
    use gio::IOErrorEnum as Code;
    match e.kind::<Code>() {
        Some(Code::Exists) => "Destination changed. Check both locations before retrying.",
        Some(Code::PermissionDenied | Code::ReadOnly) => "Server denied access. Check permissions.",
        Some(Code::NoSpace) => "Destination is out of space.",
        Some(Code::NotSupported) => "The backend cannot safely complete this transfer.",
        Some(Code::NotFound) => "File or folder no longer available.",
        _ => "Transfer interrupted. Reconnect and check both locations before retrying.",
    }
    .into()
}

pub(super) fn identifiable(info: &gio::FileInfo) -> bool {
    Identity::remote(
        info.attribute_string("id::file").as_deref(),
        info.attribute_string("etag::value").as_deref(),
    )
    .is_ok()
}

fn describe(file: &gio::File, meta: &gio::FileInfo) -> String {
    let size = meta
        .attribute_as_string("standard::size")
        .map(|s| format!("{s} bytes"))
        .unwrap_or_else(|| "size unknown".into());
    let date = meta
        .modification_date_time()
        .and_then(|d| d.format("%F %T").ok())
        .map(String::from)
        .unwrap_or_else(|| "date unknown".into());
    format!("{}\n{:?} · {size} · {date}", file.uri(), meta.file_type())
}

fn conflict(item: &Item, source: &gio::FileInfo, target: &gio::FileInfo) -> Conflict {
    Conflict::new(
        [source.file_type(), target.file_type()],
        describe(&item.source, source),
        describe(&item.target, target),
        item.version.is_some(),
    )
}

#[derive(Debug)]
pub(super) enum Outcome {
    Done,
    Retained,
    Conflict(Conflict),
}

pub(super) fn check_reviewed_parent(item: &Item, parent: &std::fs::File) -> Result<()> {
    if let Some(held) = &item.reviewed_parent
        && !crate::transfer::same_file(
            &held.metadata().map_err(staging_error)?,
            &parent.metadata().map_err(staging_error)?,
        )
    {
        return Err(error("The download destination changed. Select it again."));
    }
    Ok(())
}

pub(super) fn transfer(
    item: &mut Item,
    journal: Option<&Journal>,
    buffer: &mut Vec<u8>,
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(i64, i64, usize),
) -> Result<Outcome> {
    let source = &item.source;
    let target = &item.target;
    // Recovered jobs and retries may not have a live pane. Reject unsupported
    // endpoints before probing either one, then recheck the actual item below.
    for (file, action) in [(source, Action::Copy), (target, Action::Modify)] {
        crate::places::backend(file)
            .capabilities()
            .check(action)
            .map_err(|reason| error(&reason.to_string()))?;
    }
    let parent = target
        .parent()
        .ok_or_else(|| error("Missing destination."))?;
    let meta = info(source, cancel)?;
    regular_or_folder(&meta)?;
    if source.equal(&parent) || parent.has_prefix(source) {
        return Err(error("Cannot copy a folder into itself."));
    }
    let version = revision(&meta);
    if (item.started || item.version.is_some()) && (version.is_none() || item.version != version) {
        return Err(error(
            "Source changed or could not be identified. Select it again.",
        ));
    }
    item.version = version;
    match info(target, cancel) {
        Ok(existing) => {
            if item.started {
                return Err(error(
                    "The destination already exists after an interruption. The transfer may have finished. Compare both locations, then Skip if complete or Discard and select again.",
                ));
            }
            // Only a verified source can be offered an alternate name.
            // Bind native downloads to the folder present during review.
            if let Some(path) = parent.path() {
                use std::os::unix::fs::OpenOptionsExt;
                let folder = std::fs::File::options()
                    .read(true)
                    .custom_flags(libc::O_DIRECTORY | libc::O_PATH)
                    .open(path)
                    .map_err(staging_error)?;
                check_reviewed_parent(item, &folder)?;
                item.reviewed_parent = Some(std::sync::Arc::new(folder));
            }
            return Ok(Outcome::Conflict(conflict(item, &meta, &existing)));
        }
        Err(e) if e.matches(gio::IOErrorEnum::NotFound) => (),
        Err(e) => return Err(e),
    }
    item.started = true;
    if let Some(journal) = journal {
        if source.is_native()
            && super::upload::supported(target)
            && item.version.is_some()
            && meta.file_type() == gio::FileType::Regular
            && meta.has_attribute("standard::size")
            && meta.size() > 0
        {
            super::upload::transfer(item, &meta, journal, buffer, cancel, progress)?;
            return Ok(if item.moving {
                Outcome::Retained
            } else {
                Outcome::Done
            });
        }
        if parent.is_native()
            && !source.is_native()
            && item.version.is_some()
            && meta.file_type() == gio::FileType::Regular
            && meta.has_attribute("standard::size")
            && meta.size() > 0
        {
            super::download::transfer(item, &meta, journal, buffer, cancel, progress)?;
            return Ok(if item.moving {
                Outcome::Retained
            } else {
                Outcome::Done
            });
        }
        journal
            .save(item, None)
            .map_err(|_| error("Cannot save private recovery information."))?;
    }
    if item.moving
        && identifiable(&meta)
        && super::edit::may_rename(&meta)
        && !source.is_native()
        && source.uri_scheme() == target.uri_scheme()
        && source.parent().is_some_and(|p| {
            p.equal(&parent)
                || p.find_enclosing_mount(Some(cancel))
                    .ok()
                    .is_some_and(|mount| {
                        parent.has_prefix(&mount.root()) || parent.equal(&mount.root())
                    })
        })
    {
        let current = info(source, cancel)?;
        if !super::edit::may_rename(&current) || revision(&current) != item.version {
            return Err(error("Source changed before move."));
        }
        cancel.set_error_if_cancelled()?;
        match publish(source, target) {
            Ok(()) => return Ok(Outcome::Done),
            Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => (),
            Err(e) => return Err(e),
        }
    }
    if parent.is_native() {
        let destination = parent.path().unwrap();
        let (folder, _stage, base, path) = crate::transfer::Stage::download(&destination, None)
            .map_err(|_| error("Could not create a private local staging folder."))?;
        check_reviewed_parent(item, &folder)?;
        let mut manifest = Staged::new();
        let result = (|| {
            copy_tree(
                source,
                Target::Native(&path, &mut manifest),
                &meta,
                0,
                buffer,
                cancel,
                progress,
            )?;
            let checked = manifest.visit(&path, Visit::Download(&|| cancel.is_cancelled()));
            cancel.set_error_if_cancelled()?;
            checked.map_err(staging_error)?;
            let named = std::fs::metadata(&destination).map_err(staging_error)?;
            if !crate::transfer::same_file(&named, &folder.metadata().map_err(staging_error)?) {
                return Err(error("The download destination changed."));
            }
            cancel.set_error_if_cancelled()?;
            publish(
                &gio::File::for_path(&path),
                &gio::File::for_path(base.join(target.basename().unwrap())),
            )
        })();
        if result.is_err() {
            let _ = manifest.visit(&path, Visit::Discard);
        }
        result?;
    } else {
        // A random sibling needs just one server rename. Never recursively
        // remove a share path after failure: it may have been replaced.
        let data = parent.child(format!(".odyssey-{}", glib::uuid_string_random()));
        let result = (|| {
            copy_tree(
                source,
                Target::Remote(&data),
                &meta,
                0,
                buffer,
                cancel,
                progress,
            )?;
            cancel.set_error_if_cancelled()?;
            publish(&data, target)
        })();
        if let Err(e) = result {
            return Err(error(&format!(
                "{} Check {} for partial data.",
                diagnostic(&e),
                data.uri()
            )));
        }
    }
    // GIO cannot condition a separate remove on the observed revision.
    Ok(if item.moving {
        Outcome::Retained
    } else {
        Outcome::Done
    })
}
