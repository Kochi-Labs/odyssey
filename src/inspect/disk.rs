//! A private sparse file with four slots per bucket. A hit reads at most four
//! headers and one small pixel buffer. Overwriting the oldest slot bounds disk
//! use without a directory walk, an index database or a cleanup timer.
use gtk::{gdk, gio, glib, prelude::*};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    fs::{File, Metadata},
    io::{self, ErrorKind},
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const WAYS: u64 = 4;
const HEADER: usize = 74; // key + checksum + timestamp + width and height
const SLOT: u64 = 128 * 128 * 4 + HEADER as u64;
const MAGIC: &[u8; 8] = b"ODYTHM01";
const PREFIX: u64 = 16;
static EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

fn local(file: &File) -> bool {
    // A native GFile can still be an SMB, FUSE or NFS mount. Use the same
    // conservative local filesystem list as the optional content index.
    rustix::fs::fstatfs(file).is_ok_and(|fs| {
        matches!(
            fs.f_type as u64,
            0xef53 | 0x9123683e | 0x58465342 | 0x01021994
        )
    })
}

fn open(root: &Path, create: bool) -> io::Result<File> {
    if create {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)?;
    }
    let dir = openat2(
        CWD,
        root,
        OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::PATH,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let dir = File::from(dir);
    if !local(&dir) {
        return Err(ErrorKind::Unsupported.into());
    }
    let mut flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    if create {
        flags |= OFlags::CREATE;
    }
    let file = File::from(openat2(
        &dir,
        "odyssey-thumbnails-v1",
        flags,
        if create {
            Mode::from_raw_mode(0o600)
        } else {
            Mode::empty()
        },
        ResolveFlags::NO_SYMLINKS,
    )?);
    let m = file.metadata()?;
    // SAFETY: geteuid has no arguments.
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
        || !local(&file)
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn stamp(file: &File) -> io::Result<u64> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(0);
    }
    let mut buf = [0u8; PREFIX as usize];
    file.read_exact_at(&mut buf[..8], 0)?;
    if &buf[..8] != MAGIC {
        return Err(ErrorKind::InvalidData.into());
    }
    // A crash between writing the signature and generation leaves no slots.
    if len < PREFIX {
        return Ok(0);
    }
    file.read_exact_at(&mut buf[8..], 8)?;
    Ok(u64::from_le_bytes(buf[8..].try_into().unwrap()))
}

fn reset(file: &File, generation: u64) -> io::Result<()> {
    file.set_len(0)?;
    file.write_all_at(MAGIC, 0)?;
    file.write_all_at(&generation.to_le_bytes(), 8)
}

fn purge(root: &Path) -> io::Result<()> {
    let file = match open(root, false) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    file.lock()?;
    let next = stamp(&file)?.wrapping_add(1);
    reset(&file, next)
}

pub(crate) async fn clear_thumbnail_cache() -> io::Result<()> {
    EPOCH.fetch_add(1, Ordering::AcqRel);
    gio::spawn_blocking(|| purge(&glib::user_cache_dir()))
        .await
        .map_err(|_| ErrorKind::Other)?
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
    hash.update(bytes);
    hash.digest().try_into().unwrap()
}

pub(super) struct Entry {
    file: File,
    generation: u64,
    key: [u8; 32],
    bucket: u64,
    epoch: u64,
}

impl Entry {
    pub(super) fn for_source(
        file: &File,
        revision: &Metadata,
        kind: &str,
        started: u64,
    ) -> Option<Self> {
        // Tests use private temp roots via Entry::at.
        if cfg!(test) || started != epoch() || !local(file) {
            return None;
        }
        let mib = std::env::var("ODYSSEY_THUMBNAIL_CACHE_MIB")
            .ok()
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(64)
            .min(4096);
        if mib == 0 {
            return None;
        }
        Self::at(
            &glib::user_cache_dir(),
            revision,
            kind,
            started,
            u64::from(mib) << 20,
        )
        .ok()
    }

