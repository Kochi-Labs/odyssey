//! ZIP and TAR operations for the Windows worker. A destination is published only
//! after every member has passed validation and its stream has reached EOF.
use std::{
    cell::Cell,
    collections::HashSet,
    fs::{self, File, Metadata},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

mod tape;

#[derive(Copy, Clone, Debug, PartialEq)]
enum Format {
    Zip,
    Tar,
    Gzip,
    Xz,
}
fn suffix(path: &Path) -> Option<(Format, usize)> {
    let base = path.file_name()?.to_str()?.to_ascii_lowercase();
    [
        (".zip", Format::Zip),
        (".tar", Format::Tar),
        (".tar.gz", Format::Gzip),
        (".tgz", Format::Gzip),
        (".tar.xz", Format::Xz),
        (".txz", Format::Xz),
    ]
    .into_iter()
    .find(|(s, _)| base.len() > s.len() && base.ends_with(s))
    .map(|(s, fmt)| (fmt, base.len() - s.len()))
}
pub(super) fn supported(path: &Path) -> bool {
    suffix(path).is_some()
}
pub(super) fn stem(path: &Path) -> String {
    let base = path.file_name().unwrap_or_default().to_string_lossy();
    let candidate = suffix(path).map_or(base.as_ref(), |(_, n)| &base[..n]);
    if safe_component(candidate) {
        candidate.to_owned()
    } else {
        "Extracted".to_string()
    }
}
fn format(path: &Path) -> io::Result<Format> {
    suffix(path)
        .map(|(fmt, _)| fmt)
        .ok_or_else(|| invalid("Unsupported archive format"))
}

const MAX_MEMBERS: usize = 20_000;
const MAX_NAMES: usize = 2 * 1024 * 1024;
const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn safe_component(s: &str) -> bool {
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "AUX" | "NUL" | "PRN" | "CON" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

#[derive(Default)]
struct Budget {
    names: HashSet<String>,
    name_bytes: usize,
    expanded: u64,
}
impl Budget {
    fn check(&mut self, name: &str, size: u64) -> io::Result<()> {
        let path = name.strip_suffix('/').unwrap_or(name);
        self.name_bytes += name.len();
        if self.names.len() >= MAX_MEMBERS
            || self.name_bytes > MAX_NAMES
            || name.len() >= u16::MAX as usize
            || size > MAX_BYTES - self.expanded
            || path.split('/').count() > MAX_DEPTH
        {
            return Err(invalid(
                "Archive limit exceeded (20,000 entries, 64 levels, 2 MiB of names, 8 GiB unpacked)",
            ));
        }
        self.expanded += size;
        if !path.split('/').all(safe_component) || !self.names.insert(path.to_lowercase()) {
            return Err(invalid(
                "An archive member name is unsafe or duplicates another Windows path",
            ));
        }
        Ok(())
    }
}

fn checked(meta: Metadata) -> io::Result<Metadata> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(invalid("Archive does not follow junctions or links"));
        }
    }
    if !(meta.is_dir() || meta.is_file()) {
        return Err(invalid("Archive does not follow links or special files"));
    }
    Ok(meta)
}

fn source(path: &Path) -> io::Result<File> {
    if !checked(fs::symlink_metadata(path)?)?.is_file() {
        return Err(invalid("Expected a regular file"));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .share_mode(FILE_SHARE_READ.0);
    }
    let file = options.open(path)?;
    if !checked(file.metadata()?)?.is_file() {
        return Err(invalid("File changed during Archive operation"));
    }
    Ok(file)
}

// Bound metadata reads even when an archive uses unusually large extra fields.
// Determine the count before the library reserves an index for every member.
struct Input<'a> {
    reader: BufReader<File>,
    remaining: &'a Cell<Option<u64>>,
}
impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(left) = self.remaining.get() {
            if left == 0 && !buf.is_empty() {
                return Err(invalid("ZIP metadata exceeds 16 MiB"));
            }
            let count = buf.len().min(left as usize);
            let n = self.reader.read(&mut buf[..count])?;
            self.remaining.set(Some(left - n as u64));
            Ok(n)
        } else {
            self.reader.read(buf)
        }
    }
}
impl Seek for Input<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.reader.seek(pos)
    }
}

