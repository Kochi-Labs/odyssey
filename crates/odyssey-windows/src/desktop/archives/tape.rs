//! Streaming TAR codecs. The parser never writes paths, permissions or links.
//! All destinations go through the same unpublished directory as ZIP.
use super::*;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use lzma_rust2::{XzOptions, XzReader, XzWriter};
use tar::{Archive, Builder, EntryType, Header, PaxExtensions};

const BLOCK: u64 = 512;
// TAR headers, member padding and PAX/GNU extensions have their own ceiling.
const MAX_STREAM: u64 = MAX_BYTES + 48 * 1024 * 1024;

struct Input<'a, R> {
    inner: R,
    count: u64,
    limit: u64,
    cancel: &'a AtomicBool,
}
impl<R: Read> Read for Input<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // read_exact and io::copy retry Interrupted indefinitely. Translate the
        // cancellation back to Interrupted only once outside those helpers.
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Archive operation cancelled"));
        }
        let len = buf.len().min(64 * 1024);
        let n = self.inner.read(&mut buf[..len])?;
        self.count += n as u64;
        if self.count > self.limit {
            return Err(invalid("TAR stream exceeds its limit"));
        }
        Ok(n)
    }
}

pub(super) fn read(
    file: &Path,
    kind: Format,
    cancel: &AtomicBool,
    mut process: impl FnMut(&str, bool, u64, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    check_cancel(cancel)?;
    let input = BufReader::with_capacity(64 * 1024, source(file)?);
    let decoder: Box<dyn Read> = match kind {
        Format::Tar => Box::new(input),
        Format::Gzip => Box::new(MultiGzDecoder::new(input)),
        Format::Xz => Box::new(XzReader::new_mem_limit(input, true, 16 * 1024)),
        Format::Zip => unreachable!(),
    };
    let stream = Input {
        inner: decoder,
        count: 0,
        limit: MAX_STREAM,
        cancel,
    };
    let result = visit(stream, &mut process);
    check_cancel(cancel)?;
    result
}

fn utf8(bytes: &[u8]) -> io::Result<String> {
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| invalid("Archive names must be UTF-8"))
}

