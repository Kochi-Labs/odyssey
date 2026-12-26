mod formats;
mod ico;
use std::{
    cell::Cell,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    rc::Rc,
};

use gtk::{gdk, gdk_pixbuf::PixbufLoader, gio, prelude::*};
use odyssey_core::backend::Identity;

const IMAGE_BYTES: u64 = 8 * 1024 * 1024;
// Only downsampled local JPEG and PNG images use the larger input budget.
const LOCAL_SCALED_BYTES: u64 = 32 << 20;
const LOCAL_SCALED_PIXELS: i64 = 32_000_000;
const THUMB_EDGE: i32 = 128;
const PREVIEW_EDGE: i32 = 1280;
const TEXT_BYTES: u64 = 64 * 1024;
const THUMBNAIL_BYTES: u64 = 1024 * 1024;
const PIXELS: i64 = 8_000_000;

pub(super) enum Content {
    Text(String),
    TextPrefix(String),
    Image(gdk::Texture),
    ScaledImage(gdk::Texture),
}

pub(super) fn read(path: &Path, cancel: &gio::Cancellable) -> io::Result<Content> {
    load(path, cancel, None)
}

#[cfg(test)]
pub(crate) fn thumbnail(path: &Path, cancel: &gio::Cancellable) -> io::Result<gdk::Texture> {
    thumbnail_in(path, cancel, super::disk::epoch())
}

pub(super) fn thumbnail_in(
    path: &Path,
    cancel: &gio::Cancellable,
    epoch: u64,
) -> io::Result<gdk::Texture> {
    match load(path, cancel, Some(epoch))? {
        Content::Image(texture) => Ok(texture),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn load(path: &Path, cancel: &gio::Cancellable, epoch: Option<u64>) -> io::Result<Content> {
    #[cfg(test)]
    crate::tests::scroll::PREVIEWS.hit();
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
    let mut slot = None;
    if let Some(epoch) = epoch {
        if let Ok(image) = super::thumbnail_cache::read(path, &meta, cancel) {
            return Ok(Content::Image(image));
        }
        // Never persist the tiny, cheap-to-decode icons in a folder.
        if meta.len() >= 256 * 1024 {
            slot = super::disk::Entry::for_source(&file, &meta, "image", epoch);
            if let Some(image) = slot.as_ref().and_then(|entry| entry.read()) {
                verify_local(path, &file, &meta)?;
                return Ok(Content::Image(image));
            }
        }
    }
    let result = render(
        &file,
        meta.len(),
        cancel,
        epoch.is_some(),
        Some((path, &file)),
    );
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    verify_local(path, &file, &meta)?;
    if let (Some(entry), Ok(Content::Image(image))) = (slot, &result) {
        let _ = entry.write(image);
    }
    result
}

pub(super) fn verify_local(path: &Path, file: &File, before: &std::fs::Metadata) -> io::Result<()> {
    let unchanged = |m: std::fs::Metadata| {
        m.is_file()
            && Identity::native(&m) == Identity::native(before)
            && m.len() == before.len()
            && m.mtime() == before.mtime()
            && m.mtime_nsec() == before.mtime_nsec()
            && m.ctime() == before.ctime()
            && m.ctime_nsec() == before.ctime_nsec()
    };
    if !unchanged(file.metadata()?) || !unchanged(std::fs::symlink_metadata(path)?) {
        return Err(io::Error::other("The file changed. Refresh and try again."));
    }
    Ok(())
}

pub(crate) fn image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/bmp"
            | "image/x-bmp"
            | "image/x-ms-bmp"
            | "image/gif"
            | "image/webp"
            | "image/vnd.microsoft.icon"
            | "image/x-icon"
    )
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn text_prefix(mut reader: impl Read, cancel: &gio::Cancellable) -> io::Result<Content> {
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    let mut bytes = vec![0; TEXT_BYTES as usize];
    reader.read_exact(&mut bytes)?;
    text(bytes, true)
}

fn text(mut data: Vec<u8>, partial: bool) -> io::Result<Content> {
    if partial
        && let Err(err) = std::str::from_utf8(&data)
        && err.error_len().is_none()
    {
        data.truncate(err.valid_up_to());
    }
    let text = String::from_utf8(data).map_err(|_| invalid("Unsupported text encoding."))?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(invalid("Unsupported file type."));
    }
    Ok(if partial {
        Content::TextPrefix(text)
    } else {
        Content::Text(text)
    })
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

// Skip known oversized images before allocating a ticket or opening a file.
// Metadata can be missing or stale, so workers still enforce their own limits.
pub(crate) fn local_image_candidate(info: &gio::FileInfo) -> bool {
    !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
        || (1..=LOCAL_SCALED_BYTES as i64).contains(&info.size())
}

pub(crate) fn thumbnail_candidate(info: &gio::FileInfo) -> bool {
    !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
        && !crate::read_denied(info)
        && (!info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
            || (0..=THUMBNAIL_BYTES as i64).contains(&info.size()))
}

fn remote_length(info: &gio::FileInfo, thumbnail: bool) -> io::Result<u64> {
    if !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_TYPE)
        || info.file_type() != gio::FileType::Regular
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
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "Images are limited to 8 MiB and text to 64 KiB.",
        ));
    }
    Ok(bytes)
}

