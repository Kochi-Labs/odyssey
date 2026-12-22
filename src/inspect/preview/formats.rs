//! Validate raster sizes before handing untrusted files to a decoder.
//! Keep animated GIFs to one frame, and reject animated WebP.
use super::{PIXELS, invalid};
use std::io;

pub(super) fn dimensions(width: u32, height: u32) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Err(invalid("Invalid image dimensions."));
    }
    if u64::from(width) * u64::from(height) > PIXELS as u64 {
        return Err(invalid("Image exceeds 8 million pixels."));
    }
    Ok(())
}

fn word(data: &[u8]) -> u32 {
    u16::from_le_bytes([data[0], data[1]]).into()
}

fn dword(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

pub(super) fn bmp(header: &[u8]) -> io::Result<()> {
    let bad = || invalid("Incomplete or unsupported BMP header.");
    let dib = header.get(14..).filter(|b| b.len() >= 8).ok_or_else(bad)?;
    match dword(dib) {
        12 => dimensions(word(&dib[4..]), word(&dib[6..])),
        40 | 52 | 56 | 108 | 124 if dib.len() >= 12 => {
            dimensions(dword(&dib[4..]), (dword(&dib[8..]) as i32).unsigned_abs())
        }
        _ => Err(bad()),
    }
}

pub(super) fn webp(data: &[u8]) -> io::Result<()> {
    let bad = || invalid("Invalid or animated WebP image.");
    if data.len() < 12 || dword(&data[4..]) as usize != data.len() - 8 {
        return Err(bad());
    }
    let mut chunks = &data[12..];
    let mut canvas = None;
    let mut image = None;
    while !chunks.is_empty() {
        let header = chunks.get(..8).ok_or_else(bad)?;
        let len = dword(&header[4..]) as usize;
        let payload = chunks[8..].get(..len).ok_or_else(bad)?;
        chunks = chunks[8..].get(len + (len & 1)..).ok_or_else(bad)?;
        let size = match &header[..4] {
            b"VP8X" => {
                if len != 10 || payload[0] & 2 != 0 || canvas.is_some() || image.is_some() {
                    return Err(bad());
                }
                let dim = |i: usize| {
                    u32::from_le_bytes([payload[i], payload[i + 1], payload[i + 2], 0]) + 1
                };
                dimensions(dim(4), dim(7))?;
                canvas = Some((dim(4), dim(7)));
                continue;
            }
            b"ANIM" | b"ANMF" => return Err(bad()),
            b"VP8 " if len >= 10 && payload[3..6] == [0x9d, 1, 0x2a] => {
                (word(&payload[6..]) & 0x3fff, word(&payload[8..]) & 0x3fff)
            }
            b"VP8L" if len >= 5 && payload[0] == 0x2f => {
                let bits = dword(&payload[1..]);
                ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
            }
            b"VP8 " | b"VP8L" => return Err(bad()),
            _ => continue,
        };
        dimensions(size.0, size.1)?;
        if image.replace(size).is_some() || canvas.is_some_and(|dims| dims != size) {
            return Err(bad());
        }
    }
    image.map(|_| ()).ok_or_else(bad)
}

pub(super) fn first_gif_frame(data: &mut Vec<u8>) -> io::Result<()> {
    let bad = || invalid("Invalid or incomplete GIF frame.");
    let palette = |flags: u8| {
        if flags & 0x80 != 0 {
            6usize << (flags & 7)
        } else {
            0
        }
    };
    let header = data.get(..13).ok_or_else(bad)?;
    let (w, h) = (word(&header[6..]), word(&header[8..]));
    dimensions(w, h)?;
    let mut pos = 13 + palette(header[10]);
    loop {
        let frame = match data.get(pos) {
            Some(0x21) => {
                pos += 2;
                false
            }
            Some(0x2c) => {
                let desc = data.get(pos..pos + 10).ok_or_else(bad)?;
                let (width, height) = (word(&desc[5..]), word(&desc[7..]));
                dimensions(width, height)?;
                if word(&desc[1..]) + width > w || word(&desc[3..]) + height > h {
                    return Err(bad());
                }
                pos += 10 + palette(desc[9]) + 1; // Skip palette and LZW code size.
                true
            }
            _ => return Err(bad()),
        };
        // Extensions and compressed pixels are sequences of sub-blocks.
        loop {
            let len = *data.get(pos).ok_or_else(bad)? as usize;
            pos += 1 + len;
            if len == 0 {
                break;
            }
        }
        if frame {
            let trailer = data.get_mut(pos).ok_or_else(bad)?;
            if !matches!(*trailer, 0x3b | 0x21 | 0x2c) {
                return Err(bad());
            }
            *trailer = 0x3b;
            data.truncate(pos + 1);
            return Ok(());
        }
    }
}

#[test]
fn only_the_first_complete_gif_frame_reaches_the_decoder() {
    let header = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff";
    let frame =
        b"!\xf9\x04\x00\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00";
    let mut data = [header.as_slice(), frame, frame, b";"].concat();
    first_gif_frame(&mut data).unwrap();
    assert_eq!(data, [header.as_slice(), frame, b";"].concat());
    for end in 0..data.len() {
        assert!(first_gif_frame(&mut data[..end].to_vec()).is_err());
    }
    data[6..10].fill(255);
    assert!(first_gif_frame(&mut data).is_err());
}

#[test]
fn reject_excessive_or_misleading_raster_sizes_before_decode() {
    let mut bmp_header = [0; 26];
    bmp_header[14] = 40;
    bmp_header[18] = 1;
    bmp_header[22..].copy_from_slice(&i32::MIN.to_le_bytes());
    assert!(bmp(&bmp_header).is_err());
    let mut data = gtk::glib::base64_decode("UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==");
    webp(&data).unwrap();
    data.splice(
        12..12,
        b"VP8X\x0a\0\0\0\0\0\0\0\0\0\0\0\0\0".iter().copied(),
    );
    data[4] += 18;
    webp(&data).unwrap();
    data[20] = 2;
    assert!(webp(&data).is_err());
    data[20] = 0;
    data[24] = 3;
    assert!(webp(&data).is_err());
    data[24..30].fill(255);
    assert!(webp(&data).is_err());
    data[24..30].fill(0);
    data[34..38].fill(255);
    assert!(webp(&data).is_err());
}
