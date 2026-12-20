//! Recover uploads without trusting acknowledgements, timestamps or a saved offset.
//! Read back interrupted or ambiguous uploads. The normal path streams once.
use super::{
    Item, Journal,
    copy::{self, error},
};
use gtk::{gio, glib, prelude::*};
use std::{
    fs::File,
    io::{Read, Seek},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
};

type Result<T> = std::result::Result<T, glib::Error>;
type Progress<'a> = &'a mut dyn FnMut(i64, i64, usize);
const CHANGED: &str =
    "The partial upload changed. Discard this transfer and select the source again.";
const JOURNAL: &str = "Cannot save private recovery information.";

pub(super) fn supported(target: &gio::File) -> bool {
    target.has_uri_scheme("sftp") || target.has_uri_scheme("smb")
}

fn size(info: &gio::FileInfo) -> Result<i64> {
    if info.file_type() != gio::FileType::Regular
        || (info.has_attribute("standard::is-symlink") && info.is_symlink())
        || !info.has_attribute("standard::size")
        || info.size() < 0
    {
        return Err(error(CHANGED));
    }
    Ok(info.size())
}

// Compare the actual remote prefix with the same open source that supplies
// the suffix. A short last write or an unacknowledged tail is safe to reuse.
fn verify(
    stage: &gio::File,
    input: &mut File,
    total: i64,
    buffer: &mut [u8],
    cancel: &gio::Cancellable,
    progress: Progress<'_>,
) -> Result<gio::FileInfo> {
    let before = copy::info(stage, cancel)?;
    let offset = size(&before)?;
    if offset > total {
        return Err(error(CHANGED));
    }
    let (remote, local) = buffer.split_at_mut(buffer.len() / 2);
    let saved = stage.read(Some(cancel))?;
    let mut left = offset;
    while left > 0 {
        cancel.set_error_if_cancelled()?;
        let count = remote.len().min(left as usize);
        let n = saved.read(&mut remote[..count], Some(cancel))?;
        if n == 0 {
            return Err(error(CHANGED));
        }
        input
            .read_exact(&mut local[..n])
            .map_err(|_| error("Cannot read local source."))?;
        if local[..n] != remote[..n] {
            return Err(error(CHANGED));
        }
        left -= n as i64;
        progress(offset, total, n);
    }
    saved.close(Some(cancel))?;
    if !copy::same_revision(&before, &copy::info(stage, cancel)?) {
        return Err(error(CHANGED));
    }
    Ok(before)
}