fn inspect(
    file: &Path,
    cancel: &AtomicBool,
    mut process: impl FnMut(&mut ZipArchive<&mut Input>, usize, &str, bool, u64) -> io::Result<()>,
) -> io::Result<()> {
    let remaining = Cell::new(Some(16 * 1024 * 1024));
    let mut input = Input {
        reader: BufReader::new(source(file)?),
        remaining: &remaining,
    };
    let count = zip::unstable::read::ZipIterable::try_new(&mut input, Default::default())?.len();
    if count > MAX_MEMBERS {
        return Err(invalid("ZIP exceeds 20,000 entries"));
    }
    let mut zip = ZipArchive::new(&mut input)?;
    if zip.has_duplicate_names() || zip.len() != count {
        return Err(invalid("Duplicate ZIP entries"));
    }
    remaining.set(None);
    zip.validate_header_consistency()?;
    let mut budget = Budget::default();
    for i in 0..count {
        check_cancel(cancel)?;
        let item = zip.by_index_data(i)?;
        let name = item.name()?;
        let mode = item.unix_mode().unwrap_or(0) & 0o170000;
        let expected = if item.is_dir() { 0o040000 } else { 0o100000 };
        if item.is_symlink()
            || (mode != 0 && mode != expected)
            || item.enclosed_name().is_none()
            || (item.is_dir() && item.size() != 0)
        {
            return Err(invalid("Invalid ZIP path, link or special file"));
        }
        if item.encrypted() {
            return Err(invalid("Encrypted ZIP members are unsupported"));
        }
        budget.check(&name, item.size())?;
    }
    drop(budget);
    for i in 0..count {
        check_cancel(cancel)?;
        let item = zip.by_index_data(i)?;
        let name = item.name()?.into_owned();
        let (dir, size) = (item.is_dir(), item.size());
        process(&mut zip, i, &name, dir, size)?;
    }
    Ok(())
}

#[cfg(test)]
fn list(file: &Path) -> io::Result<Vec<String>> {
    list_with(file, &AtomicBool::new(false))
}
pub(super) fn list_with(file: &Path, cancel: &AtomicBool) -> io::Result<Vec<String>> {
    check_cancel(cancel)?;
    let mut entries = Vec::new();
    match format(file)? {
        Format::Zip => inspect(file, cancel, |_, _, name, _, _| {
            entries.push(name.to_owned());
            Ok(())
        })?,
        kind => tape::read(file, kind, cancel, |name, _, _, _| {
            entries.push(name.to_owned());
            Ok(())
        })?,
    }
    check_cancel(cancel)?;
    Ok(entries)
}

// Stage in the destination's parent. MoveFileW is a no-replace operation
// even when a different process creates the destination during the job.
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};
        unsafe { MoveFileW(&HSTRING::from(from), &HSTRING::from(to)) }?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
}

fn staged(destination: &Path, make: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let destination = std::path::absolute(destination)?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("Choose a destination inside a folder"))?;
    if !destination
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(safe_component)
    {
        return Err(invalid("Invalid destination name"));
    }
    if fs::symlink_metadata(&destination).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    checked(fs::symlink_metadata(parent)?)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = parent.join(format!(".odyssey-archive-{}-{nonce}", std::process::id()));
    fs::create_dir(&stage)?;
    let payload = stage.join("payload");
    let result = make(&payload).and_then(|()| publish(&payload, &destination));
    if result.is_ok() {
        let _ = fs::remove_dir(&stage);
    } else {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Archive operation cancelled",
        ))
    } else {
        Ok(())
    }
}
fn transfer(
    input: impl Read,
    output: &mut impl Write,
    size: u64,
    cancel: &AtomicBool,
) -> io::Result<()> {
    // The extra byte also forces EOF and the ZIP CRC check on exact sizes.
    let mut source = input.take(size + 1);
    let mut bytes = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        bytes += n as u64;
    }
    if bytes != size {
        return Err(invalid(
            "File length changed or disagrees with archive header",
        ));
    }
    Ok(())
}

