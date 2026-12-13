use std::{
    ffi::{CString, OsStr},
    fs::{self, File},
    io::{self, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use gtk::{gio, prelude::*};
use rustix::fs::{Access, AtFlags, accessat};

use super::Format;
use crate::{
    edit::valid_name,
    job_copy::{Stage, fd_path},
};

pub(super) fn writable(path: &Path) -> io::Result<File> {
    let folder = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(path)?;
    accessat(
        &folder,
        ".",
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )?;
    Ok(folder)
}

pub(super) struct Pending {
    stage: Stage,
    pub file: File,
    folder: File,
    name: CString,
}

impl Pending {
    pub fn new(folder: File, name: &str) -> io::Result<Self> {
        if !valid_name(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let pinned = fd_path(&folder);
        match fs::symlink_metadata(pinned.join(name)) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let (file, stage) = Stage::create(&pinned, OsStr::new(name), 0o600)?;
        Ok(Self {
            file,
            stage,
            folder,
            name: CString::new(name)?,
        })
    }

    pub fn finish(self, format: Format, cancel: &gio::Cancellable) -> io::Result<()> {
        check(cancel)?;
        // Inspect the staged descriptor before publication. Neither validation
        // path decodes a raster or collects a whole clipboard payload in RAM.
        let mut reader = BufReader::new(File::open(fd_path(&self.file))?);
        match format {
            Format::Text => text(&mut reader, cancel)?,
            Format::Png => png(&mut reader, cancel)?,
        }
        check(cancel)?;
        self.stage.publish(&self.file, &self.folder, &self.name)
    }
}

fn check(cancel: &gio::Cancellable) -> io::Result<()> {
    cancel.set_error_if_cancelled().map_err(io::Error::other)
}

fn text(reader: &mut impl Read, cancel: &gio::Cancellable) -> io::Result<()> {
    let mut buf = [0; 64 * 1024];
    let mut tail = 0;
    loop {
        check(cancel)?;
        let read = reader.read(&mut buf[tail..])?;
        if read == 0 && tail == 0 {
            return Ok(());
        }
        let end = tail + read;
        match std::str::from_utf8(&buf[..end]) {
            Ok(_) => tail = 0,
            Err(err) if read != 0 && err.error_len().is_none() => {
                buf.copy_within(err.valid_up_to()..end, 0);
                tail = end - err.valid_up_to();
            }
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Clipboard text is incomplete or is not UTF-8.",
                ));
            }
        }
    }
}

fn png(reader: &mut impl Read, cancel: &gio::Cancellable) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Clipboard data is not a complete PNG image.",
        )
    };
    let mut header = [0; 8];
    reader.read_exact(&mut header)?;
    if &header != b"\x89PNG\r\n\x1a\n" {
        return Err(invalid());
    }
    let mut first = true;
    let mut image_data = false;
    let mut buf = [0; 64 * 1024];
    loop {
        check(cancel)?;
        reader.read_exact(&mut header)?;
        let mut remaining = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let kind = &header[4..];
        if first != (kind == b"IHDR")
            || (first && remaining != 13)
            || (kind == b"IEND" && (remaining != 0 || !image_data))
        {
            return Err(invalid());
        }
        first = false;
        let mut crc = crc32fast::Hasher::new();
        crc.update(kind);
        while remaining != 0 {
            check(cancel)?;
            let len = remaining.min(buf.len());
            reader.read_exact(&mut buf[..len])?;
            crc.update(&buf[..len]);
            remaining -= len;
        }
        let mut sum = [0; 4];
        reader.read_exact(&mut sum)?;
        if crc.finalize() != u32::from_be_bytes(sum) {
            return Err(invalid());
        }
        if kind == b"IDAT" {
            image_data = true;
        }
        if kind == b"IEND" {
            return if reader.read(&mut buf[..1])? == 0 {
                Ok(())
            } else {
                Err(invalid())
            };
        }
    }
}
