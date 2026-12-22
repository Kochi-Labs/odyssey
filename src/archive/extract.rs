//! Decode into a private directory. Only ordinary files and directories are
//! created, with no permission bits, owners or links inherited from headers.
use super::{Format, Transfer, regular, validate};
use crate::job_copy::{PrivateStage, fd_path};
use rustix::fs::{CWD, RenameFlags, renameat_with, statvfs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    cell::Cell,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use zip::{HasZipMetadata, ZipArchive, ZipReadOptions, result::ZipError};

mod members;
use members::{MAX_MEMBERS, MAX_METADATA, Members};

#[cfg(test)]
mod tests;

pub(super) fn extract(source: &Path, output: &Path, transfer: &mut Transfer<'_>) -> io::Result<()> {
    unpack(source, output, None, transfer, None)
}

#[cfg(test)]
pub(super) fn selected(
    source: &Path,
    output: &Path,
    members: &[PathBuf],
    transfer: &mut Transfer<'_>,
) -> io::Result<()> {
    selected_with_password(source, output, members, transfer, None)
}

pub(super) fn selected_with_password(
    source: &Path,
    output: &Path,
    members: &[PathBuf],
    transfer: &mut Transfer<'_>,
    password: Option<&str>,
) -> io::Result<()> {
    unpack(source, output, Some(members), transfer, password)
}

fn unpack(
    source: &Path,
    output: &Path,
    members: Option<&[PathBuf]>,
    transfer: &mut Transfer<'_>,
    password: Option<&str>,
) -> io::Result<()> {
    transfer.checkpoint()?;
    let (parent, name) = super::destination(output)?;
    let private = PrivateStage::new(&parent, ".odyssey-extract-")?;
    let stage = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(fd_path(&private.dir))?;
    let root = stage.path();
    let info = statvfs(root)?;
    let mut space =
        Space((info.f_blocks != 0).then(|| info.f_bavail.saturating_mul(info.f_frsize)));
    let mut inodes = (info.f_files != 0).then_some(info.f_favail);
    visit(
        source,
        members,
        transfer,
        space.0,
        password,
        &mut |path, dir, size, t, entry| {
            if let Some(left) = &mut inodes {
                *left = left.checked_sub(1).ok_or_else(no_space)?;
            }
            write_entry(root.join(path), dir, size, &mut space, t, entry)
        },
    )?;
    transfer.checkpoint()?;
    renameat_with(CWD, root, &parent, name, RenameFlags::NOREPLACE)?;
    let _ = stage.keep();
    Ok(())
}

#[cfg(test)]
pub(super) fn test(source: &Path, transfer: &mut Transfer<'_>) -> io::Result<()> {
    test_with_password(source, transfer, None)
}

pub(super) fn test_with_password(
    source: &Path,
    transfer: &mut Transfer<'_>,
    password: Option<&str>,
) -> io::Result<()> {
    visit(
        source,
        None,
        transfer,
        None,
        password,
        &mut |_, _, size, t, entry| t.copy(entry, io::sink(), size),
    )
}

const PREVIEW_LIMIT: usize = 128 * 1024;

#[cfg(test)]
pub(super) fn preview(
    source: &Path,
    member: &Path,
    transfer: &mut Transfer<'_>,
) -> io::Result<Vec<u8>> {
    preview_with_password(source, member, transfer, None)
}

pub(super) fn preview_with_password(
    source: &Path,
    member: &Path,
    transfer: &mut Transfer<'_>,
    password: Option<&str>,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    visit(
        source,
        Some(&[member.to_owned()]),
        transfer,
        None,
        password,
        &mut |path, dir, size, t, entry| {
            if dir || path != member {
                return Err(io::Error::other("Select a file to preview."));
            }
            let length = size.min(PREVIEW_LIMIT as u64) as usize;
            bytes.resize(length, 0);
            entry.read_exact(&mut bytes)?;
            // Verify the tail too, without retaining it.
            t.copy(entry, io::sink(), size - length as u64)
        },
    )?;
    Ok(bytes)
}

pub(super) fn visit_contents(
    source: &Path,
    password: Option<&str>,
    transfer: &mut Transfer<'_>,
    mut consume: impl FnMut(&Path, bool, u64, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    visit(
        source,
        None,
        transfer,
        None,
        password,
        &mut |path, dir, size, _, entry| consume(path, dir, size, entry),
    )
}

type Visitor<'a> =
    dyn FnMut(&Path, bool, u64, &mut Transfer<'_>, &mut dyn Read) -> io::Result<()> + 'a;

fn visit(
    source: &Path,
    selection: Option<&[PathBuf]>,
    transfer: &mut Transfer<'_>,
    available: Option<u64>,
    password: Option<&str>,
    consumer: &mut Visitor<'_>,
) -> io::Result<()> {
    transfer.checkpoint()?;
    let format = Format::of(source)?;
    let input = regular(source)?;
    let before = input.metadata()?;
    if let Some(expected) = transfer.reviewed {
        expected.check_open(source, &before)?;
    }
    let mut members = Members::new(selection)?;
    // Rebuilders may read exactly the declared length without requesting
    // EOF. Force that read to trigger the decoder's final integrity check.
    let mut checked = |path: &Path, dir, size, t: &mut Transfer<'_>, entry: &mut dyn Read| {
        let mut limited = entry.take(size);
        consumer(path, dir, size, t, &mut limited)?;
        if size == 0 {
            (t.progress)(0, 0);
        }
        if limited.limit() != 0 || limited.into_inner().read(&mut [0])? != 0 {
            return Err(io::Error::other("Archive entry length mismatch."));
        }
        Ok(())
    };
    let result = match format {
        Format::Seven | Format::Rar => {
            let stream = |path: PathBuf, dir, size, t: &mut Transfer<'_>, entry: &mut dyn Read| {
                if members.record(&path, dir, size, true)? {
                    checked(&path, dir, size, t, entry)
                } else {
                    t.copy(entry, io::sink(), size)
                }
            };
            if format == Format::Rar {
                super::rar::visit(&input, password, transfer, stream)
            } else {
                super::seven::visit(source, &input, password, transfer, stream)
            }
        }
        Format::Zip => unzip(
            &input,
            transfer,
            &mut members,
            available,
            password,
            &mut checked,
        ),
        _ => {
            let reader = super::codec::decode(format, BufReader::new(&input))?;
            visit_tar(
                reader,
                Path::new(""),
                transfer,
                |path, dir, size, t, entry| {
                    if members.record(&path, dir, size, true)? {
                        checked(&path, dir, size, t, entry)
                    } else {
                        t.copy(entry, io::sink(), size)
                    }
                },
            )
        }
    };
    transfer.checkpoint()?;
    if format == Format::Seven
        && result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    {
        return Err(locked());
    }
    result?;
    members.finish()?;
    transfer.checkpoint()?;
    let unchanged = |after: fs::Metadata| {
        before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.len() == after.len()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    };
    if !unchanged(input.metadata()?) || !unchanged(source.symlink_metadata()?) {
        return Err(io::Error::other(
            "Archive changed while reading. Reopen it and try again.",
        ));
    }
    Ok(())
}

// A single filesystem query per job. Quotas, other writers and block rounding
// may still cause an ordinary write error, which discards the staged tree.
pub(super) struct Space(pub(super) Option<u64>);

impl Space {
    pub(super) fn reserve(&mut self, size: u64) -> io::Result<()> {
        if let Some(remaining) = &mut self.0 {
            *remaining = remaining.checked_sub(size).ok_or_else(no_space)?;
        }
        Ok(())
    }
}

fn locked() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "This archive requires a valid password. Use Unlock in the archive pane.",
    )
}