fn same_revision(before: &gio::FileInfo, after: &gio::FileInfo) -> bool {
    before.attribute_string("etag::value") == after.attribute_string("etag::value")
        && before.attribute_string("id::file") == after.attribute_string("id::file")
        && before.attribute_uint64("time::modified") == after.attribute_uint64("time::modified")
        && before.attribute_uint32("time::modified-usec")
            == after.attribute_uint32("time::modified-usec")
        && [
            "time::modified",
            "time::modified-usec",
            "time::modified-nsec",
        ]
        .iter()
        .all(|key| before.has_attribute(key) == after.has_attribute(key))
        && before.attribute_uint32("time::modified-nsec")
            == after.attribute_uint32("time::modified-nsec")
}

pub(super) fn remote(
    file: &gio::File,
    cancel: &gio::Cancellable,
    thumbnail: bool,
) -> io::Result<Content> {
    #[cfg(test)]
    crate::tests::scroll::PREVIEWS.hit();
    const ATTRIBUTES: &str = "standard::type,standard::is-symlink,standard::size,access::can-read,id::file,etag::value,time::modified,time::modified-usec,time::modified-nsec";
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
    let result = render(
        RemoteReader(&stream, cancel),
        bytes,
        cancel,
        thumbnail,
        None,
    );
    let _ = stream.close(Some(cancel));
    let content = result?;
    let after = query()?;
    if bytes != remote_length(&after, thumbnail)? || !same_revision(&before, &after) {
        return Err(io::Error::other("The file changed. Refresh and try again."));
    }
    Ok(content)
}

