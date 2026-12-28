//! Preview work runs on a COM-initialized worker. The UI receives only owned
//! values. Repainting, resizing and dropping a preview never touch the file.
use std::{
    fs::{self, Metadata},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::*,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, GetDriveTypeW,
        },
        UI::Shell::{
            IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_INCACHEONLY,
            SIIGBF_THUMBNAILONLY,
        },
    },
    core::HSTRING,
};

const MAX_EDGE: i32 = 640;
const TEXT_BYTES: usize = 32 * 1024;
const MAX_LINES: usize = 48;
const MAX_LINE: usize = 280;

pub(super) struct Preview {
    pub(super) path: PathBuf,
    directory: bool,
    caption: String,
    content: Content,
}

enum Content {
    Image(Thumbnail),
    Text(Vec<String>),
    Metadata,
}

pub(super) fn regular(meta: &Metadata) -> bool {
    let skip = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    meta.is_file() && meta.file_attributes() & skip.0 == 0
}

// Do not trigger network or cloud hydration for a keyboard selection.
pub(super) fn local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    // Removable, fixed, optical, or RAM disk.
    matches!(unsafe { GetDriveTypeW(&root) }, 2 | 3 | 5 | 6)
}

fn lines(bytes: &[u8]) -> Option<Vec<String>> {
    use std::borrow::Cow;
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let word = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|pair| word([pair[0], pair[1]]));
        Cow::Owned(
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect::<String>(),
        )
    } else {
        let plain = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        match std::str::from_utf8(plain) {
            Ok(s) => Cow::Borrowed(s),
            Err(e) if e.error_len().is_none() => {
                Cow::Borrowed(std::str::from_utf8(&plain[..e.valid_up_to()]).ok()?)
            }
            _ => return None,
        }
    };
    if text.is_empty() || text.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return None;
    }
    Some(
        text.lines()
            .take(MAX_LINES)
            .map(|s| {
                let mut chars = s.chars();
                let mut line = chars
                    .by_ref()
                    .take(MAX_LINE)
                    .collect::<String>()
                    .replace('\t', "    ");
                if chars.next().is_some() {
                    line.push('…');
                }
                line
            })
            .collect(),
    )
}

fn open_regular(path: &Path, stable_size: bool) -> Option<(fs::File, Metadata)> {
    let mut options = fs::File::options();
    options
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    if stable_size {
        options.share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !regular(&meta) {
        return None;
    }
    Some((file, meta))
}

fn text_preview(path: &Path) -> Option<Vec<String>> {
    let (file, meta) = open_regular(path, false)?;
    let mut bytes = Vec::with_capacity(meta.len().min(TEXT_BYTES as u64) as usize);
    file.take(TEXT_BYTES as u64).read_to_end(&mut bytes).ok()?;
    lines(&bytes)
}

fn le16(buf: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(..2)?.try_into().ok()?))
}

fn le32(buf: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(..4)?.try_into().ok()?))
}

fn be32(buf: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(buf.get(..4)?.try_into().ok()?))
}

fn bmp_dimensions(buf: &[u8]) -> Option<(u32, u32)> {
    if !buf.starts_with(b"BM") || le32(buf.get(14..)?)? < 40 {
        return None;
    }
    Some((
        le32(buf.get(18..)?)?,
        (le32(buf.get(22..)?)? as i32).unsigned_abs(),
    ))
}

fn jpeg_dimensions(mut buf: &[u8]) -> Option<(u32, u32)> {
    buf = buf.strip_prefix(&[0xff, 0xd8])?;
    while buf.starts_with(&[0xff]) {
        let marker = *buf.get(1)?;
        buf = buf.get(2..)?;
        let n = u16::from_be_bytes(buf.get(..2)?.try_into().ok()?) as usize;
        if n < 2 || marker == 0xda {
            return None;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let sof = buf.get(..n)?;
            let h = u16::from_be_bytes(sof.get(3..5)?.try_into().ok()?);
            let w = u16::from_be_bytes(sof.get(5..7)?.try_into().ok()?);
            return Some((w.into(), h.into()));
        }
        buf = buf.get(n..)?;
    }
    None
}

