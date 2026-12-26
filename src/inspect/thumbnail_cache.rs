//! Read existing freedesktop normal thumbnails without opening a PDF or
//! video decoder, invoking a thumbnailer or generating files.
use gtk::{gdk, gio, glib, prelude::*};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    fs::{File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const PNG_LIMIT: usize = 256 * 1024;

fn cache_path(root: &Path, uri: &str) -> io::Result<PathBuf> {
    // MD5 is the desktop cache's filename convention. Never accept a hit
    // based on the filename alone.
    let name = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)
        .ok_or(io::ErrorKind::Unsupported)?;
    Ok(root.join("thumbnails/normal").join(format!("{name}.png")))
}

fn regular(path: &Path) -> io::Result<(File, Metadata)> {
    let file = File::from(openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok((file, meta))
}

pub(super) fn read(
    path: &Path,
    selected: &Metadata,
    cancel: &gio::Cancellable,
) -> io::Result<gdk::Texture> {
    read_at(path, selected, &glib::user_cache_dir(), cancel).map_err(|_| {
        // Missing and stale thumbnails can become available without a
        // source revision change. Do not add them to the rejection cache.
        if cancel.is_cancelled() {
            io::ErrorKind::Interrupted.into()
        } else {
            io::Error::other("No current desktop thumbnail. Open the file in its default app.")
        }
    })
}

fn read_at(
    path: &Path,
    selected: &Metadata,
    root: &Path,
    cancel: &gio::Cancellable,
) -> io::Result<gdk::Texture> {
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    let uri = glib::filename_to_uri(path, None).map_err(io::Error::other)?;
    let cache = cache_path(root, &uri)?;
    let (file, thumb) = regular(&cache)?;
    // Most newly visited folders have no desktop thumbnails. Avoid a
    // duplicate source open and stat on those misses. Hits still require
    // a readable source with a matching revision before decoding.
    let (source, meta) = regular(path)?;
    // Protect against a same-second rewrite that Thumb::MTime cannot express.
    let written = (thumb.mtime(), thumb.mtime_nsec());
    // SAFETY: geteuid takes no arguments.
    if thumb.uid() != unsafe { libc::geteuid() }
        || thumb.mode() & 0o022 != 0
        || thumb.nlink() != 1
        || thumb.len() > PNG_LIMIT as u64
        || written < (meta.mtime(), meta.mtime_nsec())
        || written < (meta.ctime(), meta.ctime_nsec())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; thumb.len() as usize];
    (&file).read_exact(&mut bytes)?;
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    let texture = decode(&bytes, &uri, &meta)?;
    super::preview::verify_local(&cache, &file, &thumb)?;
    // A replacement can have a valid thumbnail of its own by the time
    // regular() opens it. Verify against the revision chosen by the pane.
    super::preview::verify_local(path, &source, selected)?;
    cancel.set_error_if_cancelled().map_err(io::Error::other)?;
    Ok(texture)
}

