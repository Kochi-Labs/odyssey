//! On-demand image conversion. No header probing takes place when listing
//! a folder or opening its context menu.
mod ui;

pub(crate) use ui::{append_menu, install};

use std::{
    fs::{self, File, Metadata, Permissions},
    io::{self, Seek, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use gtk::{
    gdk_pixbuf::{Pixbuf, PixbufLoader},
    prelude::*,
};
use rustix::fs::{CWD, RenameFlags, renameat_with};

const IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const PIXELS: u64 = 8_000_000;

#[derive(Clone, Copy)]
struct Encoder {
    name: &'static str,
    codec: &'static str,
}

const ENCODERS: &[Encoder] = &[Encoder {
    name: "PNG",
    codec: "png",
}];

impl Encoder {
    fn suggested(&self, original: &Path) -> PathBuf {
        let mut output = original.with_extension(self.codec);
        if output == original {
            let mut stem = original.file_stem().unwrap().to_owned();
            stem.push("-converted.");
            stem.push(self.codec);
            output = original.with_file_name(stem);
        }
        output
    }

    fn accepts(&self, name: &Path) -> bool {
        name.file_name() == Some(name.as_os_str())
            && name
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(self.codec))
    }
}

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn same_object(first: &Metadata, second: &Metadata) -> bool {
    (first.dev(), first.ino()) == (second.dev(), second.ino())
}

fn same_content(first: &Metadata, second: &Metadata) -> bool {
    same_object(first, second)
        && first.len() == second.len()
        && first.modified().ok() == second.modified().ok()
}

// Hold the file open so inode recycling cannot authorize overwriting a
// different file while a dialog or a queued operation is pending.
struct Pinned {
    file: File,
    before: Metadata,
}

impl Pinned {
    fn open(path: &Path, flags: i32) -> io::Result<Self> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | flags)
            .open(path)?;
        let before = file.metadata()?;
        if !before.is_file() {
            return Err(io::Error::other(
                "Choose a regular file. Links and folders cannot be converted or overwritten.",
            ));
        }
        Ok(Self { file, before })
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        let now = fs::symlink_metadata(path)?;
        if !same_content(&self.before, &now)
            || (now.ctime(), now.ctime_nsec()) != (self.before.ctime(), self.before.ctime_nsec())
        {
            return Err(io::Error::other(
                "The file changed. Check the selected image and output name, then try again.",
            ));
        }
        Ok(())
    }
}

struct Source {
    original: PathBuf,
    parent: File,
    image: Pinned,
}

struct Destination {
    name: PathBuf,
    // Captured before the dedicated overwrite confirmation.
    existing: Option<Pinned>,
    encoder: Encoder,
}

// Check the frame header before handing a progressive JPEG to a decoder,
// which can otherwise allocate large coefficient buffers before the first row.
fn dimensions(bytes: &[u8]) -> io::Result<(i32, i32)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Incomplete or corrupt JPEG.");
    let mut data = bytes.strip_prefix(&[0xff, 0xd8]).ok_or_else(invalid)?;
    if !data.ends_with(&[0xff, 0xd9]) {
        return Err(invalid());
    }
    loop {
        data = data.strip_prefix(&[0xff]).ok_or_else(invalid)?;
        while let Some(next) = data.strip_prefix(&[0xff]) {
            data = next;
        }
        let (&marker, rest) = data.split_first().ok_or_else(invalid)?;
        let Some(&[a, b]) = rest.get(..2) else {
            return Err(invalid());
        };
        let length = usize::from(u16::from_be_bytes([a, b]));
        if length < 2 || length > rest.len() {
            return Err(invalid());
        }
        match marker {
            0xc0..=0xc2 => {
                let Some(&[h1, h2, w1, w2]) = rest[..length].get(3..7) else {
                    return Err(invalid());
                };
                let width = u16::from_be_bytes([w1, w2]);
                let height = u16::from_be_bytes([h1, h2]);
                if width == 0 || height == 0 {
                    return Err(invalid());
                }
                if u64::from(width) * u64::from(height) > PIXELS {
                    return Err(io::Error::other("Choose a JPEG up to 8 million pixels."));
                }
                return Ok((i32::from(width), i32::from(height)));
            }
            // Huffman and quantization tables, restart interval, application
            // segments and comments can all precede the frame header.
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => data = &rest[length..],
            _ => return Err(invalid()),
        }
    }
}

