//! User-requested, immutable name snapshots. Live search remains independent.
//! A query touches the filesystem only for matching paths. It cannot discover
//! new names until a rebuild, and never trusts cached file metadata.
use super::search::{self, attributes, running};
use crate::model::{Entry, Filter, ItemKind, Matcher, invalid_filter};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const MAX_NAMES: usize = 250_000;
const MAX_BYTES: u64 = 32 << 20;
const MAX_PATH: usize = 96 << 10;
const MAGIC: &[u8; 8] = b"ODYNAME1";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Search index is invalid or stale. Rebuild it for this folder.",
    )
}

fn directory_id(path: &Path) -> io::Result<[u8; 16]> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::*;
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let dir = options.open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || attributes(&meta).1 {
        return Err(invalid());
    }
    let (volume, file) = search::identity(&dir)?;
    let mut id = [0; 16];
    id[..8].copy_from_slice(&volume.to_le_bytes());
    id[8..].copy_from_slice(&file.to_le_bytes());
    Ok(id)
}

struct Snapshot {
    root: PathBuf,
    path: PathBuf,
}

impl Snapshot {
    fn local(root: &Path) -> io::Result<Self> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("Local app data is unavailable."))?;
        Self::new(root, &base.join("Odyssey").join("Search-v1"))
    }

    fn new(root: &Path, dir: &Path) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        let key = root
            .to_str()
            .filter(|s| s.len() <= MAX_PATH)
            .ok_or_else(|| io::Error::other("This folder name cannot be indexed."))?;
        // Stable FNV-1a cache filename. The full root is checked in the header.
        let key = key.bytes().fold(0xcbf29ce484222325u64, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
        Ok(Self {
            root,
            path: dir.join(format!("{key:016x}.idx")),
        })
    }

    fn rebuild(
        &self,
        exclusions: &str,
        hidden: bool,
        cancel: &AtomicBool,
    ) -> io::Result<(usize, usize)> {
        running(cancel)?;
        if exclusions.len() > 4096 {
            return Err(io::Error::other("Exclusions are limited to 4,096 bytes."));
        }
        let exclusions: HashSet<_> = exclusions
            .split(';')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_lowercase)
            .collect();
        if exclusions
            .iter()
            .any(|s| s.contains(['/', '\\', ':', '\0']) || s == "." || s == "..")
        {
            return Err(io::Error::other(
                "Separate file or folder names with semicolons. Paths are not supported.",
            ));
        }
        let id = directory_id(&self.root)?;
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        if directory_id(dir)? == id {
            return Err(io::Error::other("The index folder cannot index itself."));
        }
        let cache = fs::canonicalize(dir)?;
        let root = fs::canonicalize(&self.root)?;
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let tmp = self.path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let file = File::create_new(&tmp)?;
        let result = (|| {
            let mut out = BufWriter::new(file);
            let key = self.root.as_os_str().as_encoded_bytes();
            out.write_all(MAGIC)?;
            out.write_all(&id)?;
            out.write_all(&[hidden as u8])?;
            out.write_all(key)?;
            // Four zero bytes terminate the sequence of length-prefixed paths.
            let mut bytes = MAGIC.len() + id.len() + 1 + key.len() + 4;
            let mut count = 0;
            let mut unsupported = 0;
            let skipped = search::walk_filtered(&root, hidden, cancel, |item, _| {
                let path = item.path();
                if path == cache {
                    return Ok(false);
                }
                let relative = path.strip_prefix(&root).map_err(|_| invalid())?;
                let Some(text) = relative.to_str().filter(|s| s.len() <= MAX_PATH) else {
                    unsupported += 1;
                    return Ok(false);
                };
                if !exclusions.is_empty()
                    && exclusions.contains(&item.file_name().to_string_lossy().to_lowercase())
                {
                    return Ok(false);
                }
                bytes += 4 + text.len();
                if count >= MAX_NAMES || bytes as u64 > MAX_BYTES {
                    return Err(io::Error::other(
                        "Index exceeds 250,000 names or 32 MiB. Choose a smaller folder or exclude more names.",
                    ));
                }
                out.write_all(&(text.len() as u32).to_le_bytes())?;
                out.write_all(text.as_bytes())?;
                count += 1;
                Ok(true)
            })?;
            out.write_all(&0u32.to_le_bytes())?;
            out.flush()?;
            out.get_ref().sync_all()?;
            drop(out);
            if directory_id(&self.root)? != id {
                return Err(invalid());
            }
            running(cancel)?;
            fs::rename(&tmp, &self.path)?;
            Ok((count, skipped + unsupported))
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    #[cfg(test)]
    fn query(
        &self,
        query: &str,
        hidden: bool,
        cancel: &AtomicBool,
    ) -> io::Result<(Vec<Entry>, usize)> {
        self.filtered(query, Filter::default(), hidden, cancel)
    }
    fn filtered(
        &self,
        query: &str,
        filter: Filter,
        hidden: bool,
        cancel: &AtomicBool,
    ) -> io::Result<(Vec<Entry>, usize)> {
        running(cancel)?;
        if filter.kind == ItemKind::Links {
            return Err(invalid_filter("Use live search for symbolic links."));
        }
        if query.is_empty() || query.len() > 4096 || query.contains('\0') {
            return Err(invalid_filter("Enter a search term of up to 4,096 bytes"));
        }
        // The index stores names only. Resolve type from live metadata for matches.
        let names = Matcher::new(
            Filter {
                kind: ItemKind::All,
                ..filter
            },
            query,
        )
        .map_err(invalid_filter)?;
        let file = File::open(&self.path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(e.kind(), "Build a search index for this folder first.")
            } else {
                e
            }
        })?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return Err(invalid());
        }
        let mut data = BufReader::new(file.take(MAX_BYTES));
        let mut header = [0u8; 25];
        data.read_exact(&mut header)?;
        if &header[..8] != MAGIC || header[8..24] != directory_id(&self.root)? || header[24] > 1 {
            return Err(invalid());
        }
        if hidden && header[24] == 0 {
            return Err(io::Error::other(
                "Rebuild with hidden items visible to include them in indexed search.",
            ));
        }
        let key = self.root.as_os_str().as_encoded_bytes();
        let mut buf = vec![0; key.len()];
        data.read_exact(&mut buf)?;
        if buf != key {
            return Err(invalid());
        }
        let mut hits = Vec::new();
        let mut bytes = 0;
        let mut skipped = 0;
        for count in 0..=MAX_NAMES {
            running(cancel)?;
            let mut len = [0; 4];
            data.read_exact(&mut len)?;
            let size = u32::from_le_bytes(len) as usize;
            if size == 0 {
                if data.read(&mut len)? != 0 || header[8..24] != directory_id(&self.root)? {
                    return Err(invalid());
                }
                return Ok((hits, skipped));
            }
            if count == MAX_NAMES || size > MAX_PATH {
                return Err(invalid());
            }
            buf.resize(size, 0);
            data.read_exact(&mut buf)?;
            let record = std::str::from_utf8(&buf).map_err(|_| invalid())?;
            let relative = Path::new(record);
            let name = relative
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?;
            if !names.accepts(name.as_ref(), false, false) {
                continue;
            }
            if hits.len() >= search::MAX_HITS
                || bytes + self.root.as_os_str().len() + size + 1 > search::MAX_PATHS
            {
                skipped += 1;
                continue;
            }
            match self.live(relative, hidden, cancel) {
                Ok(Some(entry)) => {
                    if matches!(
                        (filter.kind, entry.dir),
                        (ItemKind::Files, true) | (ItemKind::Folders, false)
                    ) {
                        continue;
                    }
                    bytes += entry.name.len();
                    hits.push(entry);
                }
                Ok(None) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                Err(_) => skipped += 1,
            }
        }
        Err(invalid())
    }

    fn live(
        &self,
        relative: &Path,
        hidden: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Entry>> {
        // A directory may have become a junction or a hidden folder since
        // indexing. Check every component before descending through it.
        let mut path = self.root.clone();
        let mut parts = relative.components().enumerate().peekable();
        while let Some((depth, part)) = parts.next() {
            running(cancel)?;
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            if depth >= search::MAX_DEPTH || name.as_encoded_bytes().contains(&b':') {
                return Err(invalid());
            }
            path.push(name);
            let meta = fs::symlink_metadata(&path)?;
            let (is_hidden, skip) = attributes(&meta);
            if skip || !(meta.is_file() || meta.is_dir()) {
                return Err(invalid());
            }
            if !hidden && (is_hidden || name.as_encoded_bytes().starts_with(b".")) {
                return Ok(None);
            }
            if parts.peek().is_none() {
                return Ok(Some(search::entry(path, &meta)));
            }
            if !meta.is_dir() {
                return Err(invalid());
            }
        }
        Err(invalid())
    }

    fn remove(&self) -> io::Result<()> {
        fs::remove_file(&self.path)
    }
}

