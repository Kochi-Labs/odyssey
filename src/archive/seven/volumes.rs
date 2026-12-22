//! A 7-Zip split set is a single stream cut at fixed byte offsets. Validate
//! the first header before looking up any sibling. Never enumerate a folder.
use flate2::Crc;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat, openat2};
use std::{
    collections::{HashSet, hash_map::RandomState},
    ffi::OsString,
    fs::File,
    hash::BuildHasher,
    io::{self, Read, Seek, SeekFrom},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileExt, MetadataExt},
    },
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_PARTS: u64 = 128;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOCTTY)
    .union(OFlags::NONBLOCK);

fn split(source: &Path) -> bool {
    let raw = source.as_os_str().as_bytes();
    raw.get(raw.len().saturating_sub(7)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(b".7z.001"))
}

fn changed() -> io::Error {
    io::Error::other("A 7z volume changed. Open the first volume again.")
}

// Require a complete start header in .001. A zeroed or malformed start
// header must not trigger the decoder's recovery scan across sibling files.
fn length(file: &File) -> io::Result<u64> {
    let mut start = [0; 32];
    file.read_exact_at(&mut start, 0)?;
    let mut crc = Crc::new();
    crc.update(&start[12..]);
    let offset = u64::from_le_bytes(start[12..20].try_into().unwrap());
    let size = u64::from_le_bytes(start[20..28].try_into().unwrap());
    if &start[..7] != b"7z\xBC\xAF\x27\x1C\0"
        || start[8..12] != crc.sum().to_le_bytes()
        || size == 0
        || size > super::MEMORY_KIB as u64 * 1024
    {
        return Err(io::Error::other("Invalid or unsupported 7z start header."));
    }
    offset
        .checked_add(size)
        .and_then(|v| v.checked_add(32))
        .ok_or(io::ErrorKind::InvalidData.into())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn read(file: &File) -> io::Result<Self> {
        let m = file.metadata()?;
        if !m.is_file() {
            return Err(io::Error::other("7z volumes must be regular files."));
        }
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

fn parent(source: &Path) -> io::Result<File> {
    let dir = source
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(File::from(openat2(
        CWD,
        dir,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?))
}

fn part_name(source: &Path, number: usize) -> OsString {
    let mut name = source.file_stem().unwrap().to_owned();
    name.push(format!(".{number:03}"));
    name
}

fn metadata(folder: &File, source: &Path, n: usize) -> io::Result<Stamp> {
    let fd = openat(
        folder,
        part_name(source, n),
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Stamp::read(&File::from(fd))
}

fn no_extra(folder: &File, source: &Path, count: usize) -> io::Result<()> {
    match metadata(folder, source, count + 1) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(io::Error::other(
            "Unexpected extra or inaccessible 7z volume.",
        )),
    }
}

pub(in crate::archive) fn snapshot(source: &Path) -> io::Result<Option<u64>> {
    if !split(source) {
        return Ok(None);
    }
    let folder = parent(source)?;
    metadata(&folder, source, 1)?;
    let first = File::from(openat(&folder, part_name(source, 1), READ, Mode::empty())?);
    let set = Volumes::open(source, &first, &AtomicBool::new(false))?.ok_or_else(changed)?;
    static KEY: OnceLock<RandomState> = OnceLock::new();
    Ok(Some(KEY.get_or_init(RandomState::new).hash_one(&set.parts)))
}

pub(super) struct Volumes {
    source: PathBuf,
    folder: File,
    parts: Vec<Stamp>,
    total: u64,
    position: u64,
    active: Option<(usize, File)>,
}

impl Volumes {
    pub(super) fn open(
        source: &Path,
        first: &File,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let initial = Stamp::read(first)?;
        if initial.size < 32 {
            return Err(io::Error::other(
                "The first 7z volume must contain a complete header.",
            ));
        }
        if !split(source) {
            if length(first)? != initial.size {
                return Err(io::Error::other(
                    "Incomplete 7z archive. Open the first volume.",
                ));
            }
            return Ok(None);
        }
        let folder = parent(source)?;
        if metadata(&folder, source, 1)? != initial {
            return Err(changed());
        }
        let total = length(first)?;
        let count = total.div_ceil(initial.size);
        if count > MAX_PARTS || initial.size > total {
            return Err(io::Error::other(
                "Invalid 7z volume size or more than 128 volumes.",
            ));
        }
        let mut parts = Vec::with_capacity(count as usize);
        let mut files = HashSet::new();
        for n in 1..=count {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let stamp = metadata(&folder, source, n as usize).map_err(|e| {
                io::Error::new(e.kind(), format!("Cannot open 7z volume {n:03}: {e}"))
            })?;
            let expected = initial.size.min(total - (n - 1) * initial.size);
            if stamp.size != expected
                || !files.insert((stamp.dev, stamp.ino))
                || (n == 1 && stamp != initial)
            {
                return Err(io::Error::other("Inconsistent or repeated 7z volume."));
            }
            parts.push(stamp);
        }
        no_extra(&folder, source, parts.len())?;
        Ok(Some(Self {
            source: source.to_owned(),
            folder,
            parts,
            total,
            position: 0,
            active: None,
        }))
    }

    fn verify_active(&self) -> io::Result<()> {
        if let Some((index, file)) = &self.active
            && Stamp::read(file)? != self.parts[*index]
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        self.verify_active()?;
        let folder = parent(&self.source)?;
        for (i, before) in self.parts.iter().enumerate() {
            if metadata(&folder, &self.source, i + 1)? != *before {
                return Err(changed());
            }
        }
        no_extra(&folder, &self.source, self.parts.len())
    }
}

impl Read for Volumes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.total {
            return Ok(0);
        }
        let width = self.parts[0].size;
        let index = (self.position / width) as usize;
        let offset = self.position % width;
        // Open one body at a time. A seek into another part checks the old
        // descriptor before closing it, and the new descriptor before reading.
        if self.active.as_ref().is_none_or(|(n, _)| *n != index) {
            self.verify_active()?;
            let file = File::from(openat(
                &self.folder,
                part_name(&self.source, index + 1),
                READ,
                Mode::empty(),
            )?);
            if Stamp::read(&file)? != self.parts[index] {
                return Err(changed());
            }
            self.active = Some((index, file));
        }
        let len = (self.parts[index].size - offset).min(buf.len() as u64) as usize;
        let n = self
            .active
            .as_ref()
            .unwrap()
            .1
            .read_at(&mut buf[..len], offset)?;
        if n == 0 {
            return Err(changed());
        }
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Volumes {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.total.checked_add_signed(delta),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Transfer;
    use std::{fs, io::Cursor, os::unix::fs::symlink};

    fn fixture(folder: &Path) -> (PathBuf, Vec<u8>) {
        let mut writer = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        writer.set_content_methods(vec![sevenz_rust2::EncoderMethod::COPY.into()]);
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("member.txt"),
                Some(&[42u8; 280][..]),
            )
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let source = folder.join("part.7Z.001");
        for (i, chunk) in bytes.chunks(80).enumerate() {
            fs::write(folder.join(part_name(&source, i + 1)), chunk).unwrap();
        }
        (source, bytes)
    }

    #[test]
    fn reads_only_declared_parts_and_rechecks_each_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let (source, bytes) = fixture(dir.path());
        let first = File::open(&source).unwrap();
        let cancel = AtomicBool::new(false);
        let before = snapshot(&source).unwrap().unwrap();
        let mut set = Volumes::open(&source, &first, &cancel).unwrap().unwrap();
        assert!(set.active.is_none());
        set.seek(SeekFrom::End(-8)).unwrap();
        let mut last = [0; 8];
        set.read_exact(&mut last).unwrap();
        assert_eq!(last, bytes[bytes.len() - 8..]);
        set.rewind().unwrap();
        let mut content = Vec::new();
        set.read_to_end(&mut content).unwrap();
        assert_eq!(content, bytes);
        let mut transfer = Transfer {
            creation: None,
            reviewed: None,
            cancel: &cancel,
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        };
        let mut copied = Vec::new();
        super::super::visit(
            &source,
            &first,
            None,
            &mut transfer,
            |_, _, _, _, reader| {
                reader.read_to_end(&mut copied)?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(copied, [42; 280]);
        let second = dir.path().join(part_name(&source, 2));
        let moved = dir.path().join("old");
        fs::rename(&second, &moved).unwrap();
        assert!(snapshot(&source).is_err());
        fs::copy(&moved, &second).unwrap();
        assert_ne!(snapshot(&source).unwrap().unwrap(), before);
        assert!(set.verify().is_err());
        set.seek(SeekFrom::Start(80)).unwrap();
        assert!(set.read(&mut last).is_err());
    }

    #[test]
    fn conflicting_symlink_duplicate_and_excess_parts_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let (source, bytes) = fixture(dir.path());
        let second = dir.path().join(part_name(&source, 2));
        let extra = dir
            .path()
            .join(part_name(&source, bytes.len().div_ceil(80) + 1));
        fs::write(&extra, b"extra").unwrap();
        assert!(snapshot(&source).is_err());
        fs::remove_file(&extra).unwrap();
        fs::remove_file(&second).unwrap();
        symlink(&source, &second).unwrap();
        assert!(snapshot(&source).is_err());
        fs::remove_file(&second).unwrap();
        fs::hard_link(&source, &second).unwrap();
        assert!(snapshot(&source).is_err());
        let mut first = bytes[..80].to_vec();
        first[12..20].copy_from_slice(&(MAX_PARTS * 80).to_le_bytes());
        let mut crc = Crc::new();
        crc.update(&first[12..32]);
        first[8..12].copy_from_slice(&crc.sum().to_le_bytes());
        fs::write(&source, first).unwrap();
        assert!(snapshot(&source).unwrap_err().to_string().contains("128"));
    }
}
