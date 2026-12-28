//! Host-side builder for an unsigned, x64, full-trust Windows desktop package.
//! Stored ZIP entries give unambiguous block boundaries without DEFLATE flushes.
use base64::{Engine, engine::general_purpose::STANDARD};
use ico::{IconDir, IconImage};
use sha2::{Digest, Sha256};
use std::{
    env,
    error::Error,
    fs::{self, File},
    io::{Cursor, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const ICON: &[u8] = include_bytes!("../../../odyssey.ico");
const BLOCK: usize = 65536;
const LOGOS: [(&str, usize); 3] = [
    ("Assets/StoreLogo.png", 50),
    ("Assets/Square44x44Logo.png", 44),
    ("Assets/Square150x150Logo.png", 150),
];

fn default_version() -> String {
    include_str!("../../../odyssey.rc")
        .lines()
        .find_map(|line| line.trim().strip_prefix("FILEVERSION "))
        .expect("missing FILEVERSION in odyssey.rc")
        .replace(' ', "")
        .replace(',', ".")
}

fn manifest(publisher: &str, version: &str) -> Result<String> {
    let parts: Vec<_> = version.split('.').collect();
    if parts.len() != 4
        || parts[0] == "0"
        || parts
            .iter()
            .any(|s| !s.parse::<u16>().is_ok_and(|n| n.to_string() == *s))
    {
        return Err(
            "expected four decimal version components from 0 to 65535 and a nonzero major version"
                .into(),
        );
    }
    if !publisher.starts_with("CN=")
        || publisher[3..].trim().is_empty()
        || publisher.chars().any(char::is_control)
    {
        return Err("expected the signing certificate subject beginning with CN=".into());
    }
    let publisher = publisher
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    Ok(format!(
        include_str!("AppxManifest.xml"),
        publisher = publisher,
        version = version
    ))
}

// Downsample the actual application's largest icon with an area filter.
// Weight colors by alpha so transparent pixels do not leave a dark fringe.
fn logo(icon: &IconImage, size: usize) -> Result<Vec<u8>> {
    let n = icon.width() as usize;
    if n < size || n != icon.height() as usize {
        return Err("a square 150px or larger icon is required".into());
    }
    let bounds = |i: usize| {
        let (lo, hi) = (i * n, (i + 1) * n);
        (lo / size..hi.div_ceil(size))
            .map(move |p| (p, (hi.min((p + 1) * size) - lo.max(p * size)) as u64))
    };
    let mut rgba = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let mut rgb = [0u64; 3];
            let mut alpha = 0;
            for (j, h) in bounds(y) {
                for (i, w) in bounds(x) {
                    let offset = (j * n + i) * 4;
                    let pixel = &icon.rgba_data()[offset..offset + 4];
                    let weight = w * h * u64::from(pixel[3]);
                    alpha += weight;
                    for k in 0..3 {
                        rgb[k] += weight * u64::from(pixel[k]);
                    }
                }
            }
            rgba.extend(rgb.map(|v| ((v + alpha / 2) / alpha.max(1)) as u8));
            let area = (n * n) as u64;
            rgba.push(((alpha + area / 2) / area) as u8);
        }
    }
    let mut bytes = Vec::new();
    IconImage::from_rgba_data(size as u32, size as u32, rgba).write_png(&mut bytes)?;
    Ok(bytes)
}

fn check_exe(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 64 || !bytes.starts_with(b"MZ") {
        return Err("invalid DOS header".into());
    }
    let off = u32::from_le_bytes(bytes[60..64].try_into()?) as usize;
    let pe = bytes
        .get(off..)
        .filter(|p| p.len() >= 94)
        .ok_or("truncated PE header")?;
    if !pe.starts_with(b"PE\0\0\x64\x86")
        || pe[24..26] != [0x0b, 0x02]
        || pe[92..94] != [2, 0]
        || pe[23] & 0x20 != 0
    {
        return Err("expected a Windows GUI x64 PE32+ executable".into());
    }
    Ok(())
}

