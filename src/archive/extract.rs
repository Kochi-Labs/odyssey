//! Decode into a private directory. Only ordinary files and directories are
//! created, with no permission bits, owners or links inherited from headers.
use super::{Format, Transfer, regular, validate};
use crate::job_copy::fd_path;
use flate2::read::MultiGzDecoder;
use rustix::fs::{CWD, RenameFlags, renameat_with, statvfs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    cell::Cell,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

pub(super) fn extract(source: &Path, output: &Path, transfer: &mut Transfer<'_>) -> io::Result<()> {
    transfer.checkpoint()?;
    let format = Format::of(source)?;
    let input = regular(source)?;
    let before = input.metadata()?;
    let (parent, name) = super::destination(output)?;
    let private = PrivateStage::new(&parent)?;
    let stage = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(fd_path(&private.dir))?;
    let root = stage.path();
    let mut space = Space::at(root)?;
    match format {
        Format::Zip => unzip(&input, root, transfer, &mut space)?,
        Format::Tar => untar(BufReader::new(&input), root, transfer, &mut space)?,
        Format::TarGz => untar(MultiGzDecoder::new(&input), root, transfer, &mut space)?,
    }
    transfer.checkpoint()?;
    let after = input.metadata()?;
    if (before.len(), before.ctime(), before.ctime_nsec())
        != (after.len(), after.ctime(), after.ctime_nsec())
    {
        return Err(io::Error::other(
            "Archive changed during extraction. Try again.",
        ));
    }
    renameat_with(CWD, root, &parent, name, RenameFlags::NOREPLACE)?;
    let _ = stage.keep();
    Ok(())
}

// The destination may be shared. Pin a private outer directory so moving
// or substituting its name cannot redirect writes, publication or cleanup.
struct PrivateStage {
    path: PathBuf,
    dir: File,
}

impl PrivateStage {
    fn new(parent: &File) -> io::Result<Self> {
        let path = tempfile::Builder::new()
            .prefix(".odyssey-extract-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&path)?;
        let stage = Self { path, dir };
        let meta = stage.dir.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "Destination cannot protect a private extraction folder.",
            ));
        }
        Ok(stage)
    }
}

impl Drop for PrivateStage {
    fn drop(&mut self) {
        if let (Ok(named), Ok(held)) = (self.path.symlink_metadata(), self.dir.metadata())
            && (named.dev(), named.ino()) == (held.dev(), held.ino())
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

// A single filesystem query per job. Quotas, other writers and block rounding
// may still cause an ordinary write error, which discards the staged tree.
pub(super) struct Space(pub(super) Option<u64>);

impl Space {
    fn at(path: &Path) -> io::Result<Self> {
        let info = statvfs(path)?;
        Ok(Self(
            (info.f_blocks != 0).then(|| info.f_bavail.saturating_mul(info.f_frsize)),
        ))
    }

    pub(super) fn reserve(&mut self, size: u64) -> io::Result<()> {
        if let Some(remaining) = &mut self.0 {
            *remaining = remaining.checked_sub(size).ok_or_else(no_space)?;
        }
        Ok(())
    }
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
        self.reader.read(buf)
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
    root: &Path,
    transfer: &mut Transfer<'_>,
    space: &mut Space,
) -> io::Result<()> {
    let input = ZipInput {
        reader: BufReader::new(input),
        cancel: transfer.cancel,
    };
    let result = unzip_entries(input, root, transfer, space);
    // Restore the job queue's cancellation signal outside the ZIP reader.
    transfer.checkpoint()?;
    result
}

fn unzip_entries(
    input: impl Read + Seek,
    root: &Path,
    transfer: &mut Transfer<'_>,
    space: &mut Space,
) -> io::Result<()> {
    let mut zip = ZipArchive::new(input)?;
    // ZipArchive indexes entries by name. Reject duplicates before summing
    // sizes or iterating the index, which would silently skip an earlier file.
    if zip.has_duplicate_names() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Duplicate ZIP entry names are unsupported.",
        ));
    }
    if let (Some(total), Some(available)) = (zip.decompressed_size(), space.0)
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
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?;
        let path = Path::new(name.as_ref());
        validate(path)?;
        let kind = entry.unix_mode().unwrap_or_default() & libc::S_IFMT;
        let dir = entry.is_dir();
        if entry.is_symlink()
            || entry.enclosed_name().is_none()
            || (kind != 0 && kind != if dir { libc::S_IFDIR } else { libc::S_IFREG })
        {
            return Err(io::Error::other(
                "Archive links and special files are unsupported.",
            ));
        }
        let size = entry.size();
        write_entry(root.join(path), dir, size, space, transfer, &mut entry)?;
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
        cancel: &cancel,
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    let error = unzip(input, root.path(), &mut transfer, &mut Space(None)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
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
        fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        transfer.copy(input, File::create_new(path)?, size)?;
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

fn untar(
    input: impl Read,
    root: &Path,
    transfer: &mut Transfer<'_>,
    space: &mut Space,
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
            write_entry(
                root.join(path),
                kind.is_dir(),
                size,
                space,
                transfer,
                &mut entry,
            )?;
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