fn no_space() -> io::Error {
    io::Error::new(
        io::ErrorKind::StorageFull,
        "Not enough free space to extract this archive.",
    )
}

// ZIP indexing and header validation perform their own reads and seeks
// before yielding entries. Interrupted would make read_exact retry forever.
struct ZipInput<'a, R> {
    reader: R,
    cancel: &'a AtomicBool,
    remaining: &'a Cell<Option<u64>>,
}

impl<R> ZipInput<'_, R> {
    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Extraction cancelled"));
        }
        Ok(())
    }
}

impl<R: Read> Read for ZipInput<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        if let Some(remaining) = self.remaining.get() {
            let limit = remaining.min(buf.len() as u64) as usize;
            if limit == 0 && !buf.is_empty() {
                return Err(io::Error::other("ZIP metadata exceeds the safety limit."));
            }
            let n = self.reader.read(&mut buf[..limit])?;
            self.remaining.set(Some(remaining - n as u64));
            Ok(n)
        } else {
            self.reader.read(buf)
        }
    }
}

impl<R: Seek> Seek for ZipInput<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.check()?;
        self.reader.seek(pos)
    }
}

fn unzip(
    input: impl Read + Seek,
    transfer: &mut Transfer<'_>,
    members: &mut Members<'_>,
    available: Option<u64>,
    password: Option<&str>,
    consumer: &mut Visitor<'_>,
) -> io::Result<()> {
    let budget = Cell::new(Some(MAX_METADATA));
    let mut input = ZipInput {
        reader: BufReader::new(input),
        cancel: transfer.cancel,
        remaining: &budget,
    };
    // The streaming reader inspects the end record without reserving one
    // ZipFileData per entry. Cap that reservation before building the index.
    let count = zip::unstable::read::ZipIterable::try_new(&mut input, Default::default())?.len();
    if count > MAX_MEMBERS {
        return Err(io::Error::other(
            "ZIP entry count exceeds the safety limit.",
        ));
    }
    let mut zip = ZipArchive::new(input)?;
    budget.set(None);
    // ZipArchive indexes entries by name. Reject duplicates before summing
    // sizes or iterating the index, which would silently skip an earlier file.
    if zip.has_duplicate_names() || zip.len() != count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Duplicate ZIP entry names are unsupported.",
        ));
    }
    if members.all()
        && let (Some(total), Some(available)) = (zip.decompressed_size(), available)
        && total > u128::from(available)
    {
        return Err(no_space());
    }
    transfer.checkpoint()?;
    // Also catches overlapping entries and local headers missing from the index.
    zip.validate_header_consistency().map_err(|e| match e {
        zip::result::ZipError::Io(error) => error,
        _ => io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP headers disagree, overlap or omit an entry.",
        ),
    })?;
    for i in 0..zip.len() {
        transfer.checkpoint()?;
        let entry = zip.by_index_data(i)?;
        let name = entry.name()?;
        let path = Path::new(name.as_ref());
        check_zip_entry(path, &entry)?;
        let dir = entry.is_dir();
        let size = entry.size();
        if members.record(path, dir, size, false)? {
            // Take the checked path back from the registry. Keeping the
            // metadata borrow alive would prevent opening the body reader.
            let path = members.last_path();
            // Never silently fall back to unauthenticated ZipCrypto. The
            // checked visitor forces EOF (and thus AES authentication) before
            // returning even a short preview or publishing a staged file.
            if entry.encrypted() && entry.get_metadata().aes_settings().is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Only AES encryption is supported for encrypted ZIP entries.",
                ));
            }
            let options = ZipReadOptions::new().password(password.map(str::as_bytes));
            let mut body = zip
                .by_index_with_options(i, options)
                .map_err(|error| match error {
                    ZipError::InvalidPassword
                    | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => locked(),
                    other => io::Error::from(other),
                })?;
            consumer(path, dir, size, transfer, &mut body)?;
        }
    }
    Ok(())
}

