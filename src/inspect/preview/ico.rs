//! Decode a single frame of a Windows icon. Never hand the entire container
//! to a loader that may decode every resolution or dispatch to another codec.
use super::invalid;
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use std::io;

fn bad() -> io::Error {
    invalid("Invalid or unsupported ICO image.")
}

fn dword(bytes: &[u8]) -> usize {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
}

struct Frame<'a> {
    width: usize,
    height: usize,
    data: &'a [u8],
}

pub(super) fn decode(bytes: &[u8]) -> io::Result<Pixbuf> {
    let header = bytes.get(..6).ok_or_else(bad)?;
    let count = u16::from_le_bytes([header[4], header[5]]) as usize;
    if header[..4] != [0, 0, 1, 0] || !(1..=64).contains(&count) {
        return Err(bad());
    }
    let end = 6 + count * 16;
    let entries = bytes.get(6..end).ok_or_else(bad)?;
    let dimension = |n: u8| if n == 0 { 256 } else { n as usize };
    let mut best = None;
    let mut largest = 0;
    for entry in entries.as_chunks::<16>().0 {
        let offset = dword(&entry[12..]);
        let length = dword(&entry[8..]);
        if entry[3] != 0 || offset < end || length == 0 {
            return Err(bad());
        }
        let data = bytes
            .get(offset..)
            .and_then(|s| s.get(..length))
            .ok_or_else(bad)?;
        let width = dimension(entry[0]);
        let height = dimension(entry[1]);
        if width * height > largest
            && (data.starts_with(b"\x89PNG\r\n\x1a\n")
                || (data.len() >= 40
                    && dword(data) == 40
                    && data[12..20] == [1, 0, 32, 0, 0, 0, 0, 0]))
        {
            best = Some(Frame {
                width,
                height,
                data,
            });
            largest = width * height;
        }
    }
    let frame = best.ok_or_else(bad)?;
    if frame.data.starts_with(b"\x89PNG\r\n\x1a\n") {
        frame.png()
    } else {
        frame.bitmap()
    }
}

