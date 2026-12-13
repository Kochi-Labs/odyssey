use std::{
    ffi::{CString, OsStr},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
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
        let file = File::open(fd_path(&self.file))?;
        match format {
            Format::Text => text(&mut BufReader::new(file), cancel)?,
            Format::Png => png(file, cancel)?,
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

// A single decoder call can scan large metadata chunks between rows.
struct CancellableFile<'a> {
    file: File,
    cancel: &'a gio::Cancellable,
}

impl Read for CancellableFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check(self.cancel)?;
        self.file.read(buf)
    }
}

impl Seek for CancellableFile<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

fn png(file: File, cancel: &gio::Cancellable) -> io::Result<()> {
    let mut input = BufReader::new(CancellableFile { file, cancel });
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    // Keep the decoder's default metadata limits. Bound a full canvas row as well,
    // since APNG subframes can be narrower than the decoder's row scratch buffer.
    let mut image = png::Decoder::new_with_options(&mut input, options).read_info()?;
    let info = image.info();
    const MAX_ROW_BYTES: usize = 1024 * 1024;
    if image
        .output_line_size(info.width)
        .is_none_or(|size| size > MAX_ROW_BYTES)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PNG rows exceed the clipboard decoder limit.",
        ));
    }
    let frames = info.animation_control.map_or(1, |animation| {
        // APNG can have a separate default image preceding the declared frames.
        animation.num_frames + u32::from(info.frame_control.is_none())
    });
    for index in 0..frames {
        if index > 0 {
            image.next_frame_info()?;
        }
        while image.next_row()?.is_some() {
            check(cancel)?;
        }
    }
    image.finish()?;
    if !input.fill_buf()?.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Data follows PNG end marker.",
        ));
    }
    Ok(())
}
