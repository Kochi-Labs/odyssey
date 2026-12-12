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
    if meta.len() > IMAGE_BYTES {
        return Err(io::Error::other(
            "Images are limited to 8 MiB and text to 64 KiB.",
        ));
    }
    let mut input = BufReader::new(file.take(meta.len()));
    let header = input.fill_buf()?;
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
        if thumbnail || meta.len() > TEXT_BYTES {
            return Err(io::Error::other(
                "Choose a PNG, JPEG or UTF-8 text file up to 64 KiB.",
            ));
        }
        let mut text = String::new();
        input.read_to_string(&mut text)?;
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
