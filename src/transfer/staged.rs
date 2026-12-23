//! One short-lived, buffered log per active tree. Only the open directory
//! stack grows with depth. Wide trees spill to an unnamed temporary file.
use super::{check, directory, pinned, verify_name};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, BufRead, BufReader, BufWriter, Read, Seek, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::UNIX_EPOCH,
};

pub(crate) struct Staged {
    log: BufWriter<tempfile::SpooledTempFile>,
    // Creating another name updates ctime even for the first name, which
    // may already be on disk in the spool. Only record our own transitions.
    linked: HashMap<[u64; 4], [u64; 2]>,
}

#[derive(Clone, Copy)]
pub(crate) enum Visit<'a> {
    Validate(&'a AtomicBool),
    Download(&'a dyn Fn() -> bool),
    Published,
    Discard,
}

impl Visit<'_> {
    fn check(self) -> io::Result<()> {
        match self {
            Self::Validate(cancel) => check(cancel)?,
            Self::Download(cancelled) if cancelled() => {
                return Err(io::ErrorKind::Interrupted.into());
            }
            _ => {}
        }
        Ok(())
    }
}

fn changed() -> io::Error {
    io::Error::other("A staged item changed during transfer")
}

// A directory's timestamps and size change as we populate it. For a leaf
// keep the version too, including ctime until rename changes the root's.
#[derive(Default, PartialEq)]
pub(super) struct Stamp {
    kind: u32,
    object: [u64; 4],
    version: [u64; 3],
    change: [u64; 2],
}

impl Stamp {
    pub(super) fn from(meta: &Metadata) -> Self {
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let mut stamp = Self {
            kind: meta.mode() & libc::S_IFMT,
            object: [
                meta.dev(),
                meta.ino(),
                created.map_or(u64::MAX, |d| d.as_secs()),
                created.map_or(u64::MAX, |d| d.subsec_nanos().into()),
            ],
            ..Self::default()
        };
        if !meta.is_dir() {
            stamp.version = [meta.len(), meta.mtime() as u64, meta.mtime_nsec() as u64];
            stamp.change = [meta.ctime() as u64, meta.ctime_nsec() as u64];
        }
        stamp
    }

    // A root rename or creation of another hard link changes ctime.
    // Require every other recorded field to match before accepting it.
    pub(super) fn published(&mut self, meta: &Metadata) -> io::Result<()> {
        let named = Self::from(meta);
        self.change = named.change;
        if *self != named {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn verify(&self, path: &Path) -> io::Result<()> {
        if *self != Self::from(&fs::symlink_metadata(path)?) {
            return Err(changed());
        }
        Ok(())
    }

    fn write(self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self.kind.to_le_bytes())?;
        for word in self
            .object
            .into_iter()
            .chain(self.version)
            .chain(self.change)
        {
            out.write_all(&word.to_le_bytes())?;
        }
        Ok(())
    }

    fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut kind = [0; 4];
        input.read_exact(&mut kind)?;
        let mut stamp = Self {
            kind: u32::from_le_bytes(kind),
            ..Self::default()
        };
        for word in stamp
            .object
            .iter_mut()
            .chain(&mut stamp.version)
            .chain(&mut stamp.change)
        {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            *word = u64::from_le_bytes(bytes);
        }
        Ok(stamp)
    }
}

struct Folder {
    path: PathBuf,
    handle: File,
    base: PathBuf,
    children: usize,
}

impl Folder {
    fn finish(self, visit: Visit<'_>) -> io::Result<()> {
        if matches!(visit, Visit::Discard) {
            verify_name(&self.path, &self.handle)?;
            // An unknown entry keeps the directory alive.
            let _ = fs::remove_dir(self.path);
        } else {
            // All recorded children were checked by name. A count also
            // catches unrecorded names injected while copying the folder.
            let mut count = 0;
            for item in fs::read_dir(self.base)? {
                visit.check()?;
                item?;
                count += 1;
                if count > self.children {
                    return Err(changed());
                }
            }
            if count != self.children {
                return Err(changed());
            }
            verify_name(&self.path, &self.handle)?;
        }
        Ok(())
    }
}

