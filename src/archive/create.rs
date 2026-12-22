//! Traverse pinned directories depth first. A wide selection costs one cursor
//! per open directory rather than a pending path for each child.
use std::{
    ffi::CString,
    fs::{File, Metadata},
    io::{self, BufWriter, Read, Write},
    os::{
        fd::AsFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

use flate2::{Compression, write::GzEncoder};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, statat};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{Format, Transfer, validate};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Level {
    #[default]
    Default,
    Fast,
    Balanced,
}
pub(super) struct Settings<'a> {
    pub(super) sources: &'a [(PathBuf, super::request::Version)],
    pub(super) level: Level,
}
impl Transfer<'_> {
    pub(super) fn level(&self) -> Level {
        self.creation.as_ref().map(|s| s.level).unwrap_or_default()
    }
    pub(super) fn lzma_level(&self) -> u32 {
        if self.level() == Level::Balanced {
            3
        } else {
            1
        }
    }
}

pub(super) fn compress(
    sources: impl Iterator<Item = PathBuf>,
    output: &Path,
    transfer: &mut Transfer<'_>,
) -> io::Result<()> {
    transfer.checkpoint()?;
    let format = Format::of(output)?;
    if !format.can_create(output) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let (parent, name) = super::destination(output)?;
    let destination = parent.metadata()?;
    let (file, stage) =
        crate::job_copy::Stage::create(&crate::job_copy::fd_path(&parent), name, 0o600)?;
    let mut buffered = BufWriter::with_capacity(128 * 1024, &file);
    match format {
        Format::Seven => super::seven::create(sources, &destination, transfer, &mut buffered)?,
        Format::Zip => {
            let mut zip = ZipWriter::new(&mut buffered);
            walk(sources, &destination, transfer, |path, input, meta, t| {
                let name = path.to_str().ok_or_else(|| {
                    io::Error::other(
                        "ZIP creation requires UTF-8 filenames. Save as .tar or .tar.gz instead.",
                    )
                })?;
                if meta.is_dir() {
                    zip.add_directory(name, SimpleFileOptions::default())?;
                } else {
                    zip.start_file(
                        name,
                        SimpleFileOptions::default()
                            .compression_level(match t.level() {
                                Level::Default => None,
                                Level::Fast => Some(1),
                                Level::Balanced => Some(6),
                            })
                            .large_file(meta.len() >= u32::MAX as u64),
                    )?;
                    t.copy(input, &mut zip, meta.len())?;
                }
                Ok(())
            })?;
            zip.finish()?;
        }
        Format::Tar => write_tar(sources, &destination, transfer, &mut buffered)?,
        Format::TarXz => {
            let mut xz = lzma_rust2::XzWriter::new(
                &mut buffered,
                lzma_rust2::XzOptions::with_preset(transfer.lzma_level()),
            )?;
            write_tar(sources, &destination, transfer, &mut xz)?;
            xz.finish()?;
        }
        Format::TarZst | Format::Rar => return Err(io::ErrorKind::Unsupported.into()),
        Format::TarGz => {
            let mut gzip = GzEncoder::new(
                &mut buffered,
                if transfer.level() == Level::Balanced {
                    Compression::default()
                } else {
                    Compression::fast()
                },
            );
            write_tar(sources, &destination, transfer, &mut gzip)?;
            gzip.finish()?;
        }
    }
    buffered.flush()?;
    drop(buffered);
    transfer.checkpoint()?;
    file.sync_all()?;
    transfer.checkpoint()?;
    if let Some(settings) = &transfer.creation {
        for (path, version) in settings.sources {
            transfer.checkpoint()?;
            version.check(path)?;
        }
    }
    stage.publish(&file, &parent, &CString::new(name.as_bytes())?)
}

