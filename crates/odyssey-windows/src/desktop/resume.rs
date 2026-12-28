//! Explicit byte-copy for one file, including UNC and mapped drive sources.
//! Keep the partial in the destination, with a receipt in its own name. A
//! cancelled copy needs neither a database nor an open handle to resume.
use super::{Reply, io_error, journal, preview};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE},
        Storage::FileSystem::*,
    },
    core::HSTRING,
};

const BLOCK: usize = 256 * 1024;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// Hold each directory without FILE_SHARE_DELETE, from the root down. Reject
// junctions and stream paths so the local publish cannot cross filesystems.
fn pin(folder: &Path) -> io::Result<Vec<File>> {
    let mut path = PathBuf::new();
    let mut held = Vec::new();
    for part in folder.components() {
        path.push(part);
        match part {
            Component::Prefix(prefix)
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(..)) =>
            {
                continue;
            }
            Component::RootDir => (),
            Component::Normal(s) if !s.to_string_lossy().contains([':', '*', '?']) => (),
            _ => return Err(invalid("Choose an absolute drive or network path.")),
        }
        if held.len() >= 256 {
            return Err(invalid("This folder is too deeply nested to lock safely."));
        }
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(invalid("Resumable copy cannot follow a link or junction."));
        }
        held.push(file);
    }
    Ok(held)
}

#[derive(PartialEq, Debug)]
struct Stamp {
    volume: u32,
    index: u64,
    len: u64,
    written: u64,
    created: u64,
}

fn stamp(file: &File, stage: bool) -> io::Result<Stamp> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = HANDLE(file.as_raw_handle());
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(invalid("Choose a regular file on disk."));
    }
    unsafe { GetFileInformationByHandle(handle, &mut info)? };
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (stage && info.nNumberOfLinks != 1)
    {
        return Err(invalid(
            "Expected a regular file and a private partial copy.",
        ));
    }
    let pair = |hi, lo| u64::from(hi) << 32 | u64::from(lo);
    let index = pair(info.nFileIndexHigh, info.nFileIndexLow);
    if index == 0 {
        return Err(invalid("This drive cannot identify the file reliably."));
    }
    Ok(Stamp {
        volume: info.dwVolumeSerialNumber,
        index,
        len: pair(info.nFileSizeHigh, info.nFileSizeLow),
        written: pair(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        ),
        created: pair(
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        ),
    })
}

fn partial(folder: &Path, prefix: &str) -> io::Result<Option<PathBuf>> {
    let mask = folder.join(format!("{prefix}*.part"));
    let mut data = WIN32_FIND_DATAW::default();
    let handle = match unsafe { FindFirstFileW(&HSTRING::from(mask.as_os_str()), &mut data) } {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let end = data
        .cFileName
        .iter()
        .position(|x| *x == 0)
        .unwrap_or(data.cFileName.len());
    let found = String::from_utf16(&data.cFileName[..end]);
    let next = unsafe { FindNextFileW(handle, &mut data) };
    unsafe { FindClose(handle)? };
    match next {
        Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => (),
        Err(e) => return Err(e.into()),
        Ok(_) => {
            return Err(invalid(
                "Multiple partial copies found. Review them before retrying.",
            ));
        }
    }
    let found = found.map_err(|_| invalid("Invalid partial filename."))?;
    if !found
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(".part"))
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(invalid(
            "Unexpected partial filename. Review the destination.",
        ));
    }
    Ok(Some(folder.join(found)))
}