fn basename(bytes: &[u8]) -> io::Result<&OsStr> {
    if bytes.is_empty()
        || bytes.len() >= libc::PATH_MAX as usize
        || bytes == b"."
        || bytes == b".."
        || bytes.contains(&b'/')
        || bytes.contains(&0)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(OsStr::from_bytes(bytes))
}

impl Staged {
    pub(crate) fn same_version(previous: &Metadata, current: &Metadata) -> bool {
        Stamp::from(previous) == Stamp::from(current)
    }

    pub(crate) fn new() -> Self {
        Self {
            log: BufWriter::new(tempfile::spooled_tempfile(256 * 1024)),
            linked: HashMap::new(),
        }
    }

    pub(super) fn link_changed(&mut self, stamp: &Stamp) {
        self.linked.insert(stamp.object, stamp.change);
    }

    pub(super) fn refresh(&self, stamp: &mut Stamp) {
        if let Some(change) = self.linked.get(&stamp.object) {
            stamp.change = *change;
        }
    }

    // Preorder: nonempty basename and stamp, then children and a zero
    // name length for directories. No native struct layout is serialized.
    pub(crate) fn record(&mut self, name: &OsStr, meta: &Metadata) -> io::Result<()> {
        let bytes = basename(name.as_bytes())?.as_bytes();
        self.log.write_all(&(bytes.len() as u16).to_le_bytes())?;
        self.log.write_all(bytes)?;
        Stamp::from(meta).write(&mut self.log)
    }

    // Descend relative to the opened folder even if its name changes.
    pub(crate) fn download_folder(&mut self, path: &Path) -> io::Result<(File, PathBuf)> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)?;
        let handle = directory(path, libc::O_NOFOLLOW)?;
        self.record(path.file_name().ok_or_else(changed)?, &handle.metadata()?)?;
        let base = pinned(&handle);
        Ok((handle, base))
    }

    pub(crate) fn leave(&mut self) -> io::Result<()> {
        self.log.write_all(&0u16.to_le_bytes())
    }

    pub(crate) fn visit(&mut self, root: &Path, visit: Visit<'_>) -> io::Result<()> {
        self.log.flush()?;
        let spool = self.log.get_mut();
        spool.rewind()?;
        let mut input = BufReader::new(spool);
        let mut names = [0; libc::PATH_MAX as usize];
        // None consumes an entire substituted subtree during rollback
        // without ever opening or removing anything inside it.
        let mut stack: Vec<Option<Folder>> = Vec::new();
        loop {
            visit.check()?;
            let mut len = [0; 2];
            input.read_exact(&mut len)?;
            let len = u16::from_le_bytes(len) as usize;
            if len == 0 {
                if let Some(dir) = stack.pop().ok_or_else(changed)? {
                    dir.finish(visit)?;
                }
            } else {
                let bytes = names.get_mut(..len).ok_or_else(changed)?;
                input.read_exact(bytes)?;
                let name = basename(bytes)?;
                let mut stamp = Stamp::read(&mut input)?;
                if let Some(change) = self.linked.get(&stamp.object) {
                    stamp.change = *change;
                }
                let path = match stack.last_mut() {
                    None => Some(root.to_owned()),
                    Some(None) => None,
                    Some(Some(dir)) => {
                        dir.children += 1;
                        Some(dir.base.join(name))
                    }
                };
                let published = stack.is_empty() && matches!(visit, Visit::Published);
                let opened = match path {
                    Some(path) => match stamp.apply(path, visit, published, &mut self.linked) {
                        Err(_) if matches!(visit, Visit::Discard) => None,
                        result => result?,
                    },
                    None => None,
                };
                if stamp.kind == libc::S_IFDIR {
                    stack.push(opened);
                }
                if stack.len() > 256 {
                    return Err(changed());
                }
            }
            if stack.is_empty() {
                return if input.fill_buf()?.is_empty() {
                    Ok(())
                } else {
                    Err(changed())
                };
            }
        }
    }
}