fn render(
    file: impl Read,
    bytes: u64,
    cancel: &gio::Cancellable,
    thumbnail: bool,
    local: Option<(&Path, &File)>,
) -> io::Result<Content> {
    let known_text = || {
        !thumbnail
            && local.is_some_and(|(path, _)| {
                let (mime, _) = gio::content_type_guess(Some(path), None);
                mime.starts_with("text/") || gio::content_type_is_a(&mime, "text/plain")
            })
    };
    if bytes > IMAGE_BYTES {
        if known_text() {
            return text_prefix(file, cancel);
        }
        if local.is_none() || bytes > LOCAL_SCALED_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "Images over 8 MiB require a local JPEG or PNG up to 32 MiB.",
            ));
        }
    }
    // Backends may return only part of a PNG signature in the first read.
    // Fetch small previews in a single read and reuse that buffer for text.
    // For larger files, avoid reading past the header until the type is known.
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    let mut input = file.take(bytes);
    let mut prefix = [0; 24];
    let mut small = Vec::new();
    let header: &[u8] = if bytes <= TEXT_BYTES {
        small.resize(bytes as usize, 0);
        input.read_exact(&mut small)?;
        &small
    } else {
        input.read_exact(&mut prefix)?;
        &prefix
    };
    let jpeg = header.starts_with(&[0xff, 0xd8, 0xff]);
    let png = header.starts_with(b"\x89PNG\r\n\x1a\n");
    if bytes > IMAGE_BYTES && !jpeg && !png {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "Image exceeds 8 MiB.",
        ));
    }
    let format = if png {
        let Some([a, b, c, d, e, f, g, h]) = header.get(16..24) else {
            return Err(invalid("Incomplete PNG header."));
        };
        let (w, h) = (
            u32::from_be_bytes([*a, *b, *c, *d]),
            u32::from_be_bytes([*e, *f, *g, *h]),
        );
        if let Some((_, file)) = local
            && (bytes > IMAGE_BYTES || u64::from(w) * u64::from(h) > PIXELS as u64)
        {
            return large_png(file, bytes, cancel, thumbnail);
        }
        formats::dimensions(w, h)?;
        "png"
    } else if jpeg {
        "jpeg"
    } else if header.starts_with(b"BM") && header.get(6..10) == Some(&[0; 4]) {
        // BITMAPINFOHEADER includes a signed height at offset 22.
        if bytes > TEXT_BYTES {
            let mut bmp = [0; 26];
            bmp[..24].copy_from_slice(header);
            input.read_exact(&mut bmp[24..])?;
            formats::bmp(&bmp)?;
            let mut stream = bmp
                .as_slice()
                .chain(BufReader::with_capacity(32 * 1024, input));
            return decode(&mut stream, bytes, "bmp", cancel, thumbnail, PIXELS);
        }
        formats::bmp(header)?;
        "bmp"
    } else {
        let gif = header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a");
        let webp = header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP");
        let icon = header.starts_with(b"\x00\x00\x01\x00");
        if !gif && !webp && !icon {
            if bytes > TEXT_BYTES && known_text() {
                return text_prefix(header.chain(input), cancel);
            }
            if thumbnail || bytes > TEXT_BYTES {
                return Err(invalid("Choose a supported image or a UTF-8 text file."));
            }
            return text(small, false);
        }
        // Inspect container boundaries before decoding. Only these
        // formats require buffering the compressed data (at most 8 MiB).
        if bytes > TEXT_BYTES {
            small.resize(bytes as usize, 0);
            small[..prefix.len()].copy_from_slice(&prefix);
            for chunk in small[prefix.len()..].chunks_mut(32 * 1024) {
                cancel.set_error_if_cancelled().map_err(io::Error::other)?;
                input.read_exact(chunk)?;
            }
        }
        if icon {
            cancel.set_error_if_cancelled().map_err(io::Error::other)?;
            return finish_image(
                ico::decode(&small)?,
                if thumbnail {
                    Scale::Thumbnail
                } else {
                    Scale::Original
                },
            );
        }
        let format = if gif {
            formats::first_gif_frame(&mut small)?;
            "gif"
        } else {
            formats::webp(&small)?;
            "webp"
        };
        return decode(
            &mut small.as_slice(),
            small.len() as u64,
            format,
            cancel,
            thumbnail,
            PIXELS,
        );
    };
    let remaining = input.limit().min(32 * 1024) as usize;
    let mut stream = header.chain(BufReader::with_capacity(remaining, input));
    let budget = if local.is_some() && jpeg {
        LOCAL_SCALED_PIXELS
    } else {
        PIXELS
    };
    decode(&mut stream, bytes, format, cancel, thumbnail, budget)
}