#[cfg(test)]
fn extract(file: &Path, dest: &Path) -> io::Result<()> {
    extract_with(file, dest, &AtomicBool::new(false))
}
pub(super) fn extract_with(file: &Path, dest: &Path, cancel: &AtomicBool) -> io::Result<()> {
    staged(dest, |root| {
        fs::create_dir(root)?;
        let mut directories = HashSet::new();
        let mut dir_bytes = 0;
        let mut consume = |name: &str, dir: bool, size: u64, input: &mut dyn Read| {
            check_cancel(cancel)?;
            let mut path = root.to_path_buf();
            let mut parts = name.trim_end_matches('/').split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if dir || parts.peek().is_some() {
                    let relative = path
                        .strip_prefix(root)
                        .map_err(|_| invalid("Archive path outside staging"))?;
                    if !directories.contains(relative) {
                        dir_bytes += relative.as_os_str().len();
                        if directories.len() >= MAX_MEMBERS || dir_bytes > MAX_NAMES {
                            return Err(invalid("Too many nested archive directories"));
                        }
                        directories.insert(relative.to_owned());
                        fs::create_dir(&path)?;
                    }
                    if !checked(fs::symlink_metadata(&path)?)?.is_dir() {
                        return Err(invalid("Unexpected directory change"));
                    }
                }
            }
            if !dir {
                let mut output = File::create_new(path)?;
                transfer(input, &mut output, size, cancel)?;
                output.sync_all()?;
            }
            Ok(())
        };
        match format(file)? {
            Format::Zip => inspect(file, cancel, |zip, index, name, dir, size| {
                consume(name, dir, size, &mut zip.by_index(index)?)
            })?,
            kind => tape::read(file, kind, cancel, consume)?,
        }
        check_cancel(cancel)
    })
}

fn walk(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    mut process: impl FnMut(&str, &Metadata, Option<&File>) -> io::Result<()>,
) -> io::Result<()> {
    let mut budget = Budget::default();
    for path in paths {
        append(&mut process, &mut budget, path, "", cancel)?;
    }
    Ok(())
}
fn append(
    process: &mut impl FnMut(&str, &Metadata, Option<&File>) -> io::Result<()>,
    budget: &mut Budget,
    path: &Path,
    parent: &str,
    cancel: &AtomicBool,
) -> io::Result<()> {
    check_cancel(cancel)?;
    let leaf = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("Archive requires UTF-8 filenames"))?;
    let meta = checked(fs::symlink_metadata(path)?)?;
    let name = format!("{parent}{leaf}");
    if meta.is_dir() {
        let prefix = format!("{name}/");
        budget.check(&prefix, 0)?;
        process(&prefix, &meta, None)?;
        for child in fs::read_dir(path)? {
            append(process, budget, &child?.path(), &prefix, cancel)?;
        }
    } else {
        let input = source(path)?;
        let size = meta.len();
        budget.check(&name, size)?;
        process(&name, &meta, Some(&input))?;
        if input.metadata()?.modified()? != meta.modified()? {
            return Err(invalid("Source changed during compression"));
        }
    }
    Ok(())
}