fn duration(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn wav_info(buf: &[u8], len: u64) -> Option<String> {
    if !buf.starts_with(b"RIFF") || buf.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut pos = 12;
    let mut format = None;
    while let Some(header) = buf.get(pos..pos + 8) {
        let n = le32(&header[4..])? as usize;
        pos += 8;
        if header.starts_with(b"fmt ") && n >= 16 {
            let fmt = buf.get(pos..pos + 16)?;
            if !matches!(le16(fmt)?, 1 | 3 | 0xfffe) {
                return None;
            }
            let channels = le16(&fmt[2..])?;
            let rate = le32(&fmt[4..])?;
            let bytes_per_second = le32(&fmt[8..])?;
            if channels == 0 || rate == 0 || bytes_per_second == 0 {
                return None;
            }
            format = Some((channels, rate, bytes_per_second));
        }
        if header.starts_with(b"data") && pos as u64 + n as u64 <= len {
            let (channels, rate, bytes) = format?;
            let time = duration(n as u64 / u64::from(bytes));
            return Some(format!("{time}  ·  {rate} Hz  ·  {channels} ch"));
        }
        pos = pos.checked_add(n)?.checked_add(n % 2)?;
        if pos > buf.len() {
            return None;
        }
    }
    None
}

// Read only box headers, even for MP4s where the movie metadata follows a
// multi-gigabyte media box. Limit seeks independently of the input size.
fn movie_duration(mut file: impl Read + Seek, mut end: u64) -> Option<String> {
    let mut in_movie = false;
    let mut pos = 0u64;
    for _ in 0..32 {
        if end.checked_sub(pos)? < 8 {
            return None;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut header = [0; 8];
        file.read_exact(&mut header).ok()?;
        let (size, skip) = match be32(&header)? {
            0 => (end - pos, 8),
            1 => {
                let mut large = [0; 8];
                file.read_exact(&mut large).ok()?;
                (u64::from_be_bytes(large), 16)
            }
            n => (u64::from(n), 8),
        };
        if size < skip || size > end - pos {
            return None;
        }
        match &header[4..] {
            b"moov" if !in_movie => {
                in_movie = true;
                end = pos + size;
                pos += skip;
            }
            b"mvhd" if in_movie && size - skip >= 20 => {
                let mut buf = [0; 32];
                file.read_exact(&mut buf[..20]).ok()?;
                let (scale, ticks) = match buf[0] {
                    0 => {
                        let n = be32(&buf[16..])?;
                        if n == u32::MAX {
                            return None;
                        }
                        (be32(&buf[12..])?, u64::from(n))
                    }
                    1 if size - skip >= 32 => {
                        file.read_exact(&mut buf[20..]).ok()?;
                        (
                            be32(&buf[20..])?,
                            u64::from_be_bytes(buf[24..].try_into().ok()?),
                        )
                    }
                    _ => return None,
                };
                if ticks == 0 || ticks == u64::MAX {
                    return None;
                }
                return Some(duration(ticks.checked_div(u64::from(scale))?));
            }
            _ => pos += size,
        }
    }
    None
}

fn media_info(file: &mut fs::File, ext: &str, len: u64) -> Option<String> {
    let budget = match ext {
        "mp4" | "mov" | "m4v" | "m4a" => return movie_duration(file, len),
        "jpg" | "jpeg" | "wav" => TEXT_BYTES,
        "png" | "bmp" | "gif" | "flac" => 64,
        _ => return None,
    };
    let mut buf = Vec::with_capacity(budget);
    file.take(budget as u64).read_to_end(&mut buf).ok()?;
    let (width, height) = match ext {
        "png" if buf.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") => {
            (be32(buf.get(16..)?)?, be32(buf.get(20..)?)?)
        }
        "gif" if buf.starts_with(b"GIF87a") || buf.starts_with(b"GIF89a") => {
            (le16(buf.get(6..)?)?.into(), le16(buf.get(8..)?)?.into())
        }
        "jpg" | "jpeg" => jpeg_dimensions(&buf)?,
        "bmp" => bmp_dimensions(&buf)?,
        "wav" => return wav_info(&buf, len),
        "flac" if buf.starts_with(b"fLaC") && buf.get(4)? & 0x7f == 0 => {
            let stream = u64::from_be_bytes(buf.get(18..26)?.try_into().ok()?);
            let rate = stream >> 44;
            let channels = 1 + ((stream >> 41) & 7);
            let samples = stream & ((1 << 36) - 1);
            if samples == 0 {
                return None;
            }
            let time = duration(samples.checked_div(rate)?);
            return Some(format!("{time}  ·  {rate} Hz  ·  {channels} ch"));
        }
        _ => return None,
    };
    (width > 0 && height > 0).then(|| format!("{width} × {height}"))
}

// The Windows cache can be empty even on a machine with the right codecs.
// Scale one row at a time. A 4K photo never requires a 32 MiB output buffer.
const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 12_000_000;

fn image_size(width: u32, height: u32) -> Option<(usize, usize)> {
    if !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return None;
    }
    let (w, h) = fit(width as i32, height as i32, MAX_EDGE, MAX_EDGE);
    Some((w as usize, h as usize))
}