impl Frame<'_> {
    fn png(&self) -> io::Result<Pixbuf> {
        let mut input = io::Cursor::new(self.data);
        let mut options = png::DecodeOptions::default();
        options.set_ignore_adler32(false);
        options.set_skip_ancillary_crc_failures(false);
        options.set_ignore_iccp_chunk(true);
        options.set_ignore_text_chunk(true);
        let mut decoder = png::Decoder::new_with_options(&mut input, options);
        decoder.set_limits(png::Limits { bytes: 1024 * 1024 });
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let header = decoder.read_header_info()?;
        if header.width as usize != self.width || header.height as usize != self.height {
            return Err(bad());
        }
        let mut image = decoder.read_info()?;
        if image.info().animation_control.is_some() {
            return Err(bad());
        }
        let mut pixels = vec![0; image.output_buffer_size().ok_or_else(bad)?];
        let output = image.next_frame(&mut pixels)?;
        image.finish()?;
        drop(image);
        if input.position() != self.data.len() as u64
            || output.width as usize != self.width
            || output.height as usize != self.height
            || output.bit_depth != png::BitDepth::Eight
        {
            return Err(bad());
        }
        let alpha = match output.color_type {
            png::ColorType::Rgb => false,
            png::ColorType::Rgba => true,
            _ => return Err(bad()),
        };
        Ok(Pixbuf::from_mut_slice(
            pixels,
            Colorspace::Rgb,
            alpha,
            8,
            self.width as i32,
            self.height as i32,
            output.line_size as i32,
        ))
    }

    fn bitmap(&self) -> io::Result<Pixbuf> {
        // Only uncompressed 32-bit BITMAPINFOHEADER frames. The stored
        // height includes the monochrome transparency mask below the color rows.
        let stride = self.width * 4;
        let mask_stride = self.width.div_ceil(32) * 4;
        if dword(&self.data[4..]) != self.width
            || dword(&self.data[8..]) != self.height * 2
            || dword(&self.data[32..]) != 0
            || self.data.len() != 40 + (stride + mask_stride) * self.height
        {
            return Err(bad());
        }
        let (colors, mask) = self.data[40..].split_at(stride * self.height);
        let alpha = colors.as_chunks::<4>().0.iter().any(|color| color[3] != 0);
        let mut pixels = Vec::with_capacity(colors.len());
        for row in (0..self.height).rev() {
            let line = &colors[row * stride..(row + 1) * stride];
            for (x, color) in line.as_chunks::<4>().0.iter().enumerate() {
                let a = if alpha {
                    color[3]
                } else if mask[row * mask_stride + x / 8] & (0x80 >> (x % 8)) != 0 {
                    0
                } else {
                    255
                };
                pixels.extend_from_slice(&[color[2], color[1], color[0], a]);
            }
        }
        Ok(Pixbuf::from_mut_slice(
            pixels,
            Colorspace::Rgb,
            true,
            8,
            self.width as i32,
            self.height as i32,
            stride as i32,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect::preview::{self, Content};
    use gtk::{gio, prelude::*};

    fn icon(frames: &[(u8, u8, &[u8])]) -> Vec<u8> {
        let mut bytes = vec![0, 0, 1, 0, frames.len() as u8, 0];
        let mut offset = 6 + frames.len() * 16;
        for &(width, height, data) in frames {
            bytes.extend_from_slice(&[width, height, 0, 0, 1, 0, 32, 0]);
            bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += data.len();
        }
        for &(_, _, data) in frames {
            bytes.extend_from_slice(data);
        }
        bytes
    }

    fn png(width: i32, height: i32) -> Vec<u8> {
        let pixels = Pixbuf::new(Colorspace::Rgb, true, 8, width, height).unwrap();
        pixels.fill(0x00ff00ff);
        pixels.save_to_bufferv("png", &[]).unwrap()
    }

    #[test]
    fn largest_icon_frame_uses_preview_thumbnail_and_remote_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favicon.ICO");
        let cancel = gio::Cancellable::new();
        let bytes = icon(&[(16, 16, &png(16, 16)), (0, 128, &png(256, 128))]);
        std::fs::write(&path, &bytes).unwrap();
        assert!(preview::image_mime("image/vnd.microsoft.icon"));
        assert!(preview::image_mime("image/x-icon"));
        assert!(
            matches!(preview::read(&path, &cancel), Ok(Content::Image(t)) if (t.width(),t.height()) == (256,128))
        );
        let thumb = preview::thumbnail(&path, &cancel).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (128, 64));
        let file = gio::File::for_path(&path);
        assert!(
            matches!(preview::remote(&file,&cancel,true), Ok(Content::Image(t)) if t.width()==128)
        );
        cancel.cancel();
        assert!(preview::thumbnail(&path, &cancel).is_err());
        let cancel = gio::Cancellable::new();
        std::fs::File::create(&path)
            .unwrap()
            .set_len(preview::THUMBNAIL_BYTES + 1)
            .unwrap();
        assert!(preview::remote(&file, &cancel, true).is_err());
    }

    #[test]
    fn invalid_icon_directory_or_deceptive_frame_fails_closed() {
        let data = png(16, 16);
        let bytes = icon(&[(16, 16, &data)]);
        for end in 0..bytes.len() {
            assert!(decode(&bytes[..end]).is_err());
        }
        for (offset, value) in [
            (2, 2),
            (4, 0),
            (4, 65),
            (6, 17),
            (9, 1),
            (18, 0),
            (21, 255),
            (17, 255),
        ] {
            let mut bad = bytes.clone();
            bad[offset] = value;
            assert!(decode(&bad).is_err(), "offset {offset}");
        }
        assert!(decode(&icon(&[(16, 16, &data[..data.len() - 5])])).is_err());
        assert!(decode(&icon(&[(16, 16, &data), (1, 1, &[])])).is_err());
    }

    #[test]
    fn bitmap_rows_are_inverted_and_legacy_transparency_uses_the_mask() {
        let mut dib = vec![0; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 4;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 10, 11, 12, 0]);
        dib.extend_from_slice(&[0, 0, 0, 0, 0x40, 0, 0, 0]);
        let image = decode(&icon(&[(2, 2, &dib)])).unwrap();
        assert_eq!(
            image.read_pixel_bytes().as_ref(),
            &[9, 8, 7, 255, 12, 11, 10, 0, 3, 2, 1, 255, 6, 5, 4, 255]
        );
        dib[43] = 80;
        assert_eq!(
            decode(&icon(&[(2, 2, &dib)])).unwrap().read_pixel_bytes()[11],
            80
        );
        dib.pop();
        assert!(decode(&icon(&[(2, 2, &dib)])).is_err());
    }
}