fn open_stage(folder: &Path, path: &Path, source: &Stamp) -> io::Result<File> {
    let mut hash = Sha256::new();
    for unit in path.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    let key = format!("{:x}", hash.finalize());
    let prefix = format!(".odyssey-{}-", &key[..24]);
    let prior = partial(folder, &prefix)?;
    let start = folder.join(format!("{prefix}starting"));
    let stage = File::options()
        .read(true)
        .write(true)
        .access_mode(FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | DELETE.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .create_new(prior.is_none())
        .open(prior.as_ref().unwrap_or(&start))?;
    let id = stamp(&stage, true)?;
    // Only the stage volume and file number are stable across writes.
    let mut hash = Sha256::new();
    hash.update(key);
    hash.update(source.volume.to_le_bytes());
    for field in [
        source.index,
        source.len,
        source.written,
        source.created,
        id.index,
    ] {
        hash.update(field.to_le_bytes());
    }
    hash.update(id.volume.to_le_bytes());
    let proof = format!("{:x}", hash.finalize());
    let expected = folder.join(format!("{prefix}{}.part", &proof[..32]));
    if let Some(prior) = prior {
        if prior != expected || id.len > source.len {
            return Err(invalid(
                "The source or partial copy changed. Review the .part file before retrying.",
            ));
        }
    } else {
        if partial(folder, &prefix)?.is_some() {
            return Err(invalid(
                "Another partial copy appeared. Review the destination.",
            ));
        }
        journal::rename_open(&stage, &expected)?;
    }
    Ok(stage)
}

fn run(path: &Path, folder: &Path, mut stopped: impl FnMut() -> bool) -> io::Result<bool> {
    if !path.is_absolute() || !folder.is_absolute() || !preview::local(folder) {
        return Err(invalid("Choose a file and a local destination folder."));
    }
    let name = path
        .file_name()
        .ok_or_else(|| invalid("Choose a regular file."))?;
    if name.to_string_lossy().contains([':', '*', '?'])
        || name.to_string_lossy().ends_with(['.', ' '])
    {
        return Err(invalid(
            "Choose a regular file without an alternate stream.",
        ));
    }
    let _origin = pin(path.parent().ok_or_else(|| invalid("Select a file."))?)?;
    let _dest = pin(folder)?;
    let target = folder.join(name);
    match fs::symlink_metadata(&target) {
        Ok(_) => return Err(invalid("A destination with this name already exists.")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut input = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(path)?;
    let source = stamp(&input, false)?;
    let mut output = open_stage(folder, path, &source)?;
    let saved = output.metadata()?.len();
    let mut bytes = vec![0; BLOCK];
    let mut check = vec![0; BLOCK];
    let mut digest = Sha256::new();
    let mut pos = 0;
    while pos < source.len {
        if stopped() {
            output.sync_all()?;
            return Ok(false);
        }
        let limit = if pos < saved { saved } else { source.len };
        let n = (limit - pos).min(BLOCK as u64) as usize;
        input.read_exact(&mut bytes[..n])?;
        if pos < saved {
            output.read_exact(&mut check[..n])?;
            if bytes[..n] != check[..n] {
                return Err(invalid(
                    "The partial copy differs from the source. No bytes were appended.",
                ));
            }
        } else {
            output.write_all(&bytes[..n])?;
        }
        digest.update(&bytes[..n]);
        pos += n as u64;
    }
    output.sync_all()?;
    output.rewind()?;
    let mut written = Sha256::new();
    while pos > 0 {
        if stopped() {
            return Ok(false);
        }
        let n = pos.min(BLOCK as u64) as usize;
        output.read_exact(&mut check[..n])?;
        written.update(&check[..n]);
        pos -= n as u64;
    }
    if digest.finalize() != written.finalize()
        || stamp(&output, true)?.len != source.len
        || stamp(&input, false)? != source
    {
        return Err(invalid("Verification failed. The file was not published."));
    }
    if stopped() {
        return Ok(false);
    }
    journal::rename_open(&output, &target)?;
    Ok(true)
}

pub(super) fn copy(
    source: &Path,
    destination: &Path,
    cancel: &AtomicBool,
) -> windows::core::Result<Reply> {
    let finished = run(source, destination, || cancel.load(Ordering::Relaxed)).map_err(io_error)?;
    Ok(Reply::Done(if finished {
        "Copied and verified 1 file".into()
    } else {
        "Copy paused. Choose the same file and destination to resume.".into()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(test: impl FnOnce(&Path, &Path, &Path) -> io::Result<()>) -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("resume Ω {:?}", unsafe {
            windows::Win32::System::Com::CoCreateGuid()?
        }));
        fs::create_dir(&root)?;
        let folder = root.join("output");
        fs::create_dir(&folder)?;
        let source = root.join("example Ω.bin");
        fs::write(&source, vec![42; BLOCK * 2 + 11])?;
        let target = folder.join(source.file_name().unwrap());
        let result = test(&source, &folder, &target);
        fs::remove_dir_all(root)?;
        result
    }

    fn pause(source: &Path, folder: &Path) -> io::Result<PathBuf> {
        let mut blocks = 0;
        assert!(!run(source, folder, || {
            blocks += 1;
            blocks == 2
        })?);
        let path = fs::read_dir(folder)?.next().unwrap()?.path();
        assert_eq!(path.extension().unwrap(), "part");
        assert_eq!(fs::metadata(&path)?.len(), BLOCK as u64);
        Ok(path)
    }

    #[test]
    fn survives_cancellation_and_publishes_verified_bytes() -> io::Result<()> {
        fixture(|source, folder, target| {
            let saved = pause(source, folder)?;
            assert!(!target.exists());
            assert!(run(source, folder, || false)?);
            assert!(!saved.exists());
            assert_eq!(fs::read(target)?, fs::read(source)?);
            Ok(())
        })
    }

    #[test]
    fn rejects_corrupt_prefix_without_appending_or_truncating() -> io::Result<()> {
        fixture(|source, folder, target| {
            let saved = pause(source, folder)?;
            fs::write(&saved, vec![43; BLOCK])?;
            assert!(run(source, folder, || false).is_err());
            assert_eq!(fs::read(&saved)?, vec![43; BLOCK]);
            assert!(!target.exists());
            Ok(())
        })
    }

    #[test]
    fn refuses_changed_source_even_when_prefix_matches() -> io::Result<()> {
        fixture(|source, folder, target| {
            let saved = pause(source, folder)?;
            File::options()
                .append(true)
                .open(source)?
                .write_all(b"change")?;
            assert!(run(source, folder, || false).is_err());
            assert_eq!(fs::metadata(saved)?.len(), BLOCK as u64);
            assert!(!target.exists());
            Ok(())
        })
    }

    #[test]
    fn rejects_replacement_and_shared_stage() -> io::Result<()> {
        fixture(|source, folder, target| {
            let saved = pause(source, folder)?;
            let other = folder.join("other");
            fs::hard_link(&saved, &other)?;
            assert!(run(source, folder, || false).is_err());
            fs::remove_file(&saved)?;
            fs::copy(&other, &saved)?;
            assert!(run(source, folder, || false).is_err());
            assert_eq!(fs::read(other)?, fs::read(saved)?);
            assert!(!target.exists());
            Ok(())
        })
    }

    #[test]
    fn refuses_streams_and_folder_sources() -> io::Result<()> {
        fixture(|source, folder, target| {
            let stream = source.with_file_name("example Ω.bin:stream");
            assert!(run(&stream, folder, || false).is_err());
            assert!(run(folder, folder, || false).is_err());
            assert!(!target.exists());
            assert_eq!(fs::read_dir(folder)?.count(), 0);
            Ok(())
        })
    }

    #[test]
    fn publication_does_not_replace_a_concurrent_arrival() -> io::Result<()> {
        fixture(|source, folder, target| {
            let mut created = false;
            assert!(
                run(source, folder, || {
                    if !created {
                        fs::write(target, b"original").unwrap();
                        created = true;
                    }
                    false
                })
                .is_err()
            );
            assert_eq!(fs::read(target)?, b"original");
            assert_eq!(fs::metadata(source)?.len(), (2 * BLOCK + 11) as u64);
            Ok(())
        })
    }
}