fn sample(i: usize, source: usize, target: usize) -> usize {
    (2 * i + 1) * source / (2 * target)
}

fn png_preview(input: impl BufRead + Seek) -> Option<Thumbnail> {
    let mut decoder = png::Decoder::new_with_limits(
        input,
        png::Limits {
            bytes: 2 * 1024 * 1024,
        },
    );
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let info = decoder.read_header_info().ok()?;
    let (width, height) = image_size(info.width, info.height)?;
    if info.interlaced {
        return None;
    }
    let (sw, sh) = (info.width as usize, info.height as usize);
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let (color, png::BitDepth::Eight) = reader.output_color_type() else {
        return None;
    };
    let channels = color.samples();
    let mut pixels = Vec::with_capacity(width * height);
    let mut y = 0;
    for row in 0..sh {
        let data = reader.next_row().ok()??;
        if row != sample(y, sh, height) {
            continue;
        }
        for x in 0..width {
            let offset = sample(x, sw, width) * channels;
            let (r, g, b, alpha) = match *data.data().get(offset..offset + channels)? {
                [v] => (v, v, v, 255),
                [v, a] => (v, v, v, a),
                [r, g, b] => (r, g, b, 255),
                [r, g, b, a] => (r, g, b, a),
                _ => return None,
            };
            // BI_RGB ignores alpha. Make transparency visible on both themes.
            let bg = if (x / 8 + y / 8).is_multiple_of(2) {
                235
            } else {
                205
            };
            let a = u32::from(alpha);
            let blend = |v: u8| (u32::from(v) * a + bg * (255 - a) + 127) / 255;
            pixels.push((blend(r) << 16) | (blend(g) << 8) | blend(b));
        }
        y += 1;
    }
    reader.finish().ok()?;
    (y == height).then_some(Thumbnail {
        width: width as i32,
        height: height as i32,
        pixels,
    })
}

fn bmp_preview(mut input: impl BufRead + Seek) -> Option<Thumbnail> {
    let mut header = [0; 54];
    input.read_exact(&mut header).ok()?;
    let (sw, sh) = bmp_dimensions(&header)?;
    let (width, height) = image_size(sw, sh)?;
    let offset = le32(&header[10..])?;
    let channels = match le16(&header[28..])? {
        24 => 3,
        32 => 4,
        _ => return None,
    };
    if offset < 14u32.checked_add(le32(&header[14..])?)?
        || le16(&header[26..])? != 1
        || le32(&header[30..])? != 0
    {
        return None;
    }
    let (sw, sh) = (sw as usize, sh as usize);
    let stride = (sw * channels).next_multiple_of(4);
    if u64::from(offset) + (stride * sh) as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    input.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    let bottom_up = header[25] & 0x80 == 0;
    let mut pixels = vec![0; width * height];
    let mut scanline = vec![0; stride];
    let mut y = 0;
    for row in 0..sh {
        input.read_exact(&mut scanline).ok()?;
        if row != sample(y, sh, height) {
            continue;
        }
        let target = if bottom_up { height - 1 - y } else { y };
        for x in 0..width {
            let i = sample(x, sw, width) * channels;
            pixels[target * width + x] =
                u32::from_le_bytes([scanline[i], scanline[i + 1], scanline[i + 2], 0]);
        }
        y += 1;
    }
    Some(Thumbnail {
        width: width as i32,
        height: height as i32,
        pixels,
    })
}