impl Source {
    fn open(original: PathBuf) -> io::Result<Self> {
        let parent = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(original.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let image = Pinned::open(&original, 0)?;
        if image.before.len() > IMAGE_BYTES {
            return Err(io::Error::other("Choose a JPEG up to 8 MiB."));
        }
        let mut signature = [0; 3];
        if image.file.read_exact_at(&mut signature, 0).is_err() || signature != [0xff, 0xd8, 0xff] {
            return Err(io::Error::other(
                "This file does not contain a JPEG image. Choose a JPEG to convert to PNG.",
            ));
        }
        Ok(Self {
            original,
            parent,
            image,
        })
    }

    fn decode(&self, cancel: &AtomicBool) -> io::Result<Pixbuf> {
        let mut bytes = vec![0; self.image.before.len() as usize];
        self.image.file.read_exact_at(&mut bytes, 0)?;
        let size = dimensions(&bytes)?;
        let loader = PixbufLoader::with_type("jpeg").map_err(io::Error::other)?;
        let written = bytes.chunks(64 * 1024).try_for_each(|chunk| {
            check(cancel)?;
            loader.write(chunk).map_err(io::Error::other)
        });
        let finished = loader.close();
        written?;
        finished.map_err(io::Error::other)?;
        let image = loader
            .pixbuf()
            .filter(|p| (p.width(), p.height()) == size)
            .ok_or_else(|| io::Error::other("Invalid JPEG image."))?;
        image
            .apply_embedded_orientation()
            .ok_or_else(|| io::Error::other("Could not apply image orientation."))
    }

    fn recheck(&self) -> io::Result<()> {
        if !same_object(
            &self.parent.metadata()?,
            &fs::metadata(self.original.parent().unwrap())?,
        ) {
            return Err(io::Error::other(
                "The containing folder changed. Select the image again.",
            ));
        }
        self.image.check(&self.original)
    }

    fn destination(&self, name: PathBuf, encoder: Encoder) -> io::Result<Destination> {
        if !encoder.accepts(&name) {
            return Err(io::Error::other("Choose one filename ending in .png."));
        }
        let existing = match Pinned::open(&fd_path(&self.parent).join(&name), libc::O_PATH) {
            Ok(target) if same_object(&self.image.before, &target.before) => {
                return Err(io::Error::other(
                    "Choose a different output name. This name points to the original image.",
                ));
            }
            Ok(target) => Some(target),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Destination {
            name,
            existing,
            encoder,
        })
    }

    fn convert(
        &self,
        target: &Destination,
        replace: bool,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> io::Result<()> {
        check(cancel)?;
        self.recheck()?;
        let image = self.decode(cancel)?;
        let width = image.width();
        let height = image.height();
        check(cancel)?;
        let encoded = image
            .save_to_bufferv(target.encoder.codec, &[])
            .map_err(io::Error::other)?;
        drop(image);
        check(cancel)?;

        let stage = Stage::create(&self.parent)?;
        let mut output = stage.new_image()?;
        let mut written = 0;
        for chunk in encoded.chunks(128 * 1024) {
            check(cancel)?;
            output.write_all(chunk)?;
            written += chunk.len();
            progress(written as u64, encoded.len() as u64);
        }
        drop(encoded);
        output.as_file().sync_all()?;
        check(cancel)?;
        // Keep the validated inode open through publication and retirement,
        // including when closing the temporary path after an exchange.
        let published = output.as_file().try_clone()?;
        let validated = published.metadata()?;
        output.rewind()?;
        // Verify the saved bytes by decoding the temporary file.
        let verified = Pixbuf::from_read(published.try_clone()?).map_err(io::Error::other)?;
        if (verified.width(), verified.height()) != (width, height) {
            return Err(io::Error::other(
                "Converted image dimensions did not match.",
            ));
        }
        drop(verified);
        let destination = fd_path(&self.parent).join(&target.name);
        self.recheck()?;
        if !same_content(&validated, &fs::symlink_metadata(output.path())?) {
            return Err(io::Error::other("The temporary PNG changed. Try again."));
        }
        if let Some(existing) = &target.existing {
            existing.check(&destination)?;
            check(cancel)?;
            // Keep the displaced file until we know the reviewed inode was
            // swapped out. A concurrent replacement must never be discarded.
            renameat_with(CWD, output.path(), CWD, &destination, RenameFlags::EXCHANGE)?;
            if !fs::symlink_metadata(output.path())
                .is_ok_and(|after| same_content(&existing.before, &after))
            {
                let recovery = self
                    .original
                    .with_file_name(stage.path.file_name().unwrap())
                    .join(output.path().file_name().unwrap());
                output.disable_cleanup(true);
                return Err(io::Error::other(format!(
                    "The destination changed during publication. The original was kept. The displaced file is at {}.",
                    recovery.display()
                )));
            }
            output.close().map_err(|error| {
                io::Error::other(format!(
                    "PNG saved and original kept. Could not clean up the overwritten file. {error}"
                ))
            })?;
        } else {
            check(cancel)?;
            renameat_with(
                CWD,
                output.path(),
                CWD,
                &destination,
                RenameFlags::NOREPLACE,
            )?;
            output.disable_cleanup(true);
        }
        drop(stage);
        if replace {
            self.retire(&destination, &validated, cancel)
                .map_err(|error| {
                    io::Error::other(format!(
                        "PNG saved. Original kept because it could not be moved to Trash. {error}"
                    ))
                })?;
        }
        Ok(())
    }

    fn retire(&self, destination: &Path, output: &Metadata, cancel: &AtomicBool) -> io::Result<()> {
        if !same_content(output, &fs::symlink_metadata(destination)?) {
            return Err(io::Error::other("The new image was moved or replaced."));
        }
        self.recheck()?;
        check(cancel)?;
        crate::trash::move_to_trash(&self.original)
    }
}

// Pin the staging directory too. A writable parent can admit renames of the
// directory even when nobody else can modify the temporary image inside it.
struct Stage {
    path: PathBuf,
    directory: File,
}

impl Stage {
    fn create(parent: &File) -> io::Result<Self> {
        // Avoid recursive deletion by pathname if this directory gets moved.
        let path = tempfile::Builder::new()
            .prefix(".odyssey-convert-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let directory = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&path)?;
        Ok(Self { path, directory })
    }

    fn new_image(&self) -> io::Result<tempfile::NamedTempFile> {
        let meta = self.directory.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "The destination cannot protect a temporary image.",
            ));
        }
        let file = tempfile::NamedTempFile::new_in(fd_path(&self.directory))?;
        if meta.mode() & 0o011 != 0 && file.as_file().metadata()?.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "The temporary file is writable by others.",
            ));
        }
        Ok(file)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let (Ok(named), Ok(pinned)) =
            (fs::symlink_metadata(&self.path), self.directory.metadata())
            && same_object(&named, &pinned)
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

#[cfg(test)]
mod tests;
