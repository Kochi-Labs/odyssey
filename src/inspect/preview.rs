use std::{
    cell::Cell,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    rc::Rc,
};

use gtk::{gdk, gdk_pixbuf::PixbufLoader, gio, prelude::*};

const IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const TEXT_BYTES: u64 = 64 * 1024;
const THUMBNAIL_BYTES: u64 = 1024 * 1024;
const PIXELS: i64 = 8_000_000;

pub(super) enum Content {
    Text(String),
    Image(gdk::Texture),
}

pub(super) fn read(path: &Path, cancel: &gio::Cancellable) -> io::Result<Content> {
    load(path, cancel, false)
}

pub(crate) fn thumbnail(path: &Path, cancel: &gio::Cancellable) -> io::Result<gdk::Texture> {
    match load(path, cancel, true)? {
        Content::Image(texture) => Ok(texture),
        Content::Text(_) => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn load(path: &Path, cancel: &gio::Cancellable, thumbnail: bool) -> io::Result<Content> {
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    // Recheck the open descriptor. Between selection and preview the pathname
    // may have been replaced by a link or FIFO.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("Select a local regular file."));
    }
    render(file, meta.len(), cancel, thumbnail)
}

// Keep cancellation attached to every backend read, including short reads
// during header detection. Never request more than the declared length.
struct RemoteReader<'a>(&'a gio::FileInputStream, &'a gio::Cancellable);

impl Read for RemoteReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0
            .read(bytes, Some(self.1))
            .map_err(|_| io::Error::other("The server stopped sending the file."))
    }
}

fn remote_length(info: &gio::FileInfo, thumbnail: bool) -> io::Result<u64> {
    if info.file_type() != gio::FileType::Regular
        || info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
        || crate::read_denied(info)
    {
        return Err(io::Error::other("Select a readable regular file."));
    }
    if !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE) || info.size() < 0 {
        return Err(io::Error::other("The server did not report the file size."));
    }
    let bytes = info.size() as u64;
    if thumbnail && bytes > THUMBNAIL_BYTES {
        return Err(io::Error::other("Remote thumbnails are limited to 1 MiB."));
    }
    if bytes > IMAGE_BYTES {
        return Err(io::Error::other(
            "Images are limited to 8 MiB and text to 64 KiB.",
        ));
    }
    Ok(bytes)
}

pub(super) fn remote(
    file: &gio::File,
    cancel: &gio::Cancellable,
    thumbnail: bool,
) -> io::Result<Content> {
    const ATTRIBUTES: &str = "standard::type,standard::is-symlink,standard::size,access::can-read,id::file,etag::value,time::modified";
    let query = || {
        file.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel),
        )
        .map_err(|_| {
            io::Error::other("Could not reach the file. Check your connection and access.")
        })
    };
    let before = query()?;
    let bytes = remote_length(&before, thumbnail)?;
    let stream = file
        .read(Some(cancel))
        .map_err(|_| io::Error::other("Could not open the remote file."))?;
    let result = render(RemoteReader(&stream, cancel), bytes, cancel, thumbnail);
    let _ = stream.close(Some(cancel));
    let content = result?;
    let after = query()?;
    if bytes != remote_length(&after, thumbnail)?
        || before.etag() != after.etag()
        || before.modification_date_time() != after.modification_date_time()
        || before.attribute_string("id::file") != after.attribute_string("id::file")
    {
        return Err(io::Error::other("The file changed. Refresh and try again."));
    }
    Ok(content)
}

fn render(
    file: impl Read,
    bytes: u64,
    cancel: &gio::Cancellable,
    thumbnail: bool,
) -> io::Result<Content> {
    if bytes > IMAGE_BYTES {
        return Err(io::Error::other(
            "Images are limited to 8 MiB and text to 64 KiB.",
        ));
    }
    // Backends may return only part of a PNG signature in the first read.
    let mut input = BufReader::new(file.take(bytes));
    let mut prefix = [0; 24];
    let header = &mut prefix[..bytes.min(24) as usize];
    input.read_exact(header)?;
    let header = &*header;
    let mut input = header.chain(input);
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        // PNG decoders can allocate the full raster before downscaling.
        // Reject oversized IHDR dimensions before passing data to the loader.
        let Some([a, b, c, d, e, f, g, h]) = header.get(16..24) else {
            return Err(io::Error::other("Incomplete PNG header."));
        };
        let width = u32::from_be_bytes([*a, *b, *c, *d]);
        let height = u32::from_be_bytes([*e, *f, *g, *h]);
        if u64::from(width) * u64::from(height) > PIXELS as u64 {
            return Err(io::Error::other("Image exceeds 8 million pixels."));
        }
        decode(&mut input, "png", cancel, thumbnail)
    } else if header.starts_with(&[0xff, 0xd8, 0xff]) {
        decode(&mut input, "jpeg", cancel, thumbnail)
    } else {
        if thumbnail || bytes > TEXT_BYTES {
            return Err(io::Error::other(
                "Choose a PNG, JPEG or UTF-8 text file up to 64 KiB.",
            ));
        }
        let mut text = String::with_capacity(bytes as usize);
        input.read_to_string(&mut text)?;
        if text.len() as u64 != bytes {
            return Err(io::Error::other("Incomplete file."));
        }
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(io::Error::other("Unsupported file type."));
        }
        Ok(Content::Text(text))
    }
}