fn media_preview(path: &Path, ext: &str, len: u64, caption: &mut String) -> Option<Content> {
    if !matches!(
        ext,
        "jpg" | "jpeg" | "png" | "bmp" | "gif" | "wav" | "flac" | "mp4" | "mov" | "m4v" | "m4a"
    ) {
        return image(path, len).map(Content::Image);
    }
    let (mut file, meta) = open_regular(path, matches!(ext, "png" | "bmp"))?;
    if let Some(details) = media_info(&mut file, ext, meta.len()) {
        caption.push_str("  ·  ");
        caption.push_str(&details);
    }
    if let Some(thumb) = image(path, meta.len()) {
        return Some(Content::Image(thumb));
    }
    if meta.len() > MAX_IMAGE_BYTES || !matches!(ext, "png" | "bmp") {
        return None;
    }
    file.rewind().ok()?;
    let reader = BufReader::new(file);
    if ext == "png" {
        png_preview(reader)
    } else {
        bmp_preview(reader)
    }
    .map(Content::Image)
}

struct Thumbnail {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

struct ShellBitmap(HBITMAP);

impl Drop for ShellBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

fn image(path: &Path, bytes: u64) -> Option<Thumbnail> {
    shell_image(path, bytes, MAX_EDGE)
}
fn shell_image(path: &Path, bytes: u64, edge: i32) -> Option<Thumbnail> {
    // Never ask the thumbnail provider to decode a large file during browsing.
    // Previously cached video or PDF posters remain available at any size.
    let mut flags = SIIGBF_THUMBNAILONLY;
    if bytes > 64 * 1024 * 1024 {
        flags |= SIIGBF_INCACHEONLY;
    }
    let requested = SIZE { cx: edge, cy: edge };
    // The COM object and Shell bitmap are both released on this worker.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }.ok()?;
    let handle = ShellBitmap(unsafe { factory.GetImage(requested, flags) }.ok()?);
    let mut bitmap = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    if unsafe { GetObjectW(handle.0.into(), size, Some((&raw mut bitmap).cast())) } != size {
        return None;
    }
    let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);
    // Some Shell providers return success with a 1×1 placeholder on a cache
    // miss. Treat this as a miss so the bounded decoder can load the file.
    if (width, height) == (1, 1) || !(1..=edge).contains(&width) || !(1..=edge).contains(&height) {
        return None;
    }
    let mut info = bitmap_info(width, height);
    let mut pixels = vec![0u32; (width * height) as usize];
    // At 32 bits per pixel each scanline is naturally DWORD-aligned.
    let rows = unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return None;
        }
        let n = GetDIBits(
            dc,
            handle.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        n
    };
    (rows == height).then_some(Thumbnail {
        width,
        height,
        pixels,
    })
}

fn fit(width: i32, height: i32, w: i32, h: i32) -> (i32, i32) {
    let ratio = (w as f64 / width as f64)
        .min(h as f64 / height as f64)
        .min(1.);
    (
        (width as f64 * ratio).round().max(1.) as i32,
        (height as f64 * ratio).round().max(1.) as i32,
    )
}