fn decode(bytes: &[u8], uri: &str, source: &Metadata) -> io::Result<gdk::Texture> {
    let mut input = io::Cursor::new(bytes);
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(&mut input, options);
    decoder.set_limits(png::Limits { bytes: PNG_LIMIT });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info()?;
    if !(1..=128).contains(&header.width) || !(1..=128).contains(&header.height) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut image = decoder.read_info()?;
    if image.info().animation_control.is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pixels = vec![
        0;
        image
            .output_buffer_size()
            .ok_or(io::ErrorKind::InvalidData)?
    ];
    let output = image.next_frame(&mut pixels)?;
    image.finish()?;
    // Desktop thumbnail keys are ordinary PNG tEXt fields. Check after
    // IEND because writers may place them after the raster.
    let info = image.info();
    let field = |name: &str| -> io::Result<Option<&str>> {
        let mut matches = info
            .uncompressed_latin1_text
            .iter()
            .filter(|f| f.keyword == name);
        let value = matches.next().map(|f| f.text.as_str());
        if matches.next().is_some()
            || info.utf8_text.iter().any(|f| f.keyword == name)
            || info
                .compressed_latin1_text
                .iter()
                .any(|f| f.keyword == name)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    };
    if field("Thumb::URI")? != Some(uri)
        || field("Thumb::MTime")?.and_then(|s| s.parse().ok()) != Some(source.mtime())
        || field("Thumb::Size")?.is_some_and(|s| s.parse::<u64>().ok() != Some(source.len()))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    drop(image);
    if input.position() != bytes.len() as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (format, stride) = match output.color_type {
        png::ColorType::Rgb => (gdk::MemoryFormat::R8g8b8, output.line_size),
        png::ColorType::Rgba => (gdk::MemoryFormat::R8g8b8a8, output.line_size),
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => {
            // Older GTK versions lack grayscale textures. Expand in-place
            // backwards so the source bytes survive until their last use.
            let channels = output.color_type.samples();
            let count = output.width as usize * output.height as usize;
            pixels.resize(count * 4, 0);
            for i in (0..count).rev() {
                let gray = pixels[i * channels];
                let alpha = if channels == 2 {
                    pixels[i * channels + 1]
                } else {
                    255
                };
                pixels[i * 4..i * 4 + 4].copy_from_slice(&[gray, gray, gray, alpha]);
            }
            (gdk::MemoryFormat::R8g8b8a8, output.width as usize * 4)
        }
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    Ok(gdk::MemoryTexture::new(
        output.width as i32,
        output.height as i32,
        format,
        &glib::Bytes::from_owned(pixels),
        stride,
    )
    .upcast())
}

#[cfg(test)]
pub(super) fn fixture(path: &Path, cache_root: &Path) -> PathBuf {
    let uri = glib::filename_to_uri(path, None).unwrap();
    let cache = cache_path(cache_root, &uri).unwrap();
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    write_fixture(&cache, &uri, path.metadata().unwrap().mtime(), 2);
    cache
}

#[cfg(test)]
fn write_fixture(cache: &Path, uri: &str, mtime: i64, width: u32) {
    write_color(cache, uri, mtime, width, png::ColorType::Rgba);
}

#[cfg(test)]
fn write_color(cache: &Path, uri: &str, mtime: i64, width: u32, color: png::ColorType) {
    use std::os::unix::fs::OpenOptionsExt;
    let mut encoder = png::Encoder::new(
        File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(cache)
            .unwrap(),
        width,
        1,
    );
    encoder.set_color(color);
    encoder
        .add_text_chunk("Thumb::URI".into(), uri.into())
        .unwrap();
    encoder
        .add_text_chunk("Thumb::MTime".into(), mtime.to_string())
        .unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![255; width as usize * color.samples()])
        .unwrap();
    writer.finish().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn absent_desktop_thumbnail_does_not_reopen_the_source() {
        use rustix::fs::inotify;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join("photo.jpg");
        fs::write(&path, b"image").unwrap();
        let selected = path.metadata().unwrap();
        let events = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
        inotify::add_watch(&events, &path, inotify::WatchFlags::OPEN).unwrap();
        let cancel = gio::Cancellable::new();
        assert!(read_at(&path, &selected, root, &cancel).is_err());
        let mut buf = [0; 128];
        assert_eq!(
            rustix::io::read(&events, &mut buf),
            Err(rustix::io::Errno::WOULDBLOCK)
        );
        fixture(&path, root);
        assert!(read_at(&path, &selected, root, &cancel).is_ok());
        assert!(rustix::io::read(&events, &mut buf).unwrap() > 0);
    }

    #[test]
    fn replacement_thumbnail_belongs_only_to_the_new_selection() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("sample.pdf");
        let replacement = root.join("replacement.pdf");
        fs::write(&source, b"old").unwrap();
        let selected = source.metadata().unwrap();
        fs::write(&replacement, b"new").unwrap();
        File::open(&replacement)
            .unwrap()
            .set_modified(selected.modified().unwrap())
            .unwrap();
        fs::rename(&replacement, &source).unwrap();
        let current = source.metadata().unwrap();
        assert_ne!(selected.ino(), current.ino());
        assert_eq!(selected.modified().unwrap(), current.modified().unwrap());
        fixture(&source, root);
        let cancel = gio::Cancellable::new();
        assert!(read_at(&source, &selected, root, &cancel).is_err());
        assert!(read_at(&source, &current, root, &cancel).is_ok());
    }

    #[test]
    fn desktop_thumbnail_requires_matching_uri_time_and_normal_dimensions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("sample document.pdf");
        fs::write(&source, b"document").unwrap();
        let cancel = gio::Cancellable::new();
        let selected = source.metadata().unwrap();
        let get = || read_at(&source, &selected, root, &cancel);
        assert!(get().is_err());
        let cache = fixture(&source, root);
        let texture = get().unwrap();
        assert_eq!((texture.width(), texture.height()), (2, 1));
        let uri = glib::filename_to_uri(&source, None).unwrap();
        let mtime = source.metadata().unwrap().mtime();
        for color in [
            png::ColorType::Grayscale,
            png::ColorType::GrayscaleAlpha,
            png::ColorType::Rgb,
        ] {
            write_color(&cache, &uri, mtime, 2, color);
            assert_eq!(get().unwrap().width(), 2);
        }
        for (name, time, width) in [
            ("file:///other.pdf", mtime, 2),
            (&*uri, mtime - 1, 2),
            (&*uri, mtime, 129),
        ] {
            write_fixture(&cache, name, time, width);
            assert!(get().is_err());
        }
        fs::write(&cache, b"bad png").unwrap();
        assert!(get().is_err());
        File::create(&cache)
            .unwrap()
            .set_len(PNG_LIMIT as u64 + 1)
            .unwrap();
        assert!(get().is_err());
        fixture(&source, root);
        cancel.cancel();
        assert!(get().is_err());
    }

    #[test]
    fn refuses_links_at_source_cache_and_normal_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("film.mp4");
        fs::write(&source, b"video").unwrap();
        let cancel = gio::Cancellable::new();
        let selected = source.metadata().unwrap();
        let get = || read_at(&source, &selected, root, &cancel);
        let cache = fixture(&source, root);
        assert!(get().is_ok());
        let elsewhere = root.join("elsewhere");
        fs::rename(&cache, &elsewhere).unwrap();
        symlink(&elsewhere, &cache).unwrap();
        assert!(get().is_err());
        fs::remove_file(&cache).unwrap();
        fs::rename(&elsewhere, &cache).unwrap();
        let normal = cache.parent().unwrap();
        fs::rename(normal, &elsewhere).unwrap();
        symlink(&elsewhere, normal).unwrap();
        assert!(get().is_err());
        fs::remove_file(normal).unwrap();
        fs::rename(&elsewhere, normal).unwrap();
        fs::rename(&source, &elsewhere).unwrap();
        symlink(&elsewhere, &source).unwrap();
        fixture(&source, root);
        assert!(get().is_err());
    }
}