fn decode(
    input: &mut impl BufRead,
    format: &str,
    cancel: &gio::Cancellable,
    thumbnail: bool,
) -> io::Result<Content> {
    let loader = PixbufLoader::with_type(format).map_err(io::Error::other)?;
    let oversized = Rc::new(Cell::new(false));
    loader.connect_size_prepared({
        let oversized = oversized.clone();
        move |loader, width, height| {
            if i64::from(width) * i64::from(height) > PIXELS {
                oversized.set(true);
                loader.set_size(1, 1);
            } else if thumbnail && width.max(height) > 128 {
                let size = |d: i32| (d * 128 / width.max(height)).max(1);
                loader.set_size(size(width), size(height));
            }
        }
    });
    let result = (|| {
        loop {
            cancel.set_error_if_cancelled().map_err(io::Error::other)?;
            let chunk = input.fill_buf()?;
            if chunk.is_empty() {
                break;
            }
            let count = chunk.len();
            let written = loader.write(chunk);
            if oversized.get() {
                return Err(io::Error::other("Image exceeds 8 million pixels."));
            }
            written.map_err(io::Error::other)?;
            input.consume(count);
        }
        Ok(())
    })();
    // PixbufLoader requires close even if reading was cancelled or failed.
    let finished = loader.close();
    result?;
    finished.map_err(io::Error::other)?;
    let pixbuf = loader
        .pixbuf()
        .ok_or_else(|| io::Error::other("Invalid image."))?;
    if thumbnail && pixbuf.width().max(pixbuf.height()) > 128 {
        return Err(io::Error::other(
            "Image decoder did not resize the thumbnail.",
        ));
    }
    Ok(Content::Image(gdk::Texture::for_pixbuf(&pixbuf)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_preview_checks_declared_size_access_and_links_before_reading() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        assert!(remote_length(&info, false).is_err());
        info.set_size(0);
        assert_eq!(remote_length(&info, false).unwrap(), 0);
        info.set_size(THUMBNAIL_BYTES as i64 + 1);
        assert!(remote_length(&info, true).is_err());
        assert!(remote_length(&info, false).is_ok());
        info.set_size(IMAGE_BYTES as i64 + 1);
        assert!(remote_length(&info, false).is_err());
        info.set_size(10);
        info.set_is_symlink(true);
        assert!(remote_length(&info, false).is_err());
        info.set_is_symlink(false);
        info.set_attribute_boolean("access::can-read", false);
        assert!(remote_length(&info, false).is_err());
    }

    #[test]
    fn streams_with_short_reads_stay_within_the_budget_and_detect_truncation() {
        struct OneByte<'a>(&'a [u8]);
        impl Read for OneByte<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let len = bytes.len().min(1);
                self.0.read(&mut bytes[..len])
            }
        }
        let mut input = OneByte(b"Short reads can happen with any backend.");
        let cancel = gio::Cancellable::new();
        let result = render(&mut input, 26, &cancel, false);
        assert!(matches!(result, Ok(Content::Text(s)) if s == "Short reads can happen wit"));
        assert_eq!(input.0, b"h any backend.");
        assert!(render(&mut input, 42, &cancel, false).is_err());
    }

    #[test]
    fn gio_stream_preview_honors_cancel_and_text_limit() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let file = gio::File::for_path(temp.path());
        std::fs::write(temp.path(), b"preview").unwrap();
        let cancel = gio::Cancellable::new();
        assert!(matches!(remote(&file, &cancel, false), Ok(Content::Text(s)) if s == "preview"));
        std::fs::write(temp.path(), vec![b'a'; TEXT_BYTES as usize + 1]).unwrap();
        assert!(remote(&file, &cancel, false).is_err());
        cancel.cancel();
        assert!(remote(&file, &cancel, false).is_err());
    }
}