impl Thumbnail {
    fn paint(&self, dc: HDC, dpi: u32, (x, y, w, h): (i32, i32, i32, i32)) {
        let px = |n: i32| ((n as i64 * dpi as i64 + 48).div_euclid(96)) as i32;
        let (width, height) = fit(self.width, self.height, px(w), px(h));
        let info = bitmap_info(self.width, self.height);
        unsafe {
            let state = SaveDC(dc);
            if state != 0 {
                SetStretchBltMode(dc, HALFTONE);
                let _ = SetBrushOrgEx(dc, 0, 0, None);
            }
            StretchDIBits(
                dc,
                px(x) + (px(w) - width) / 2,
                px(y) + (px(h) - height) / 2,
                width,
                height,
                0,
                0,
                self.width,
                self.height,
                Some(self.pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if state != 0 {
                let _ = RestoreDC(dc, state);
            }
        }
    }
}

impl Preview {
    pub(super) fn load(path: &Path) -> Self {
        let mut result = Self {
            path: path.to_owned(),
            directory: false,
            caption: "Unavailable".into(),
            content: Content::Metadata,
        };
        if !local(path) {
            return result;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return result;
        };
        result.directory = meta.is_dir();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        result.caption = if result.directory {
            "Folder".into()
        } else {
            let kind = if meta.is_symlink() {
                "Link".to_owned()
            } else if ext.is_empty() || ext.len() > 12 {
                "File".to_owned()
            } else {
                ext.to_ascii_uppercase()
            };
            format!("{kind}  ·  {}", super::fmt_bytes(meta.len()))
        };
        if !regular(&meta) || meta.len() == 0 {
            return result;
        }
        result.content =
            match ext.as_str() {
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif"
                | "heic" | "heif" | "ico" | "mp4" | "mov" | "m4v" | "mkv" | "avi" | "webm"
                | "wmv" | "mp3" | "flac" | "m4a" | "wav" | "ogg" | "pdf" | "doc" | "docx"
                | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "odp" | "ods" | "wma" | "mpg"
                | "mpeg" => media_preview(path, &ext, meta.len(), &mut result.caption),
                "" | "txt" | "md" | "markdown" | "csv" | "tsv" | "log" | "rs" | "json" | "xml"
                | "html" | "css" | "js" | "ts" | "py" | "toml" | "yaml" | "yml" | "c" | "cpp"
                | "h" | "ini" | "cfg" | "sh" | "ps1" | "bat" | "sql" | "go" | "java" | "cs"
                | "svg" => text_preview(path).map(Content::Text),
                _ => None,
            }
            .unwrap_or(Content::Metadata);
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint(
        &self,
        canvas: &crate::draw::Canvas,
        dc: HDC,
        dpi: u32,
        (x, y, w, h): (i32, i32, i32, i32),
        fg: u32,
        muted: u32,
        accent: u32,
    ) {
        if w < 12 || h < 18 {
            return;
        }
        let name = self
            .path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy();
        match &self.content {
            Content::Text(lines) => {
                for (index, line) in lines.iter().take((h / 19) as usize).enumerate() {
                    canvas.text(
                        x + 6,
                        y + index as i32 * 19,
                        w - 12,
                        19,
                        line,
                        13,
                        false,
                        false,
                        fg,
                    );
                }
            }
            content => {
                let caption = if h >= 96 { 44 } else { 0 };
                let available = h - caption;
                match content {
                    Content::Image(image) => image.paint(dc, dpi, (x, y, w, available)),
                    _ => {
                        let edge = w.min(available).min(112);
                        canvas.file(
                            x + (w - edge) / 2,
                            y + (available - edge) / 2,
                            edge,
                            &name,
                            self.directory,
                            accent,
                        );
                    }
                }
                if caption > 0 {
                    canvas.text(
                        x + 6,
                        y + available + 2,
                        w - 12,
                        20,
                        &name,
                        14,
                        true,
                        true,
                        fg,
                    );
                    canvas.text(
                        x + 6,
                        y + available + 23,
                        w - 12,
                        18,
                        &self.caption,
                        12,
                        false,
                        true,
                        muted,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Cursor;

    #[test]
    fn png_rows_are_capped_scaled_and_composited_for_gdi() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[0x3a, 0xb4, 0x55, 255, 0, 0, 0, 0])
                .unwrap();
            writer.finish().unwrap();
        }
        let thumb = png_preview(Cursor::new(&bytes)).unwrap();
        assert_eq!((thumb.width, thumb.height), (2, 1));
        assert_eq!(thumb.pixels, [0x3ab455, 0xebebeb]);
        assert!(png_preview(Cursor::new(&bytes[..bytes.len() / 2])).is_none());
        assert_eq!(image_size(3840, 2160), Some((640, 360)));
        assert_eq!(image_size(8192, 8192), None);
        assert_eq!(image_size(u32::MAX, 1), None);
        assert_eq!(image_size(0, 1), None);
    }

    #[test]
    fn bmp_respects_padding_orientation_and_rejects_truncation() {
        let mut bytes = [0; 62];
        bytes[..2].copy_from_slice(b"BM");
        bytes[10] = 54;
        bytes[14] = 40;
        bytes[18] = 1;
        bytes[22] = 2;
        bytes[26] = 1;
        bytes[28] = 24;
        bytes[54..].copy_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        assert_eq!(
            bmp_preview(Cursor::new(&bytes)).unwrap().pixels,
            [0xff, 0xff0000]
        );
        bytes[22..26].copy_from_slice(&(-2i32).to_le_bytes());
        assert_eq!(
            bmp_preview(Cursor::new(&bytes)).unwrap().pixels,
            [0xff0000, 0xff]
        );
        assert!(bmp_preview(Cursor::new(&bytes[..61])).is_none());
        bytes[30] = 1;
        assert!(bmp_preview(Cursor::new(&bytes)).is_none());
    }

    #[test]
    fn media_metadata_uses_only_bounded_headers() {
        let mut wav = *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0data\0\0\0\0";
        let bytes = 192_000u32 * 63;
        wav[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
        wav[40..].copy_from_slice(&bytes.to_le_bytes());
        assert_eq!(
            wav_info(&wav, u64::from(bytes + 44)).unwrap(),
            "1:03  ·  48000 Hz  ·  2 ch"
        );
        assert_eq!(wav_info(&wav, 500), None);
        wav[28..32].fill(0);
        assert!(wav_info(&wav, u64::from(bytes + 44)).is_none());

        let mut movie = b"\0\0\0\x0cmdat....\0\0\0\x24moov\0\0\0\x1cmvhd".to_vec();
        movie.extend_from_slice(&[0; 12]);
        movie.extend_from_slice(&1000u32.to_be_bytes());
        movie.extend_from_slice(&3_723_000u32.to_be_bytes());
        assert_eq!(movie_duration(Cursor::new(&movie), 48).unwrap(), "1:02:03");
        assert_eq!(movie_duration(Cursor::new(&movie), 47), None);
        movie[40..44].fill(0);
        assert_eq!(movie_duration(Cursor::new(&movie), 48), None);

        assert_eq!(
            jpeg_dimensions(b"\xff\xd8\xff\xe0\0\x04xx\xff\xc0\0\x07\x08\0\x20\0\x40"),
            Some((64, 32))
        );
        assert!(jpeg_dimensions(b"\xff\xd8\xff\xe0\0\0").is_none());
    }

    #[test]
    fn text_is_bounded_and_never_splits_a_unicode_character() {
        let long = format!(
            "{}\n{}",
            "🌊".repeat(MAX_LINE + 5),
            "row\n".repeat(MAX_LINES + 8)
        );
        let rows = lines(long.as_bytes()).unwrap();
        assert_eq!(rows.len(), MAX_LINES);
        assert_eq!(rows[0].chars().count(), MAX_LINE + 1);
        assert!(rows[0].ends_with('…'));
        assert!(lines(b"Binary\0text").is_none());
        assert_eq!(lines(b"hello\xf0\x9f").unwrap(), ["hello"]);
        assert_eq!(lines(&[0xff, 0xfe, 0xa9, 0x03]).unwrap(), ["Ω"]);
        assert_eq!(lines(&[0xfe, 0xff, 0x03, 0xa9]).unwrap(), ["Ω"]);
    }

    #[test]
    fn reading_a_large_text_prefix_releases_the_file_and_does_not_load_the_tail() {
        use std::{env, io::Write};
        use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
        let path = env::temp_dir().join(format!("Odyssey preview Ω-{}.txt", std::process::id()));
        let mut file = fs::File::options()
            .create_new(true)
            .write(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(&path)
            .unwrap();
        file.write_all(b"first\r\n").unwrap();
        file.write_all(&vec![b'a'; TEXT_BYTES]).unwrap();
        // Binary bytes beyond the budget cannot invalidate the text prefix.
        file.write_all(&[0; 512]).unwrap();
        let result = text_preview(&path).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0], "first");
        assert!(result[1].ends_with('…'));
        drop(file);
        assert!(matches!(Preview::load(&path).content, Content::Metadata));
    }

    #[test]
    fn preview_fits_and_can_cross_threads() {
        fn send<T: Send>() {}
        send::<Preview>();
        assert_eq!(fit(640, 320, 200, 80), (160, 80));
        assert_eq!(fit(8, 16, 128, 128), (8, 16));
        assert_eq!(fit(1, 640, 15, 50), (1, 50));
    }
}

// Limit automatic previews to the first 48 visible media entries, with one
// worker per window. A negative cache avoids repeatedly asking for a miss.
#[derive(Default)]
pub(super) struct Tiles {
    ready: Vec<Tile>,
    pending: Vec<PathBuf>,
    busy: bool,
    epoch: u64,
    seen: usize,
}
pub(super) struct Tile {
    path: PathBuf,
    image: Option<Thumbnail>,
}
impl Tiles {
    const COUNT: usize = 48;
    pub fn begin(&mut self) {
        self.seen = 0;
    }
    pub fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.pending.clear();
        self.ready.clear();
    }
    pub fn paint(
        &mut self,
        dc: HDC,
        dpi: u32,
        area: (i32, i32, i32, i32),
        root: &Path,
        name: &std::ffi::OsStr,
    ) -> bool {
        if self.seen >= Self::COUNT {
            return false;
        }
        let Some(ext) = Path::new(name).extension().and_then(|n| n.to_str()) else {
            return false;
        };
        if ![
            "png", "bmp", "jpeg", "jpg", "webp", "heic", "avif", "gif", "mp4", "mov", "pdf",
        ]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
        {
            return false;
        }
        self.seen += 1;
        let path = root.join(name);
        if let Some(i) = self.ready.iter().position(|item| item.path == path) {
            let tile = self.ready.remove(i);
            let hit = tile.image.is_some();
            if let Some(t) = &tile.image {
                t.paint(dc, dpi, area);
            }
            self.ready.push(tile);
            return hit;
        }
        if !self.busy && self.pending.len() < 6 && !self.pending.contains(&path) {
            self.pending.push(path)
        }
        false
    }
    pub fn start(&mut self) -> Option<(u64, Vec<PathBuf>)> {
        if self.busy || self.pending.is_empty() {
            return None;
        }
        self.busy = true;
        Some((self.epoch, std::mem::take(&mut self.pending)))
    }
    pub fn finish(&mut self, epoch: u64, tiles: Vec<Tile>) {
        self.busy = false;
        if self.epoch != epoch {
            return;
        }
        for t in tiles {
            if self.ready.len() == Self::COUNT {
                self.ready.remove(0);
            }
            self.ready.push(t);
        }
    }
}
impl Tile {
    pub fn load(path: PathBuf) -> Self {
        let image = Self::read(&path);
        Self { path, image }
    }
    fn read(path: &Path) -> Option<Thumbnail> {
        if !local(path) {
            return None;
        }
        let meta = fs::symlink_metadata(path).ok()?;
        if !regular(&meta) || meta.len() == 0 {
            return None;
        }
        // Never launch an uncached provider for automatic thumbnails.
        if let Some(t) = shell_image(path, u64::MAX, 96) {
            return Some(t);
        }
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if meta.len() > 2 << 20 || !matches!(ext.as_str(), "png" | "bmp") {
            return None;
        }
        let (file, meta) = open_regular(path, true)?;
        if meta.len() > 2 << 20 {
            return None;
        }
        let input = BufReader::new(file);
        let large = if ext == "png" {
            png_preview(input)?
        } else {
            bmp_preview(input)?
        };
        let (width, height) = fit(large.width, large.height, 96, 96);
        if (width, height) == (large.width, large.height) {
            return Some(large);
        }
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let offset = y * large.height / height * large.width;
            for x in 0..width {
                pixels.push(large.pixels[(offset + x * large.width / width) as usize]);
            }
        }
        Some(Thumbnail {
            width,
            height,
            pixels,
        })
    }
}
#[test]
fn real_png_populates_both_gallery_and_icon_preview() {
    let path = std::env::temp_dir().join(format!("Odyssey-{:?}.png", unsafe {
        windows::Win32::System::Com::CoCreateGuid().unwrap()
    }));
    {
        let mut png = png::Encoder::new(fs::File::create_new(&path).unwrap(), 160, 120);
        png.set_color(png::ColorType::Rgb);
        let mut writer = png.write_header().unwrap();
        writer.write_image_data(&vec![135; 160 * 120 * 3]).unwrap();
    }
    let preview = Preview::load(&path);
    let icon = Tile::read(&path);
    fs::remove_file(&path).unwrap();
    assert!(matches!(preview.content,Content::Image(ref t) if t.width>=80&&t.height>=60));
    assert!(matches!(icon,Some(ref t) if t.width>=48&&t.height>=36&&t.width<=96&&t.height<=96));
}
#[test]
fn thumbnail_cache_limits_entries_and_discards_old_folder_results() {
    let mut tiles = Tiles::default();
    let batch = || {
        (0..6)
            .map(|n| Tile {
                path: n.to_string().into(),
                image: None,
            })
            .collect()
    };
    for _ in 0..10 {
        tiles.finish(0, batch())
    }
    assert_eq!(tiles.ready.len(), 48);
    tiles.clear();
    tiles.finish(0, batch());
    assert!(tiles.ready.is_empty());
}