    fn at(root: &Path, meta: &Metadata, kind: &str, started: u64, cap: u64) -> io::Result<Self> {
        let file = open(root, true)?;
        let token = format!(
            "{kind}/{}/{}/{}/{}/{}/{}/{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        );
        let key = digest(token.as_bytes());
        let buckets = cap.saturating_sub(PREFIX) / SLOT / WAYS;
        if buckets == 0 {
            return Err(ErrorKind::InvalidInput.into());
        }
        let bucket =
            PREFIX + (u64::from_le_bytes(key[..8].try_into().unwrap()) % buckets) * WAYS * SLOT;
        file.lock()?;
        let mut generation = stamp(&file)?;
        if generation == 0 || file.metadata()?.len() > cap {
            generation = generation.wrapping_add(1).max(1);
            reset(&file, generation)?;
        }
        file.unlock()?;
        Ok(Self {
            file,
            generation,
            key,
            bucket,
            epoch: started,
        })
    }

    fn slot(&self) -> (u64, Option<[u8; HEADER]>) {
        let mut oldest = (u64::MAX, self.bucket);
        for index in 0..WAYS {
            let offset = self.bucket + SLOT * index;
            let mut head = [0; HEADER];
            if self.file.read_exact_at(&mut head, offset).is_err() {
                return (offset, None);
            }
            if head[..32] == self.key {
                return (offset, Some(head));
            }
            oldest = oldest.min((u64::from_le_bytes(head[64..72].try_into().unwrap()), offset));
        }
        (oldest.1, None)
    }

    pub(super) fn read(&self) -> Option<gdk::Texture> {
        let (offset, head) = self.slot();
        let head = head?;
        let (w, h) = (head[72], head[73]);
        if !(1..=128).contains(&w) || !(1..=128).contains(&h) {
            return None;
        }
        let stride = 4 * usize::from(w);
        let mut pixels = vec![0; stride * usize::from(h)];
        self.file
            .read_exact_at(&mut pixels, offset + HEADER as u64)
            .ok()?;
        if digest(&pixels) != head[32..64]
            || self.epoch != epoch()
            || stamp(&self.file).ok()? != self.generation
        {
            return None;
        }
        let format = if cfg!(target_endian = "little") {
            gdk::MemoryFormat::B8g8r8a8Premultiplied
        } else {
            gdk::MemoryFormat::A8r8g8b8Premultiplied
        };
        Some(
            gdk::MemoryTexture::new(
                w.into(),
                h.into(),
                format,
                &glib::Bytes::from_owned(pixels),
                stride,
            )
            .upcast(),
        )
    }

    pub(super) fn write(self, texture: &gdk::Texture) -> io::Result<()> {
        let (w, h) = (texture.width(), texture.height());
        if !(1..=128).contains(&w) || !(1..=128).contains(&h) {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut pixels = vec![0; (w * h * 4) as usize];
        texture.download(&mut pixels, w as usize * 4);
        let mut head = [0; HEADER];
        head[..32].copy_from_slice(&self.key);
        head[32..64].copy_from_slice(&digest(&pixels));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        head[64..72].copy_from_slice(&now.to_le_bytes());
        head[72] = w as u8;
        head[73] = h as u8;
        self.file.lock()?;
        if self.epoch != epoch() || stamp(&self.file)? != self.generation {
            return Ok(());
        }
        let (offset, _) = self.slot();
        // Publish the key last. A torn pixel write or an overlapping read
        // fails the digest check and becomes a harmless cache miss.
        self.file.write_all_at(&pixels, offset + HEADER as u64)?;
        self.file.write_all_at(&head, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> gdk::Texture {
        gdk::MemoryTexture::new(
            2,
            1,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255, 0, 0, 255, 0, 255, 0, 255]),
            8,
        )
        .upcast()
    }

    #[test]
    fn recover_incomplete_generation_but_never_truncate_foreign_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let file = open(root, true).unwrap();
        file.write_all_at(MAGIC, 0).unwrap();
        purge(root).unwrap();
        let meta = root.metadata().unwrap();
        let entry = || Entry::at(root, &meta, "jpeg", epoch(), 1 << 20).unwrap();
        entry().write(&image()).unwrap();
        assert!(entry().read().is_some());
        file.write_all_at(b"unrelated", 0).unwrap();
        let len = file.metadata().unwrap().len();
        assert!(purge(root).is_err());
        assert_eq!(file.metadata().unwrap().len(), len);
    }

    #[test]
    fn cache_checks_revisions_corruption_and_generation_on_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let original = root.join("file");
        std::fs::write(&original, b"document").unwrap();
        let meta = original.metadata().unwrap();
        let entry = || Entry::at(root, &meta, "pdf", epoch(), 1 << 20).unwrap();
        let expected = image();
        let pending = entry();
        assert!(entry().read().is_none());
        entry().write(&expected).unwrap();
        let hit = entry().read().unwrap();
        let mut pixels = [0; 8];
        hit.download(&mut pixels, 8);
        let mut exact = [0; 8];
        expected.download(&mut exact, 8);
        assert_eq!(pixels, exact);
        std::fs::write(root.join("other"), b"document").unwrap();
        std::fs::rename(root.join("other"), &original).unwrap();
        assert!(
            Entry::at(root, &original.metadata().unwrap(), "pdf", epoch(), 1 << 20)
                .unwrap()
                .read()
                .is_none()
        );
        let current = entry();
        let offset = current.slot().0;
        current
            .file
            .write_all_at(&[0; 8], offset + HEADER as u64)
            .unwrap();
        assert!(entry().read().is_none());
        entry().write(&expected).unwrap();
        purge(root).unwrap();
        pending.write(&expected).unwrap();
        assert!(entry().read().is_none());
        assert_eq!(std::fs::read(original).unwrap(), b"document");
    }

    #[test]
    fn quota_evicts_old_slots_and_rejects_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let meta = root.metadata().unwrap();
        let texture = image();
        let cap = PREFIX + WAYS * SLOT;
        for index in 0..10 {
            Entry::at(root, &meta, &index.to_string(), epoch(), cap)
                .unwrap()
                .write(&texture)
                .unwrap();
        }
        let cache = root.join("odyssey-thumbnails-v1");
        assert!(cache.metadata().unwrap().len() <= cap);
        assert_eq!(cache.metadata().unwrap().mode() & 0o077, 0);
        assert!(
            Entry::at(root, &meta, "0", epoch(), cap)
                .unwrap()
                .read()
                .is_none()
        );
        assert!(
            Entry::at(root, &meta, "9", epoch(), cap)
                .unwrap()
                .read()
                .is_some()
        );
        let other = root.join("other");
        std::fs::rename(&cache, &other).unwrap();
        std::os::unix::fs::symlink(&other, &cache).unwrap();
        let before = std::fs::read(&other).unwrap();
        assert!(purge(root).is_err());
        assert_eq!(std::fs::read(other).unwrap(), before);
    }
}
