//! Bounded 7z adapter. Only Odyssey's own validated visitors may write files.
//! The codec receives neither the output directory nor a filesystem path.
mod volumes;
use super::{Transfer, create::walk, validate};
use sevenz_rust2::{
    ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderMethod, Password,
    encoder_options::Lzma2Options,
};
use std::{
    collections::HashSet,
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use volumes::Volumes;
pub(super) use volumes::snapshot;

// The library applies this limit to the header and each decoder separately.
const MEMORY_KIB: usize = 32 * 1024;

struct Input<'a> {
    file: &'a File,
    cancel: &'a AtomicBool,
    volumes: Option<Volumes>,
}

impl Input<'_> {
    fn finish(self) -> io::Result<()> {
        self.check()?;
        if let Some(parts) = self.volumes {
            parts.verify()?;
        }
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            // read_exact would retry Interrupted.
            return Err(io::Error::other("7z operation cancelled."));
        }
        Ok(())
    }
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        match &mut self.volumes {
            Some(parts) => parts.read(buf),
            None => self.file.read(buf),
        }
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check()?;
        match &mut self.volumes {
            Some(parts) => parts.seek(position),
            None => self.file.seek(position),
        }
    }
}

fn error(e: sevenz_rust2::Error) -> io::Error {
    use sevenz_rust2::Error;
    match e {
        Error::Io(e, _) => e,
        Error::PasswordRequired | Error::MaybeBadPassword(_) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "A valid 7z password is required.",
        ),
        Error::MaxMemLimited { .. } => {
            io::Error::other("The 7z header or decoder exceeds the memory limit.")
        }
        Error::UnsupportedCompressionMethod(_) | Error::Unsupported(_) => io::Error::new(
            io::ErrorKind::Unsupported,
            "Unsupported 7z compression method.",
        ),
        _ => io::Error::new(io::ErrorKind::InvalidData, "Invalid or damaged 7z archive."),
    }
}

// Decode failures must unwind only the private operation, never terminate the
// shared worker. No reader or temporary output is reused after an unwind.
fn decode<T>(operation: impl FnOnce() -> Result<T, sevenz_rust2::Error>) -> io::Result<T> {
    catch_unwind(AssertUnwindSafe(operation))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid 7z structure."))?
        .map_err(error)
}

fn check_entry(entry: &ArchiveEntry) -> io::Result<()> {
    validate(Path::new(&entry.name))?;
    // 7-Zip stores Unix st_mode in the upper word of the DOS attributes.
    // Also reject DOS device and reparse-point attributes, and deletion records.
    let attr = entry.windows_attributes;
    let ty = (attr >> 16) & libc::S_IFMT;
    let expected = if entry.is_directory {
        libc::S_IFDIR
    } else {
        libc::S_IFREG
    };
    if entry.is_anti_item
        || attr & (0x40 | 0x400) != 0
        || (ty != 0 && ty != expected)
        || (entry.is_directory && (entry.has_stream || entry.size != 0))
        || (!entry.is_directory && entry.name.ends_with('/'))
    {
        return Err(io::Error::other(
            "Only regular files and folders are supported in 7z archives.",
        ));
    }
    Ok(())
}

fn open<'a>(
    source: &Path,
    file: &'a File,
    password: Option<&str>,
    cancel: &'a AtomicBool,
) -> io::Result<ArchiveReader<Input<'a>>> {
    let input = Input {
        file,
        cancel,
        volumes: Volumes::open(source, file, cancel)?,
    };
    input.check()?;
    let mut reader = decode(|| {
        ArchiveReader::new_with_memory_limit(
            input,
            password.map(Password::new).unwrap_or_default(),
            MEMORY_KIB,
        )
    })?;
    reader.set_thread_count(1);
    let archive = reader.archive();
    // The library's per-dictionary limit can otherwise multiply by four for
    // multi-stream blocks. Do not enable those payload decoders on this path.
    for block in &archive.blocks {
        let models = block
            .coders
            .iter()
            .filter(|c| {
                matches!(
                    c.encoder_method_id(),
                    EncoderMethod::ID_LZMA | EncoderMethod::ID_LZMA2
                )
            })
            .count();
        if models > 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Multiple 7z dictionaries in one block are unsupported.",
            ));
        }
    }
    for (id, entry) in archive.files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        check_entry(entry)?;
        if entry.has_stream && !entry.has_crc && archive.is_file_encrypted(id) {
            let checked = archive
                .stream_map
                .file_block_index
                .get(id)
                .copied()
                .flatten()
                .and_then(|block| archive.blocks.get(block))
                .is_some_and(|block| block.has_crc);
            if !checked {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Encrypted 7z file has no integrity check.",
                ));
            }
        }
    }
    Ok(reader)
}

pub(super) fn list(
    source: &Path,
    file: &File,
    password: Option<&str>,
    cancel: &AtomicBool,
    mut visit: impl FnMut(&Path, bool, u64) -> io::Result<()>,
) -> io::Result<()> {
    let reader = open(source, file, password, cancel)?;
    for entry in &reader.archive().files {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        visit(Path::new(&entry.name), entry.is_directory, entry.size)?;
    }
    reader.into_inner().finish()
}