// Downsample oversized local PNGs row by row. Never allocate the full image.
// Reject interlacing here because its passes require revisiting output rows.
fn large_png(
    mut file: &File,
    bytes: u64,
    cancel: &gio::Cancellable,
    thumbnail: bool,
) -> io::Result<Content> {
    use std::io::Seek;
    file.rewind()?;
    let mut decoder = png::Decoder::new(BufReader::new(file.take(bytes)));
    decoder.set_limits(png::Limits { bytes: 2 << 20 });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let info = decoder.read_header_info()?;
    let (w, h) = (info.width, info.height);
    if u64::from(w) * u64::from(h) > LOCAL_SCALED_PIXELS as u64 || w.max(h) > 65536 {
        return Err(invalid("Too many pixels for a scaled image."));
    }
    if info.interlaced {
        return Err(invalid("Large interlaced PNG."));
    }
    let mut reader = decoder.read_info()?;
    if reader.info().animation_control.is_some() {
        return Err(invalid("Large animated PNG."));
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight || color == png::ColorType::Indexed {
        return Err(invalid("Unsupported PNG."));
    }
    let stride = color.samples();
    let edge = if thumbnail { THUMB_EDGE } else { PREVIEW_EDGE } as u32;
    let size = |d: u32| (d * edge / w.max(h).max(edge)).max(1);
    let (tw, th) = (size(w), size(h));
    let mut output = Vec::with_capacity((tw * th * 4) as usize);
    let center = |d: u32, src: u32, dst: u32| (2 * d + 1) * src / (2 * dst);
    let mut next = 0;
    for y in 0..h {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let row = reader
            .next_row()?
            .ok_or_else(|| invalid("Incomplete image."))?;
        if y != center(next, h, th) {
            continue;
        }
        for x in 0..tw {
            let start = center(x, w, tw) as usize * stride;
            let rgba = match &row.data()[start..start + stride] {
                [a] => [*a, *a, *a, 255],
                [a, b] => [*a, *a, *a, *b],
                [a, b, c] => [*a, *b, *c, 255],
                [a, b, c, d] => [*a, *b, *c, *d],
                _ => return Err(invalid("Invalid PNG.")),
            };
            output.extend_from_slice(&rgba);
        }
        next += 1;
    }
    reader.finish()?;
    let texture = gdk::MemoryTexture::new(
        tw as i32,
        th as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &gtk::glib::Bytes::from_owned(output),
        tw as usize * 4,
    )
    .upcast();
    Ok(if thumbnail {
        Content::Image(texture)
    } else {
        Content::ScaledImage(texture)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scale {
    Original,
    Thumbnail,
    Preview,
    Rejected,
}

impl Scale {
    fn fit(self, width: i32, height: i32) -> Option<(i32, i32)> {
        let bound = match self {
            Self::Thumbnail => THUMB_EDGE,
            Self::Preview => PREVIEW_EDGE,
            _ => return None,
        };
        let longest = width.max(height);
        let size = |d: i32| (i64::from(d) * i64::from(bound) / i64::from(longest)).max(1) as i32;
        (longest > bound).then(|| (size(width), size(height)))
    }
}

fn decode(
    input: &mut impl BufRead,
    mut remaining: u64,
    format: &str,
    cancel: &gio::Cancellable,
    thumbnail: bool,
    budget: i64,
) -> io::Result<Content> {
    let loader = PixbufLoader::with_type(format).map_err(|_| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("No {format} decoder is installed."),
        )
    })?;
    let scale = Rc::new(Cell::new(if thumbnail {
        Scale::Thumbnail
    } else {
        Scale::Original
    }));
    let large_input = remaining > IMAGE_BYTES;
    loader.connect_size_prepared({
        let scale = scale.clone();
        move |loader, width, height| {
            let pixels = i64::from(width) * i64::from(height);
            if width <= 0 || height <= 0 || pixels > budget {
                scale.set(Scale::Rejected);
                loader.set_size(1, 1);
                return;
            }
            // Request decoder-side scaling before the JPEG raster is allocated.
            if !thumbnail && (pixels > PIXELS || large_input) {
                scale.set(Scale::Preview);
            }
            if let Some((w, h)) = scale.get().fit(width, height) {
                loader.set_size(w, h);
            }
        }
    });
    let result = (|| {
        loop {
            cancel.set_error_if_cancelled().map_err(io::Error::other)?;
            let chunk = input.fill_buf()?;
            if chunk.is_empty() {
                // Some image loaders accept a truncated response.
                if remaining != 0 {
                    return Err(io::Error::other("Incomplete image."));
                }
                break;
            }
            let count = chunk.len().min(32 * 1024);
            remaining -= count as u64;
            let written = loader.write(&chunk[..count]);
            if scale.get() == Scale::Rejected {
                return Err(invalid("Image exceeds the allowed number of pixels."));
            }
            written.map_err(|_| invalid("Invalid image."))?;
            input.consume(count);
        }
        Ok(())
    })();
    // PixbufLoader requires close even if reading was cancelled or failed.
    let finished = loader.close();
    result?;
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    if scale.get() == Scale::Rejected {
        return Err(invalid("Image exceeds the allowed number of pixels."));
    }
    finished.map_err(|_| invalid("Invalid image."))?;
    let pixbuf = loader.pixbuf().ok_or_else(|| invalid("Invalid image."))?;
    finish_image(pixbuf, scale.get())
}

fn finish_image(mut pixbuf: gtk::gdk_pixbuf::Pixbuf, scale: Scale) -> io::Result<Content> {
    formats::dimensions(pixbuf.width() as u32, pixbuf.height() as u32)?;
    if pixbuf.option("orientation").is_some() {
        pixbuf = pixbuf
            .apply_embedded_orientation()
            .ok_or_else(|| invalid("Invalid image orientation."))?;
    }
    if let Some((w, h)) = scale.fit(pixbuf.width(), pixbuf.height()) {
        pixbuf = pixbuf
            .scale_simple(w, h, gtk::gdk_pixbuf::InterpType::Bilinear)
            .ok_or_else(|| io::Error::other("Could not scale image."))?;
    }
    let texture = gdk::Texture::for_pixbuf(&pixbuf);
    Ok(if scale == Scale::Preview {
        Content::ScaledImage(texture)
    } else {
        Content::Image(texture)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsampling_respects_the_original_input_length() {
        let source = tempfile::NamedTempFile::new().unwrap();
        let pixels =
            gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 48, 32)
                .unwrap();
        pixels.fill(0x123456ff);
        let data = pixels.save_to_bufferv("png", &[]).unwrap();
        std::fs::write(source.path(), &data).unwrap();
        let cancel = gio::Cancellable::new();
        for thumbnail in [true, false] {
            assert!(large_png(source.as_file(), 40, &cancel, thumbnail).is_err());
            assert!(large_png(source.as_file(), data.len() as u64, &cancel, thumbnail).is_ok());
        }
    }

    #[test]
    fn remote_thumbnail_filter_keeps_unknown_sizes_but_skips_oversized_rows() {
        let info = gio::FileInfo::new();
        assert!(thumbnail_candidate(&info));
        info.set_size(THUMBNAIL_BYTES as i64);
        assert!(thumbnail_candidate(&info));
        info.set_size(THUMBNAIL_BYTES as i64 + 1);
        assert!(!thumbnail_candidate(&info));
    }

    #[test]
    fn rejected_and_cancelled_requests_avoid_read_ahead() {
        let cancel = gio::Cancellable::new();
        let mut data = io::Cursor::new([b'x'; 8192]);
        assert!(render(&mut data, TEXT_BYTES + 1, &cancel, false, None).is_err());
        assert_eq!(data.position(), 24);
        cancel.cancel();
        assert!(render(&mut data, 24, &cancel, true, None).is_err());
        assert_eq!(data.position(), 24);
    }

    #[test]
    fn local_reads_reject_rewrites_replacements_and_links() {
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("image");
        let old = root.path().join("old");
        fs::write(&path, "old").unwrap();
        let file = File::open(&path).unwrap();
        let before = file.metadata().unwrap();
        verify_local(&path, &file, &before).unwrap();
        fs::write(&path, "updated").unwrap();
        assert!(verify_local(&path, &file, &before).is_err());
        fs::rename(&path, &old).unwrap();
        let before = file.metadata().unwrap();
        fs::write(&path, "updated").unwrap();
        assert!(verify_local(&path, &file, &before).is_err());
        fs::remove_file(&path).unwrap();
        symlink(old, &path).unwrap();
        assert!(verify_local(&path, &file, &before).is_err());
    }

    #[test]
    fn remote_revision_detects_same_second_rewrites() {
        let before = gio::FileInfo::new();
        before.set_attribute_uint64("time::modified", 123);
        before.set_attribute_uint32("time::modified-nsec", 10);
        let after = before.dup();
        assert!(same_revision(&before, &after));
        after.set_attribute_uint32("time::modified-nsec", 11);
        assert!(!same_revision(&before, &after));
    }

    #[test]
    fn image_loader_cannot_accept_a_short_server_response() {
        use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
        let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 8, 8).unwrap();
        pixels.fill(0x00ff00ff);
        let data = pixels.save_to_bufferv("png", &[]).unwrap();
        let result = render(
            &data[..],
            TEXT_BYTES + 1,
            &gio::Cancellable::new(),
            true,
            None,
        );
        assert!(matches!(result, Err(e) if e.to_string() == "Incomplete image."));
    }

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
        let result = render(&mut input, 26, &cancel, false, None);
        assert!(matches!(result, Ok(Content::Text(s)) if s == "Short reads can happen wit"));
        assert_eq!(input.0, b"h any backend.");
        assert!(render(&mut input, 42, &cancel, false, None).is_err());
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