fn visit(
    stream: Input<Box<dyn Read>>,
    process: &mut impl FnMut(&str, bool, u64, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    let mut archive = Archive::new(stream);
    let mut budget = Budget::default();
    let mut pending_name = None;
    let mut pending_pax = false;
    let mut declared_size = None;
    let mut metadata = 0;
    let mut extension_headers = 0;
    let mut expected = 0;
    let mut root_seen = false;
    // Raw iteration prevents allocation based on a GNU long-name or sparse
    // header before our own checks. Only regular files and folders are accepted.
    for entry in archive.entries()?.raw(true) {
        let mut item = entry?;
        let ty = item.header().entry_type();
        let size = item.size();
        if size > MAX_BYTES {
            return Err(invalid("TAR member too large"));
        }
        expected += BLOCK + size.next_multiple_of(BLOCK);
        let global = ty.is_pax_global_extensions();
        if ty.is_gnu_longname() || ty.is_pax_local_extensions() || global {
            extension_headers += 1;
            metadata += size;
            if size > 64 * 1024
                || metadata > MAX_NAMES as u64
                || extension_headers > 2 * MAX_MEMBERS
            {
                return Err(invalid("Too much TAR metadata"));
            }
            let mut bytes = vec![0u8; size as usize];
            item.read_exact(&mut bytes)?;
            if ty.is_gnu_longname() {
                if pending_name.is_some() {
                    return Err(invalid("Conflicting TAR path headers"));
                }
                pending_name = Some(utf8(bytes.strip_suffix(&[0]).unwrap_or(&bytes))?);
            } else {
                if pending_pax {
                    return Err(invalid("Repeated PAX header"));
                }
                // Git-generated tarballs use a global PAX comment for the
                // revision. Metadata is never applied to destination files.
                if global && pending_name.is_some() {
                    return Err(invalid("Unexpected PAX header after GNU name"));
                }
                pending_pax = !global;
                for field in PaxExtensions::new(&bytes) {
                    let field = field?;
                    match field.key_bytes() {
                        b"path" if !global && pending_name.is_none() => {
                            pending_name = Some(utf8(field.value_bytes())?)
                        }
                        b"size" if !global && declared_size.is_none() => {
                            declared_size = Some(
                                utf8(field.value_bytes())?
                                    .parse::<u64>()
                                    .map_err(|_| invalid("Invalid PAX size"))?,
                            )
                        }
                        b"path" | b"size" | b"linkpath" => {
                            return Err(invalid("Conflicting TAR metadata or link"));
                        }
                        key if key.starts_with(b"GNU.sparse") => {
                            return Err(invalid("Sparse TAR members are unsupported"));
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        let dir = ty.is_dir();
        if (!dir && !ty.is_file())
            || (dir && size != 0)
            || declared_size.take().is_some_and(|v| v != size)
        {
            return Err(invalid("Unsupported TAR link, special file or size"));
        }
        pending_pax = false;
        let path = match pending_name.take() {
            Some(v) => v,
            None => utf8(&item.path_bytes())?,
        };
        // A leading ./ and a single root directory are normal in Unix TARs.
        if dir && matches!(path.as_str(), "." | "./") && !root_seen {
            root_seen = true;
            continue;
        }
        let mut name = path.strip_prefix("./").unwrap_or(&path).to_owned();
        if dir && !name.ends_with('/') {
            name.push('/')
        }
        if !dir && name.ends_with('/') {
            return Err(invalid("Invalid TAR file name"));
        }
        budget.check(&name, size)?;
        process(&name, dir, size, &mut item)?;
    }
    if pending_name.is_some() || pending_pax {
        return Err(invalid("Unfinished TAR path header"));
    }
    // tar-rs stops at the first zero block or physical EOF. Require both
    // end markers, reject hidden trailing data, and finish the decoder so a
    // corrupt gzip/XZ footer cannot publish an otherwise complete tree.
    let mut input = archive.into_inner();
    if input.count != expected + BLOCK {
        return Err(invalid("Missing TAR end marker"));
    }
    let mut buffer = [0u8; 8192];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        if buffer[..n].iter().any(|v| *v != 0) {
            return Err(invalid("Unexpected data after TAR end"));
        }
    }
    if input.count < expected + 2 * BLOCK || !input.count.is_multiple_of(BLOCK) {
        return Err(invalid("Truncated TAR archive"));
    }
    Ok(())
}

pub(super) fn write(
    paths: &[PathBuf],
    writer: BufWriter<File>,
    kind: Format,
    cancel: &AtomicBool,
) -> io::Result<BufWriter<File>> {
    let result = match kind {
        Format::Tar => create(paths, writer, cancel),
        Format::Gzip => create(paths, GzEncoder::new(writer, Compression::fast()), cancel)
            .and_then(GzEncoder::finish),
        Format::Xz => create(
            paths,
            XzWriter::new(writer, XzOptions::with_preset(0))?,
            cancel,
        )
        .and_then(XzWriter::finish),
        Format::Zip => unreachable!(),
    };
    check_cancel(cancel)?;
    result
}

fn create<W: Write>(paths: &[PathBuf], writer: W, cancel: &AtomicBool) -> io::Result<W> {
    let mut archive = Builder::new(writer);
    walk(paths, cancel, |name, meta, file| {
        let mut header = Header::new_gnu();
        header.set_mtime(
            meta.modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        );
        if let Some(file) = file {
            header.set_size(meta.len());
            header.set_mode(0o644);
            header.set_entry_type(EntryType::Regular);
            let mut reader = Input {
                inner: file,
                count: 0,
                limit: meta.len(),
                cancel,
            };
            archive.append_data(&mut header, name, &mut reader)?;
            if reader.count != meta.len() {
                return Err(invalid("File changed during TAR creation"));
            }
        } else {
            header.set_size(0);
            header.set_mode(0o755);
            header.set_entry_type(EntryType::Directory);
            archive.append_data(&mut header, name, io::empty())?;
        }
        Ok(())
    })?;
    archive.into_inner()
}