pub(super) fn rebuild(
    root: &Path,
    exclusions: &str,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<(usize, usize)> {
    Snapshot::local(root)?.rebuild(exclusions, hidden, cancel)
}
pub(super) fn query(
    root: &Path,
    filter: Filter,
    query: &str,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<(Vec<Entry>, usize)> {
    Snapshot::local(root)?.filtered(query, filter, hidden, cancel)
}
pub(super) fn remove(root: &Path) -> io::Result<()> {
    Snapshot::local(root)?.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(test: impl FnOnce(&Snapshot, &AtomicBool)) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "Odyssey test index {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).unwrap();
        let root = base.join("Snapshot");
        fs::create_dir(&root).unwrap();
        let db = Snapshot::new(&root, &base.join("Cache")).unwrap();
        test(&db, &AtomicBool::new(false));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn opt_in_rebuild_and_remove() {
        fixture(|db, cancel| {
            assert_eq!(
                db.query("a", false, cancel).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            assert!(!db.path.parent().unwrap().exists());
            for dir in ["a", ".private", "node_modules"] {
                fs::create_dir(db.root.join(dir)).unwrap();
                fs::write(db.root.join(dir).join("Été.txt"), b"ok").unwrap();
            }
            let exclusions = "NODE_MODULES ; target";
            assert_eq!(db.rebuild(exclusions, true, cancel).unwrap(), (4, 0));
            assert_eq!(db.query("ÉTÉ", true, cancel).unwrap().0.len(), 2);
            assert_eq!(db.query("été", false, cancel).unwrap().0.len(), 1);
            assert_eq!(db.rebuild(exclusions, false, cancel).unwrap(), (2, 0));
            assert!(db.query("été", true, cancel).is_err());
            db.remove().unwrap();
            assert!(!db.path.exists());
        });
    }

    #[test]
    fn refreshes_matching_metadata_and_omits_missing_names() {
        fixture(|db, cancel| {
            let file = db.root.join("file.txt");
            fs::write(&file, "a").unwrap();
            db.rebuild("", false, cancel).unwrap();
            fs::write(&file, "updated").unwrap();
            let mut filter = Filter {
                kind: ItemKind::Files,
                mode: crate::model::NameMode::Extension,
                match_case: false,
            };
            assert_eq!(
                db.filtered("PDF,TXT", filter, false, cancel)
                    .unwrap()
                    .0
                    .len(),
                1
            );
            filter.kind = ItemKind::Folders;
            assert!(
                db.filtered("TXT", filter, false, cancel)
                    .unwrap()
                    .0
                    .is_empty()
            );
            filter.kind = ItemKind::Files;
            filter.match_case = true;
            assert!(
                db.filtered("TXT", filter, false, cancel)
                    .unwrap()
                    .0
                    .is_empty()
            );
            let (hits, skipped) = db.query("FILE", false, cancel).unwrap();
            assert_eq!((hits.len(), hits[0].size, skipped), (1, 7, 0));
            assert_eq!(Path::new(&hits[0].name), file);
            fs::rename(file, db.root.join("file_2.txt")).unwrap();
            let (hits, skipped) = db.query("file", false, cancel).unwrap();
            assert_eq!((hits.len(), skipped), (0, 1));
            db.rebuild("", false, cancel).unwrap();
            assert_eq!(db.query("file", false, cancel).unwrap().0.len(), 1);
        });
    }

    #[test]
    fn cancelled_or_invalid_requests_preserve_prior_snapshot() {
        fixture(|db, cancel| {
            fs::write(db.root.join("before"), "word").unwrap();
            db.rebuild("", false, cancel).unwrap();
            let old = fs::read(&db.path).unwrap();
            fs::write(db.root.join("after"), "word").unwrap();
            assert!(db.rebuild("../other", false, cancel).is_err());
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(
                db.rebuild("", false, cancel).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert_eq!(
                db.query("before", false, cancel).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert_eq!(fs::read(&db.path).unwrap(), old);
        });
    }

    #[test]
    fn invalid_snapshots_and_escape_paths_never_produce_hits() {
        fixture(|db, cancel| {
            db.rebuild("", false, cancel).unwrap();
            assert!(db.live(Path::new("../Cache"), false, cancel).is_err());
            let mut content = fs::read(&db.path).unwrap();
            let len = content.len();
            content[len - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
            fs::write(&db.path, content).unwrap();
            assert!(db.query("item", false, cancel).is_err());
            db.rebuild("", false, cancel).unwrap();
            assert!(db.query("item", false, cancel).unwrap().0.is_empty());
        });
    }

    #[test]
    fn replaced_root_and_oversize_cache_are_rejected() {
        fixture(|db, cancel| {
            db.rebuild("", false, cancel).unwrap();
            let prior = db.root.with_extension("prior");
            fs::rename(&db.root, &prior).unwrap();
            fs::create_dir(&db.root).unwrap();
            assert!(db.query("item", false, cancel).is_err());
            db.rebuild("", false, cancel).unwrap();
            File::options()
                .write(true)
                .open(&db.path)
                .unwrap()
                .set_len(MAX_BYTES + 1)
                .unwrap();
            assert!(db.query("item", false, cancel).is_err());
        });
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_parent_replaced_with_a_link() {
        fixture(|db, cancel| {
            let old = db.root.join("folder");
            let new = db.root.join("new");
            fs::create_dir(&old).unwrap();
            fs::write(old.join("secret"), b"data").unwrap();
            db.rebuild("", true, cancel).unwrap();
            fs::rename(&old, &new).unwrap();
            std::os::unix::fs::symlink(new, old).unwrap();
            let (hits, skipped) = db.query("secret", true, cancel).unwrap();
            assert_eq!((hits.len(), skipped), (0, 1));
        });
    }
}