fn package(exe: &[u8], publisher: &str, version: &str) -> Result<Vec<u8>> {
    check_exe(exe)?;
    let manifest = manifest(publisher, version)?;
    let icons = IconDir::read(Cursor::new(ICON))?;
    let source = icons
        .entries()
        .iter()
        .max_by_key(|i| i.width())
        .ok_or("missing desktop icon")?
        .decode()?;
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut map = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<BlockMap xmlns="http://schemas.microsoft.com/appx/2010/blockmap" HashMethod="http://www.w3.org/2001/04/xmlenc#sha256">
"#,
    );
    let mut add = |name: &str, bytes: &[u8]| -> Result<()> {
        zip.start_file(name, options)?;
        zip.write_all(bytes)?;
        map.push_str(&format!(
            "  <File Name=\"{}\" Size=\"{}\" LfhSize=\"{}\">\n",
            name.replace('/', "\\"),
            bytes.len(),
            30 + name.len()
        ));
        for chunk in bytes.chunks(BLOCK) {
            map.push_str(&format!(
                "    <Block Hash=\"{}\"/>\n",
                STANDARD.encode(Sha256::digest(chunk))
            ));
        }
        map.push_str("  </File>\n");
        Ok(())
    };
    add("odyssey.exe", exe)?;
    for (path, size) in LOGOS {
        add(path, &logo(&source, size)?)?;
    }
    add("AppxManifest.xml", manifest.as_bytes())?;
    map.push_str("</BlockMap>\n");
    zip.start_file("AppxBlockMap.xml", options)?;
    zip.write_all(map.as_bytes())?;
    zip.start_file("[Content_Types].xml", options)?;
    zip.write_all(include_bytes!("ContentTypes.xml"))?;
    let data = zip.finish()?.into_inner();
    // Ensure the ZIP writer actually emitted the LFH layout in the block map.
    let mut archive = ZipArchive::new(Cursor::new(&data))?;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.compression() != CompressionMethod::Stored
            || entry.data_start() != Some(entry.header_start() + 30 + entry.name()?.len() as u64)
        {
            return Err("unexpected ZIP compression or local header length".into());
        }
    }
    Ok(data)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if !(2..=4).contains(&args.len()) {
        return Err(
            "Usage: odyssey-msix <odyssey.exe> <new-output.msix> [publisher] [version]".into(),
        );
    }
    let text = |i: usize| {
        args.get(i)
            .map(|s| s.to_str().ok_or("expected Unicode package metadata"))
            .transpose()
    };
    let publisher = text(2)?.unwrap_or("CN=Kochi Labs");
    let default = default_version();
    let version = text(3)?.unwrap_or(&default);
    let path = Path::new(&args[1]);
    let data = package(&fs::read(&args[0])?, publisher, version)?;
    let mut file = File::create_new(path)?;
    if let Err(e) = file.write_all(&data).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e.into());
    }
    println!(
        "Created {} (unsigned x64 MSIX, version {version}, publisher {publisher})",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn desktop_fixture() -> Vec<u8> {
        let mut file = vec![0; BLOCK + 2];
        file[..2].copy_from_slice(b"MZ");
        file[60..64].copy_from_slice(&64u32.to_le_bytes());
        file[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        file[88..90].copy_from_slice(&[11, 2]);
        file[156] = 2;
        file[BLOCK..].copy_from_slice(b"ok");
        file
    }

    #[test]
    fn rejects_invalid_executables_and_wrong_architectures() {
        assert!(check_exe(&[]).is_err());
        let mut file = desktop_fixture();
        check_exe(&file).unwrap();
        file[68] = 0x4c;
        assert!(check_exe(&file).is_err());
    }

    #[test]
    fn validates_identity_and_escapes_certificate_subject() {
        let xml = manifest("CN=One & Two, O=\"Co\"", &default_version()).unwrap();
        assert!(xml.contains("CN=One &amp; Two, O=&quot;Co&quot;"));
        assert!(manifest("anonymous", "1.0.0.1").is_err());
        for version in ["1.2.3", "0.2.3.4", "1.2.3.65536", "1.2.3.rc"] {
            assert!(manifest("CN=Kochi Labs", version).is_err());
        }
    }

    #[test]
    fn verifies_multiblock_payload_and_all_logo_sizes() -> Result<()> {
        let exe = desktop_fixture();
        let blob = package(&exe, "CN=Kochi Labs", &default_version())?;
        let mut archive = ZipArchive::new(Cursor::new(blob))?;
        assert_eq!(archive.len(), 7);
        let mut map = String::new();
        archive
            .by_name("AppxBlockMap.xml")?
            .read_to_string(&mut map)?;
        assert_eq!(map.matches("<File ").count(), 5);
        let mut payload = Vec::new();
        archive.by_name("odyssey.exe")?.read_to_end(&mut payload)?;
        assert_eq!(payload, exe);
        for chunk in exe.chunks(BLOCK) {
            assert!(map.contains(&STANDARD.encode(Sha256::digest(chunk))));
        }
        for (name, size) in LOGOS {
            let mut bytes = Vec::new();
            archive.by_name(name)?.read_to_end(&mut bytes)?;
            let image = IconImage::read_png(Cursor::new(bytes))?;
            assert_eq!((image.width(), image.height()), (size as u32, size as u32));
            assert!(image.rgba_data().chunks_exact(4).any(|px| px[3] > 0));
            assert!(image.rgba_data().chunks_exact(4).any(|px| px[3] == 0));
        }
        Ok(())
    }
}