pub(super) fn visit(
    source: &Path,
    file: &File,
    password: Option<&str>,
    transfer: &mut Transfer<'_>,
    mut visit: impl FnMut(PathBuf, bool, u64, &mut Transfer<'_>, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = open(source, file, password, transfer.cancel)?;
    if let Some(expected) = transfer.reviewed {
        expected.check_open(source, &file.metadata()?)?;
    }
    // Solid streams must drain preceding entries. Callers charge skipped bytes
    // to the same budget as sequential TAR data.
    let result = decode(|| {
        reader.for_each_entries(|entry, data| {
            transfer.checkpoint()?;
            visit(
                PathBuf::from(&entry.name),
                entry.is_directory,
                entry.size,
                transfer,
                data,
            )?;
            Ok(true)
        })
    });
    transfer.checkpoint()?;
    result?;
    reader.into_inner().finish()?;
    if let Some(expected) = transfer.reviewed {
        expected.check_open(source, &file.metadata()?)?;
    }
    Ok(())
}

struct Source<'a, 'b> {
    file: &'a File,
    transfer: &'a mut Transfer<'b>,
    done: u64,
    size: u64,
}

impl Read for Source<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer.checkpoint()?;
        let n = self.file.read(buf)?;
        self.done += n as u64;
        if self.done > self.size || (n == 0 && self.done != self.size) {
            return Err(io::Error::other(
                "The file changed while creating the archive.",
            ));
        }
        if n != 0 {
            (self.transfer.progress)(self.done, self.size);
        }
        Ok(n)
    }
}

pub(super) fn create(
    sources: impl Iterator<Item = PathBuf>,
    destination: &Metadata,
    transfer: &mut Transfer<'_>,
    output: impl Write + Seek,
) -> io::Result<()> {
    let mut writer = ArchiveWriter::new(output).map_err(error)?;
    // ArchiveWriter retains all headers until finish(). Bound them separately
    // from payloads and never materialize a second set of source files.
    let mut names = HashSet::new();
    let mut name_bytes = 0;
    let mut compress = None;
    walk(sources, destination, transfer, |path, file, meta, t| {
        let name = path
            .to_str()
            .ok_or_else(|| io::Error::other("7z requires UTF-8 names. Save as TAR instead."))?;
        name_bytes += name.len();
        if names.len() >= 10_000
            || name_bytes > 2 * 1024 * 1024
            || name.len() > 4096
            || path.components().count() > 128
        {
            return Err(io::Error::other(
                "Selection exceeds 7z creation limits. Save as TAR instead.",
            ));
        }
        if !names.insert(name.to_owned()) {
            return Err(io::Error::other("Duplicate 7z entry names."));
        }
        let entry = if meta.is_dir() {
            ArchiveEntry::new_directory(name)
        } else {
            ArchiveEntry::new_file(name)
        };
        let data = if meta.is_dir() || meta.len() == 0 {
            None
        } else {
            // Each non-solid block gets its own encoder. Avoid allocating a
            // dictionary for tiny files that gain little from compression.
            let use_lzma = meta.len() >= 4096;
            if compress != Some(use_lzma) {
                let method = if use_lzma {
                    Lzma2Options::from_level(t.lzma_level()).into()
                } else {
                    EncoderMethod::COPY.into()
                };
                writer.set_content_methods(vec![method]);
                compress = Some(use_lzma);
            }
            Some(Source {
                file,
                transfer: t,
                done: 0,
                size: meta.len(),
            })
        };
        writer.push_archive_entry(entry, data).map_err(error)?;
        Ok(())
    })?;
    transfer.checkpoint()?;
    writer.finish()?;
    transfer.checkpoint()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn streams_and_lists_files_without_opening_member_paths() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("data");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("empty"), []).unwrap();
        fs::write(folder.join("small"), b"contents").unwrap();
        fs::write(folder.join("large"), [b'x'; 8192]).unwrap();
        let archive = tempfile::tempfile().unwrap();
        let cancel = AtomicBool::new(false);
        let mut transfer = Transfer {
            creation: None,
            reviewed: None,
            cancel: &cancel,
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        };
        create(
            [folder].into_iter(),
            &dir.path().metadata().unwrap(),
            &mut transfer,
            &archive,
        )
        .unwrap();
        let mut count = 0;
        list(Path::new("one.7z"), &archive, None, &cancel, |_, _, _| {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 4);
        let mut visited = 0;
        visit(
            Path::new("one.7z"),
            &archive,
            None,
            &mut transfer,
            |path, dir, size, _, input| {
                let mut bytes = Vec::new();
                input.read_to_end(&mut bytes)?;
                assert_eq!(size, bytes.len() as u64);
                match path.to_str().unwrap() {
                    "data" => assert!(dir),
                    "data/empty" => assert!(bytes.is_empty()),
                    "data/small" => assert_eq!(bytes, b"contents"),
                    "data/large" => assert_eq!(bytes, [b'x'; 8192]),
                    _ => panic!("unexpected path"),
                }
                visited += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(visited, count);
        archive
            .set_len(archive.metadata().unwrap().len() - 1)
            .unwrap();
        assert!(
            list(Path::new("one.7z"), &archive, None, &cancel, |_, _, _| Ok(
                ()
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_anti_items_links_and_devices() {
        let mut entry = ArchiveEntry::new_file("../outside");
        assert!(check_entry(&entry).is_err());
        entry.name = "inside".to_owned();
        entry.is_anti_item = true;
        assert!(check_entry(&entry).is_err());
        entry.is_anti_item = false;
        for attr in [0x40, 0x400, libc::S_IFLNK << 16, libc::S_IFIFO << 16] {
            entry.windows_attributes = attr;
            assert!(check_entry(&entry).is_err());
        }
    }
}