pub(super) fn transfer(
    item: &Item,
    meta: &gio::FileInfo,
    journal: &Journal,
    buffer: &mut Vec<u8>,
    cancel: &gio::Cancellable,
    progress: Progress<'_>,
) -> Result<()> {
    let total = size(meta)?;
    let mut input = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(
            item.source
                .path()
                .ok_or_else(|| error("Missing local source."))?,
        )
        .map_err(|_| error("Cannot open local source."))?;
    // Follow only our own descriptor, never a replacement at the selected
    // path. Use GIO's native identity and revision format for both snapshots.
    let pinned = gio::File::for_path(format!("/proc/self/fd/{}", input.as_raw_fd()));
    let source_matches = || -> Result<bool> {
        let opened = pinned.query_info(copy::ATTRS, gio::FileQueryInfoFlags::NONE, Some(cancel))?;
        Ok(meta.has_attribute("id::file") && copy::same_revision(meta, &opened))
    };
    if !source_matches()? {
        return Err(error("Local source changed."));
    }
    copy::prepare_buffer(buffer, total);
    let parent = item
        .target
        .parent()
        .ok_or_else(|| error("Missing destination."))?;
    let saved = journal.upload();
    let recovering = saved.is_some();
    let id = saved.unwrap_or_else(|| glib::uuid_string_random().into());
    let stage = parent.child(format!(".odyssey-{id}"));
    let mut done = 0;
    let result = (|| {
        let mut stream_id = None;
        let mut validated = None;
        let output = if recovering {
            let before = verify(&stage, &mut input, total, buffer, cancel, progress)?;
            done = before.size();
            cancel.set_error_if_cancelled()?;
            if done == total {
                validated = Some(before);
                None
            } else {
                // A backend may open append streams at position zero. Require
                // an explicit, verified seek before writing a single byte.
                let stream = stage.append_to(gio::FileCreateFlags::PRIVATE, Some(cancel))?;
                let opened = stream.query_info(copy::ATTRS, Some(cancel))?;
                if size(&opened)? != done
                    || !stream.can_seek()
                    || before
                        .attribute_string("id::file")
                        .is_some_and(|id| opened.attribute_string("id::file").as_ref() != Some(&id))
                {
                    return Err(error(
                        "The server did not preserve a verifiable append position.",
                    ));
                }
                stream.seek(done, glib::SeekType::Set, Some(cancel))?;
                let after = copy::info(&stage, cancel)?;
                if stream.tell() != done
                    || size(&after)? != done
                    || !copy::same_revision(&before, &after)
                {
                    return Err(error(CHANGED));
                }
                stream_id = opened.attribute_string("id::file");
                Some(stream)
            }
        } else {
            let stream = stage.create(gio::FileCreateFlags::PRIVATE, Some(cancel))?;
            journal
                .save_upload(item, &id, 0)
                .map_err(|_| error(JOURNAL))?;
            // Some backends do not expose identities on output streams.
            stream_id = stream
                .query_info("id::file", Some(cancel))
                .ok()
                .and_then(|info| info.attribute_string("id::file"));
            Some(stream)
        };
        let mut etag = None;
        if let Some(output) = output {
            while done < total {
                cancel.set_error_if_cancelled()?;
                let count = buffer.len().min((total - done) as usize);
                let n = input
                    .read(&mut buffer[..count])
                    .map_err(|_| error("Cannot read local source."))?;
                if n == 0 {
                    return Err(error("Local source changed."));
                }
                let (written, short) = output.write_all(&buffer[..n], Some(cancel))?;
                if let Some(e) = short {
                    return Err(e);
                }
                if written != n {
                    return Err(error("Short write."));
                }
                done += n as i64;
                progress(done, total, n);
            }
            output.close(Some(cancel))?;
            etag = output.etag();
        }
        let complete = copy::info(&stage, cancel)?;
        let unidentified_append = recovering && stream_id.is_none() && validated.is_none();
        if size(&complete)? != total
            || stream_id.is_some_and(|id| complete.attribute_string("id::file") != Some(id))
        {
            return Err(error(CHANGED));
        }
        // Some SFTP servers report the close time on the output stream
        // and the creation time on the path. Require a full, stable byte
        // comparison on disagreement or when an append lacks a stable ID.
        if unidentified_append
            || etag.is_some_and(|tag| complete.attribute_string("etag::value") != Some(tag))
        {
            input
                .rewind()
                .map_err(|_| error("Cannot reread local source."))?;
            validated = Some(verify(&stage, &mut input, total, buffer, cancel, progress)?);
        }
        if validated.is_some_and(|info| !copy::same_revision(&info, &complete))
            || !source_matches()?
            || !copy::same_revision(meta, &copy::info(&item.source, cancel)?)
        {
            return Err(error("The source or upload changed during transfer."));
        }
        cancel.set_error_if_cancelled()?;
        copy::publish(&stage, &item.target)
    })();
    if let Err(e) = result {
        if done > 0 {
            journal
                .save_upload(item, &id, done as u64)
                .map_err(|_| error(JOURNAL))?;
        }
        let hint = if recovering {
            " If the server cannot append, use Restart Upload."
        } else {
            ""
        };
        return Err(error(&format!(
            "{}{hint} Check {} for partial data.",
            copy::diagnostic(&e),
            stage.uri()
        )));
    }
    Ok(())
}
