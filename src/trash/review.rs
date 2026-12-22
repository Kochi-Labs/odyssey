//! Bind an oversized Trash confirmation to its original selection. Names stay
//! in SelectedPaths. A separate, ordered metadata stream bounds memory.
use std::{
    fs,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::UNIX_EPOCH,
};
use tempfile::SpooledTempFile;

pub(crate) struct Review {
    folder: (u64, u64),
    items: BufReader<SpooledTempFile>,
}

fn identity(path: &Path) -> io::Result<[u64; 5]> {
    let meta = fs::symlink_metadata(path)?;
    let stamp = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    let (kind, seconds, nanos) = match stamp {
        Some(time) => (1, time.as_secs(), u64::from(time.subsec_nanos())),
        None => (0, meta.ctime() as u64, meta.ctime_nsec() as u64),
    };
    Ok([meta.dev(), meta.ino(), kind, seconds, nanos])
}

fn folder_id(folder: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::metadata(folder)?;
    Ok((meta.dev(), meta.ino()))
}

impl Review {
    pub(crate) fn capture<'a>(
        folder: &Path,
        names: impl Iterator<Item = &'a std::ffi::CStr>,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let parent = folder_id(folder)?;
        let mut data = BufWriter::new(tempfile::spooled_tempfile(256 * 1024));
        for name in names {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let path = folder.join(OsStr::from_bytes(name.to_bytes()));
            for field in identity(&path)? {
                data.write_all(&field.to_ne_bytes())?;
            }
        }
        let mut data = data.into_inner().map_err(|e| e.into_error())?;
        data.rewind()?;
        Ok(Self {
            folder: parent,
            items: BufReader::new(data),
        })
    }

    pub(crate) fn verify_next(&mut self, path: &Path) -> io::Result<()> {
        // Consume the complete record even if the source has disappeared.
        let mut bytes = [0u8; 40];
        self.items.read_exact(&mut bytes)?;
        let expected = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&field| u64::from_ne_bytes(field));
        if folder_id(path.parent().ok_or(io::ErrorKind::InvalidInput)?)? != self.folder
            || !expected.eq(identity(path)?)
        {
            return Err(io::Error::other(
                "The selected item or folder changed. Review it before moving it to Trash.",
            ));
        }
        Ok(())
    }
}