impl Stamp {
    fn apply(
        &self,
        path: PathBuf,
        visit: Visit<'_>,
        published: bool,
        linked: &mut HashMap<[u64; 4], [u64; 2]>,
    ) -> io::Result<Option<Folder>> {
        if self.kind == libc::S_IFDIR {
            let handle = directory(&path, libc::O_NOFOLLOW)?;
            if Self::from(&handle.metadata()?) != *self {
                return Err(changed());
            }
            Ok(Some(Folder {
                path,
                base: pinned(&handle),
                handle,
                children: 0,
            }))
        } else {
            let mut current = Self::from(&fs::symlink_metadata(&path)?);
            if published {
                current.change = self.change;
            }
            if current != *self {
                return Err(changed());
            }
            if matches!(visit, Visit::Discard) {
                if let Some(change) = linked.get_mut(&self.object) {
                    use std::os::unix::fs::OpenOptionsExt;
                    let file = File::options()
                        .read(true)
                        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                        .open(&path)?;
                    let before = file.metadata()?;
                    if Self::from(&before) != *self {
                        return Err(changed());
                    }
                    fs::remove_file(path)?;
                    let after = file.metadata()?;
                    if after.nlink().checked_add(1) == Some(before.nlink()) {
                        *change = Self::from(&after).change;
                    }
                } else {
                    fs::remove_file(path)?;
                }
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spilled_log_replays_validation_publication_and_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        fs::create_dir(&root).unwrap();
        let name = OsStr::from_bytes(b"raw-\xff");
        fs::write(root.join(name), b"data").unwrap();
        let mut log = Staged {
            log: BufWriter::new(tempfile::spooled_tempfile(1)),
            ..Staged::new()
        };
        log.record(OsStr::new("folder"), &fs::metadata(&root).unwrap())
            .unwrap();
        log.record(name, &fs::metadata(root.join(name)).unwrap())
            .unwrap();
        log.leave().unwrap();
        log.visit(&root, Visit::Validate(&AtomicBool::new(false)))
            .unwrap();
        assert!(log.log.get_ref().is_rolled());
        let renamed = tmp.path().join("renamed");
        fs::rename(&root, &renamed).unwrap();
        log.visit(&renamed, Visit::Published).unwrap();
        fs::rename(&renamed, &root).unwrap();
        log.visit(&root, Visit::Discard).unwrap();
        assert!(!root.exists());
    }

    #[test]
    fn discarding_a_staged_link_group_updates_only_its_own_ctime() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        fs::create_dir(&root).unwrap();
        let mut log = Staged::new();
        log.record(OsStr::new("folder"), &root.metadata().unwrap())
            .unwrap();
        let original = root.join("file");
        fs::write(&original, b"original").unwrap();
        log.record(OsStr::new("file"), &original.metadata().unwrap())
            .unwrap();
        for alias in ["alias1", "alias2"] {
            fs::hard_link(&original, root.join(alias)).unwrap();
            let meta = original.metadata().unwrap();
            log.link_changed(&Stamp::from(&meta));
            log.record(OsStr::new(alias), &meta).unwrap();
        }
        log.leave().unwrap();
        log.visit(&root, Visit::Validate(&AtomicBool::new(false)))
            .unwrap();
        log.visit(&root, Visit::Discard).unwrap();
        assert!(!root.exists());
    }

    #[test]
    fn published_root_checks_size_and_mtime_despite_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let file = File::create(&path).unwrap();
        file.set_len(5).unwrap();
        let meta = file.metadata().unwrap();
        let mut log = Staged::new();
        log.record(OsStr::new("file"), &meta).unwrap();
        let target = tmp.path().join("published");
        fs::rename(path, &target).unwrap();
        log.visit(&target, Visit::Published).unwrap();
        file.set_modified(UNIX_EPOCH).unwrap();
        assert!(log.visit(&target, Visit::Published).is_err());
        file.set_len(1).unwrap();
        file.set_modified(meta.modified().unwrap()).unwrap();
        assert!(log.visit(&target, Visit::Published).is_err());
    }

    #[test]
    fn log_accepts_only_direct_basenames() {
        for name in ["", ".", "..", "a/b", "/root", "../outside", "nul\0"] {
            assert!(basename(name.as_bytes()).is_err());
        }
        assert!(basename(&[b'a'; libc::PATH_MAX as usize]).is_err());
    }
}