pub(super) fn walk(
    sources: impl Iterator<Item = PathBuf>,
    destination: &Metadata,
    transfer: &mut Transfer<'_>,
    mut append: impl FnMut(&Path, &File, &Metadata, &mut Transfer<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let mut stack: Vec<Dir> = Vec::new();
    for (i, source) in sources.enumerate() {
        let mut name = PathBuf::from(source.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        let (mut input, mut meta) = open(CWD, &source)?;
        if let Some(settings) = &transfer.creation {
            let (path, version) = settings.sources.get(i).ok_or(io::ErrorKind::InvalidInput)?;
            if path != &source {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            version.check_open(&source, &meta)?;
        }
        'subtree: loop {
            transfer.checkpoint()?;
            validate(&name)?;
            if meta.is_dir() && (meta.dev(), meta.ino()) == (destination.dev(), destination.ino()) {
                return Err(io::Error::other(
                    "Choose a destination outside the selected folder",
                ));
            }
            append(&name, &input, &meta, transfer)?;
            if meta.is_dir() || meta.len() == 0 {
                (transfer.progress)(0, 0);
            }
            if meta.is_dir() {
                stack.push(Dir::new(input)?);
            } else {
                let after = input.metadata()?;
                if (meta.len(), meta.ctime(), meta.ctime_nsec())
                    != (after.len(), after.ctime(), after.ctime_nsec())
                {
                    return Err(io::Error::other(
                        "A file changed while being archived. Try again.",
                    ));
                }
                name.pop();
            }
            (input, meta) = loop {
                let Some(dir) = stack.last_mut() else {
                    break 'subtree;
                };
                if let Some(child) = dir.read() {
                    let child = child?;
                    let bytes = child.file_name().to_bytes();
                    if matches!(bytes, b"." | b"..") {
                        continue;
                    }
                    let leaf = std::ffi::OsStr::from_bytes(bytes);
                    name.push(leaf);
                    break open(dir.fd()?, Path::new(leaf))?;
                }
                stack.pop();
                name.pop();
            };
        }
    }
    Ok(())
}

fn open(parent: impl AsFd, name: &Path) -> io::Result<(File, Metadata)> {
    let item = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let mut flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    match FileType::from_raw_mode(item.st_mode) {
        FileType::Directory => flags |= OFlags::DIRECTORY,
        FileType::RegularFile => (),
        _ => {
            return Err(io::Error::other(
                "Remove links and special files from the selection before compressing.",
            ));
        }
    }
    let file = File::from(openat(parent, name, flags, Mode::empty())?);
    let metadata = file.metadata()?;
    if (metadata.dev(), metadata.ino()) != (item.st_dev, item.st_ino)
        || !(metadata.is_file() || metadata.is_dir())
    {
        return Err(io::Error::other(
            "A selected item changed before it could be opened.",
        ));
    }
    Ok((file, metadata))
}

fn write_tar(
    sources: impl Iterator<Item = PathBuf>,
    destination: &Metadata,
    transfer: &mut Transfer<'_>,
    out: &mut dyn Write,
) -> io::Result<()> {
    let mut tar = tar::Builder::new(out);
    walk(sources, destination, transfer, |name, file, meta, t| {
        let mut header = tar::Header::new_gnu();
        header.set_uid(0);
        header.set_gid(0);
        header.set_mode(meta.mode() & 0o777);
        header.set_mtime(meta.mtime().max(0) as u64);
        if meta.is_dir() {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            tar.append_data(&mut header, name, io::empty())?;
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(meta.len());
            let mut reader = ProgressReader {
                file,
                transfer: t,
                size: meta.len(),
                done: 0,
            };
            let result = tar.append_data(&mut header, name, &mut reader);
            t.checkpoint()?;
            result?;
        }
        Ok(())
    })?;
    tar.finish()
}

// tar::Builder uses io::copy, which retries Interrupted. Stop with an ordinary
// error and translate cancellation back at the job boundary.
struct ProgressReader<'a, 'b> {
    file: &'a File,
    transfer: &'a mut Transfer<'b>,
    size: u64,
    done: u64,
}

impl Read for ProgressReader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.transfer.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Compression cancelled"));
        }
        let n = self.file.read(buf)?;
        self.done += n as u64;
        if self.done > self.size || (n == 0 && self.done != self.size) {
            return Err(io::Error::other(
                "A file changed size while being archived.",
            ));
        }
        if n != 0 {
            (self.transfer.progress)(self.done, self.size);
        }
        Ok(n)
    }
}