#[cfg(test)]
fn compress(paths: &[PathBuf], destination: &Path) -> io::Result<()> {
    compress_with(paths, destination, &AtomicBool::new(false))
}
pub(super) fn compress_with(
    paths: &[PathBuf],
    destination: &Path,
    cancel: &AtomicBool,
) -> io::Result<()> {
    if paths.is_empty() {
        return Err(invalid("Choose files to compress"));
    }
    let output = std::path::absolute(destination)?;
    let parent = output
        .parent()
        .ok_or_else(|| invalid("Invalid archive destination"))?
        .canonicalize()?;
    for path in paths {
        if checked(fs::symlink_metadata(path)?)?.is_dir()
            && parent.starts_with(path.canonicalize()?)
        {
            return Err(invalid(
                "Choose an archive destination outside the selected folders",
            ));
        }
    }
    staged(&output, |target| {
        check_cancel(cancel)?;
        let writer = BufWriter::with_capacity(64 * 1024, File::create_new(target)?);
        let mut output = match format(destination)? {
            Format::Zip => {
                let mut zip = ZipWriter::new(writer);
                walk(paths, cancel, |name, meta, file| {
                    if let Some(input) = file {
                        let size = meta.len();
                        let options = SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated)
                            .compression_level(Some(1))
                            .large_file(size >= u32::MAX as u64);
                        zip.start_file(name, options)?;
                        transfer(input, &mut zip, size, cancel)?;
                    } else {
                        zip.add_directory(name, SimpleFileOptions::default())?;
                    }
                    Ok(())
                })?;
                zip.finish()?
            }
            kind => tape::write(paths, writer, kind, cancel)?,
        };
        output.flush()?;
        output.get_ref().sync_all()?;
        check_cancel(cancel)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(test: impl FnOnce(&Path)) {
        let path = std::env::temp_dir().join(format!(
            "Odyssey ZIP Ω-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        test(&path);
        fs::remove_dir_all(&path).unwrap();
    }

    #[test]
    fn cancelled_zip_leaves_no_published_or_staged_output() {
        fixture(|dir| {
            let source = dir.join("item.txt");
            fs::write(&source, b"contents").unwrap();
            let target = dir.join("archive.zip");
            let cancel = AtomicBool::new(true);
            assert!(compress_with(std::slice::from_ref(&source), &target, &cancel).is_err());
            assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
            compress(&[source], &target).unwrap();
            assert!(extract_with(&target, &dir.join("out"), &cancel).is_err());
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        })
    }
    #[test]
    fn round_trip_and_keep_both_destinations_unchanged_on_collision() {
        fixture(|root| {
            let folder = root.join("Résumé 2026");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("report.txt"), b"notes").unwrap();
            fs::create_dir(folder.join("empty")).unwrap();
            fs::write(root.join("second.txt"), vec![7; 131_075]).unwrap();
            let archive = root.join("archive.zip");
            let out = root.join("expanded");
            compress(&[folder.clone(), root.join("second.txt")], &archive).unwrap();
            let bytes = fs::read(&archive).unwrap();
            assert!(compress(std::slice::from_ref(&folder), &archive).is_err());
            assert_eq!(fs::read(&archive).unwrap(), bytes);
            let names = list(&archive).unwrap();
            assert!(names.iter().any(|s| s == "Résumé 2026/empty/"));
            assert_eq!(names.len(), 4);
            extract(&archive, &out).unwrap();
            assert!(out.join("Résumé 2026/empty").is_dir());
            assert_eq!(
                fs::read(out.join("Résumé 2026/report.txt")).unwrap(),
                b"notes"
            );
            assert_eq!(fs::read(out.join("second.txt")).unwrap(), vec![7; 131_075]);
            fs::write(out.join("second.txt"), b"changed").unwrap();
            assert!(extract(&archive, &out).is_err());
            assert_eq!(fs::read(out.join("second.txt")).unwrap(), b"changed");
            assert!(compress(std::slice::from_ref(&folder), &folder.join("inside.zip")).is_err());
        });
    }

    #[test]
    fn rejects_absolute_relative_device_stream_and_duplicate_paths() {
        for name in [
            "",
            "/",
            ".",
            "..",
            "../x",
            "/etc",
            "sub/../else",
            "A/./B",
            "x//y",
            "NUL.log",
            "aux",
            "prN.txt",
            "COM1",
            "LPT².txt",
            "con .dat",
            "foo.",
            "name ",
            "data:stream",
            "C:temp",
            "D:/main",
            r"..\x",
            r"\\server\share\x",
            "zero\0name",
        ] {
            assert!(Budget::default().check(name, 0).is_err(), "{name:?}");
        }
        let mut budget = Budget::default();
        budget.check("Dir/", 0).unwrap();
        assert!(budget.check("dir", 1).is_err());
        assert!(Budget::default().check("a", MAX_BYTES + 1).is_err());
        assert!(
            Budget::default()
                .check(&"a/".repeat(MAX_DEPTH + 1), 0)
                .is_err()
        );
    }

    #[test]
    fn refuses_links_above_destination_and_colliding_members_before_publication() {
        fixture(|root| {
            for (n, name) in ["../other", "Report", "report/file", "link"]
                .iter()
                .enumerate()
            {
                let zip = root.join(format!("{n}.zip"));
                let mut writer = ZipWriter::new(File::create_new(&zip).unwrap());
                writer
                    .start_file("report", SimpleFileOptions::default())
                    .unwrap();
                if *name == "link" {
                    writer
                        .add_symlink("link", "../other", SimpleFileOptions::default())
                        .unwrap();
                } else {
                    writer
                        .start_file(*name, SimpleFileOptions::default())
                        .unwrap();
                }
                writer.finish().unwrap();
                let out = root.join("expanded");
                assert!(extract(&zip, &out).is_err(), "{name}");
                assert!(!out.try_exists().unwrap());
                assert!(!root.join("other").try_exists().unwrap());
                assert_eq!(fs::read_dir(root).unwrap().count(), n + 1);
            }
        });
    }

    #[test]
    fn corrupt_member_leaves_no_partial_tree() {
        fixture(|root| {
            let zip = root.join("bad.zip");
            let mut writer = ZipWriter::new(File::create_new(&zip).unwrap());
            writer
                .start_file(
                    "test",
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )
                .unwrap();
            writer.write_all(b"payload").unwrap();
            writer.finish().unwrap();
            let mut bytes = fs::read(&zip).unwrap();
            let offset = bytes.windows(7).position(|w| w == b"payload").unwrap();
            bytes[offset] ^= 1;
            fs::write(&zip, bytes).unwrap();
            assert!(extract(&zip, &root.join("bad")).is_err());
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        });
    }

    #[test]
    fn late_destination_collision_does_not_replace_existing_file() {
        fixture(|root| {
            let target = root.join("output.zip");
            assert!(
                staged(&target, |stage| {
                    fs::write(stage, b"new")?;
                    fs::write(&target, b"preserve")
                })
                .is_err()
            );
            assert_eq!(fs::read(target).unwrap(), b"preserve");
        });
    }

    #[test]
    fn archive_suffixes_strip_only_recognized_formats() {
        for ext in ["zip", "TAR", "TaR.Gz", "tgz", "tar.xz", "TXZ"] {
            let name = format!("Photos.Ω.{ext}");
            assert!(supported(Path::new(&name)));
            assert_eq!(stem(Path::new(&name)), "Photos.Ω");
        }
        assert!(!supported(Path::new("docs.tar.gz.txt")));
        assert!(!supported(Path::new("docs.gz")));
        assert_eq!(stem(Path::new("...tar.gz")), "Extracted");
    }

    #[test]
    fn tar_round_trip_long_unicode_empty_and_conflicts() {
        fixture(|root| {
            let dir = root.join("Ω");
            fs::create_dir(&dir).unwrap();
            fs::create_dir(dir.join("empty")).unwrap();
            let long = format!("{}.txt", "r".repeat(104));
            let bytes = vec![0x61; 131_079];
            fs::write(dir.join(&long), &bytes).unwrap();
            for ext in ["tar", "tar.gz", "tar.xz", "tgz", "txz"] {
                let archive = root.join(format!("docs.{ext}"));
                let out = root.join(format!("expanded-{ext}"));
                compress(std::slice::from_ref(&dir), &archive).unwrap();
                let records = list(&archive).unwrap();
                assert!(records.contains(&format!("Ω/{long}")));
                assert!(records.contains(&"Ω/empty/".to_string()));
                extract(&archive, &out).unwrap();
                let file = out.join("Ω").join(&long);
                assert_eq!(fs::read(&file).unwrap(), bytes);
                assert!(out.join("Ω/empty").is_dir());
                fs::write(&file, b"protected").unwrap();
                assert!(extract(&archive, &out).is_err());
                assert_eq!(fs::read(&file).unwrap(), b"protected");
                assert!(compress(std::slice::from_ref(&dir), &archive).is_err());
                assert!(
                    compress(
                        std::slice::from_ref(&dir),
                        &dir.join(format!("inside.{ext}"))
                    )
                    .is_err()
                );
            }
        });
    }

    #[test]
    fn tar_cancellation_and_damaged_trailers_never_publish() {
        fixture(|root| {
            let path = root.join("file");
            fs::write(&path, b"data").unwrap();
            let cancel = AtomicBool::new(true);
            for ext in ["tar", "tar.gz", "tar.xz"] {
                let archive = root.join(format!("out.{ext}"));
                let dest = root.join("extract");
                let paths = std::slice::from_ref(&path);
                assert_eq!(
                    compress_with(paths, &archive, &cancel).unwrap_err().kind(),
                    io::ErrorKind::Interrupted
                );
                assert!(!archive.exists());
                compress(paths, &archive).unwrap();
                assert_eq!(
                    list_with(&archive, &cancel).unwrap_err().kind(),
                    io::ErrorKind::Interrupted
                );
                assert_eq!(
                    extract_with(&archive, &dest, &cancel).unwrap_err().kind(),
                    io::ErrorKind::Interrupted
                );
                let mut data = fs::read(&archive).unwrap();
                data.pop();
                fs::write(&archive, data).unwrap();
                assert!(list(&archive).is_err(), "{ext}");
                assert!(extract(&archive, &dest).is_err(), "{ext}");
                assert!(!dest.exists());
            }
            assert_eq!(fs::read_dir(root).unwrap().count(), 4);
        });
    }

    #[test]
    fn tar_rejects_unsafe_names_links_and_duplicate_targets() {
        fixture(|root| {
            for (i, (name, ty)) in [
                ("../outside", tar::EntryType::Regular),
                ("EXISTING", tar::EntryType::Regular),
                ("file", tar::EntryType::Symlink),
                ("other", tar::EntryType::Link),
                ("bad:stream", tar::EntryType::Regular),
                ("pipe", tar::EntryType::Fifo),
            ]
            .into_iter()
            .enumerate()
            {
                let archive = root.join(format!("{i}.tar"));
                let mut tar = tar::Builder::new(File::create_new(&archive).unwrap());
                for (name, kind) in [("existing", tar::EntryType::Regular), (name, ty)] {
                    let mut h = tar::Header::new_gnu();
                    h.set_mode(0o644);
                    h.set_size(0);
                    h.set_entry_type(kind);
                    h.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
                    h.set_cksum();
                    tar.append(&h, io::empty()).unwrap();
                }
                drop(tar.into_inner().unwrap());
                assert!(list(&archive).is_err(), "{name}");
                let dest = root.join("extract");
                assert!(extract(&archive, &dest).is_err(), "{name}");
                assert!(!dest.exists());
                assert!(!root.join("outside").exists());
                assert_eq!(fs::read_dir(root).unwrap().count(), i + 1);
            }
        })
    }

    #[test]
    fn honor_pax_path_and_reject_unsafe_names() {
        fixture(|root| {
            for (i, name) in ["./ordinary/ok.txt", "../outside"].into_iter().enumerate() {
                let archive = root.join(format!("{i}.tar"));
                let mut tar = tar::Builder::new(File::create_new(&archive).unwrap());
                let mut global = tar::Header::new_gnu();
                let comment = b"16 comment=HEAD\n";
                global.set_size(comment.len() as u64);
                global.set_entry_type(tar::EntryType::new(b'g'));
                tar.append_data(&mut global, "pax_global_header", &comment[..])
                    .unwrap();
                tar.append_pax_extensions([("path", name.as_bytes())])
                    .unwrap();
                let mut h = tar::Header::new_gnu();
                h.set_mode(0o644);
                h.set_size(1);
                tar.append_data(&mut h, "other", &b"x"[..]).unwrap();
                drop(tar.into_inner().unwrap());
                let out = root.join(format!("out-{i}"));
                if i == 0 {
                    extract(&archive, &out).unwrap();
                    assert_eq!(fs::read(out.join("ordinary/ok.txt")).unwrap(), b"x");
                } else {
                    assert!(extract(&archive, &out).is_err());
                    assert!(!out.exists());
                }
            }
        })
    }
}