pub(super) fn check_zip_entry(path: &Path, entry: &zip::read::ZipFileEntry<'_>) -> io::Result<()> {
    validate(path)?;
    let kind = entry.unix_mode().unwrap_or_default() & libc::S_IFMT;
    let expected = if entry.is_dir() {
        libc::S_IFDIR
    } else {
        libc::S_IFREG
    };
    if entry.is_symlink() || entry.enclosed_name().is_none() || (kind != 0 && kind != expected) {
        return Err(io::Error::other(
            "Archive links and special files are unsupported.",
        ));
    }
    Ok(())
}

#[test]
fn cancellation_stops_zip_preflight_before_more_header_io() {
    use zip::{ZipWriter, write::SimpleFileOptions};

    struct CancelAfterRead<'a>(io::Cursor<Vec<u8>>, &'a AtomicBool);
    impl Read for CancelAfterRead<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(
                !self.1.swap(true, Ordering::Relaxed),
                "read after cancellation"
            );
            self.0.read(buf)
        }
    }
    impl Seek for CancelAfterRead<'_> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            assert!(!self.1.load(Ordering::Relaxed), "seek after cancellation");
            self.0.seek(pos)
        }
    }

    let root = tempfile::tempdir().unwrap();
    let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
    writer
        .start_file("file", SimpleFileOptions::default())
        .unwrap();
    let cancel = AtomicBool::new(false);
    let input = CancelAfterRead(writer.finish().unwrap(), &cancel);
    let mut transfer = Transfer {
        creation: None,
        reviewed: None,
        cancel: &cancel,
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    let error = unzip(
        input,
        &mut transfer,
        &mut Members::new(None).unwrap(),
        None,
        None,
        &mut |_, _, _, _, _| panic!("callback after cancellation"),
    )
    .unwrap_err();
    assert!(cancel.load(Ordering::Relaxed));
    assert!(error.to_string().contains("cancelled"), "{error}");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

fn write_entry(
    path: PathBuf,
    directory: bool,
    size: u64,
    space: &mut Space,
    transfer: &mut Transfer<'_>,
    input: &mut dyn Read,
) -> io::Result<()> {
    if directory {
        if size != 0 {
            return Err(io::Error::other(
                "An archive folder contains unexpected data.",
            ));
        }
        fs::create_dir_all(path)?;
    } else {
        space.reserve(size)?;
        let file = match File::create_new(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                File::create_new(path)?
            }
            other => other?,
        };
        transfer.copy(input, file, size)?;
    }
    Ok(())
}

// tar reads GNU long names and PAX metadata into memory before yielding an
// entry. Bound those allocations separately from the streamed file payload.
const METADATA_LIMIT: u64 = 1024 * 1024;

struct Limited<'a, R> {
    reader: R,
    budget: &'a Cell<u64>,
}

impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.budget.get().min(buf.len() as u64) as usize;
        if len == 0 && !buf.is_empty() {
            return Err(io::Error::other("TAR entry metadata exceeds 1 MiB."));
        }
        let n = self.reader.read(&mut buf[..len])?;
        self.budget.set(self.budget.get() - n as u64);
        Ok(n)
    }
}

// Keep the read-only browser and extraction on the same validation path.
// The visitor consumes each entry before the parser reads another header.
pub(super) fn visit_tar(
    input: impl Read,
    root: &Path,
    transfer: &mut Transfer<'_>,
    mut visit: impl FnMut(PathBuf, bool, u64, &mut Transfer<'_>, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    let budget = Cell::new(METADATA_LIMIT);
    let mut tar = tar::Archive::new(Limited {
        reader: input,
        budget: &budget,
    });
    for entry in tar.entries()? {
        transfer.checkpoint()?;
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(io::Error::other(
                "Only ordinary files and folders can be extracted from TAR archives.",
            ));
        }
        // A PAX sparse map can be attached to an ordinary file header.
        // Its data contains packed extents, not the logical file contents.
        if let Some(extensions) = entry.pax_extensions()? {
            for field in extensions {
                if field?.key_bytes().starts_with(b"GNU.sparse.") {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Sparse TAR entries are unsupported.",
                    ));
                }
            }
        }
        let size = entry.size();
        let name = entry.path()?;
        // GNU tar commonly prefixes member paths with ./ and includes a
        // directory entry for the archive root itself.
        let path = name.strip_prefix(".").unwrap_or(&name);
        if !path.as_os_str().is_empty() || !kind.is_dir() || size != 0 {
            validate(path)?;
            budget.set(size);
            visit(root.join(path), kind.is_dir(), size, transfer, &mut entry)?;
        }
        budget.set(METADATA_LIMIT);
    }
    // tar::Archive stops at the first zero block. Require the second and
    // consume all padding to force gzip trailer and checksum verification.
    let mut reader = tar.into_inner().reader;
    let mut padding = 0;
    loop {
        let n = transfer.read_chunk(&mut reader)?;
        if n == 0 {
            break;
        }
        if transfer.buffer[..n].iter().any(|&b| b != 0) {
            return Err(io::Error::other(
                "Unexpected data after the TAR end marker.",
            ));
        }
        padding += n;
    }
    if padding < 512 || padding % 512 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Missing TAR end marker.",
        ));
    }
    Ok(())
}
