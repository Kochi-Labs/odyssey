//! Ordinary review hints cover process exit. Cross-drive moves additionally
//! sync the inactive slot before switching selectors, then sync the directory.
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs::{self, File, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};

const PREFIX: &str = "record-";
const RANDOM: usize = 16;
pub(super) const MAX_BYTES: usize = 16_384;
pub(super) const MAX_RECORDS: usize = 32;

// One selector byte followed by two slots, each a u16 length and the bytes.
// Zero (including a sparse hole in an unfinished new file) is never committed.
const SLOT: u64 = 2 + MAX_BYTES as u64;

// Bit zero selects the slot. Older writers used 0xa0/0xa1 without
// recording the worker's result, so both still mean unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Outcome {
    Unknown = 0xa0,
    Completed = 0xb0,
    FailedOrInterrupted = 0xc0,
}

fn offset(slot: u8) -> u64 {
    1 + u64::from(slot) * SLOT
}

fn private(meta: &Metadata) -> bool {
    // SAFETY: geteuid takes no arguments.
    meta.mode() & 0o077 == 0 && meta.uid() == unsafe { libc::geteuid() }
}

fn directory(root: &Path) -> io::Result<Arc<File>> {
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    if !private(&dir.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Arc::new(dir))
}

fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

pub(super) struct Record {
    // Keep the parent fd in path alive even if the state directory moves.
    dir: Arc<File>,
    path: PathBuf,
    file: File,
    active: u8,
    pub(super) outcome: Outcome,
}

impl Record {
    pub(super) fn create(root: &Path, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)?;
        let dir = directory(root)?;
        let (file, path) = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(RANDOM)
            .tempfile_in(pinned(&dir))?
            .keep()?;
        file.try_lock().map_err(io::Error::other)?;
        let mut record = Self {
            dir,
            path,
            file,
            active: 1,
            outcome: Outcome::Unknown,
        };
        if let Err(error) = record.replace(bytes) {
            let _ = record.discard();
            return Err(error);
        }
        Ok(record)
    }

    fn verify(&self, path: &Path) -> io::Result<()> {
        let open = self.file.metadata()?;
        let link = fs::symlink_metadata(path)?;
        if !open.is_file()
            || !private(&open)
            || !private(&self.dir.metadata()?)
            || open.nlink() != 1
            || open.len() > 1 + 2 * SLOT
            || (open.dev(), open.ino()) != (link.dev(), link.ino())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub(super) fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_slot(bytes, false)
    }

    pub(super) fn checkpoint(&mut self, root: &Path, bytes: &[u8]) -> io::Result<()> {
        self.write_slot(bytes, true)?;
        let named = fs::symlink_metadata(root)?;
        let held = self.dir.metadata()?;
        if (named.dev(), named.ino()) != (held.dev(), held.ino()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn write_slot(&mut self, bytes: &[u8], durable: bool) -> io::Result<()> {
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.verify(&self.path)?;
        let next = self.active ^ 1;
        let start = offset(next);
        let size = (bytes.len() as u16).to_le_bytes();
        let parts = [io::IoSlice::new(&size), io::IoSlice::new(bytes)];
        if rustix::io::pwritev(&self.file, &parts, start)? != size.len() + bytes.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        if durable {
            self.file.sync_all()?;
        }
        // A partial write above can only affect the inactive slot. Commit last.
        self.select(next, Outcome::Unknown)?;
        if durable {
            self.file.sync_all()?;
            self.dir.sync_all()?;
            self.verify(&self.path)?;
        }
        Ok(())
    }

    pub(super) fn release(&self) -> io::Result<()> {
        self.file.unlock()
    }

    pub(super) fn retire(&self) -> io::Result<()> {
        self.discard()?;
        self.dir.sync_all()
    }

    // A review can be displayed in another Odyssey process. Hold a fresh
    // lock for the check or decision, never while waiting for the user.
    pub(super) fn claim_revision(&self, expected: &[u8]) -> io::Result<Self> {
        let (claimed, data) = Self::open(self.dir.clone(), self.path.clone())?;
        self.verify(&self.path)?;
        if data != expected || claimed.outcome != self.outcome {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(claimed)
    }

    pub(super) fn resolve(
        &self,
        expected: &[u8],
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let claimed = self.claim_revision(expected)?;
        check()?;
        claimed.retire()
    }

    fn select(&mut self, slot: u8, outcome: Outcome) -> io::Result<()> {
        self.file.write_all_at(&[outcome as u8 | slot], 0)?;
        self.active = slot;
        self.outcome = outcome;
        Ok(())
    }

    pub(super) fn settle(&mut self, success: bool) -> io::Result<()> {
        // A subsequent item can fail validation before begin(). Only a
        // freshly selected payload is eligible for an outcome.
        if self.outcome != Outcome::Unknown {
            return Ok(());
        }
        self.verify(&self.path)?;
        let outcome = if success {
            Outcome::Completed
        } else {
            Outcome::FailedOrInterrupted
        };
        self.select(self.active, outcome)
    }

    pub(super) fn discard(&self) -> io::Result<()> {
        self.verify(&self.path)?;
        // Claim under a fresh name and check again in case a replacement
        // raced the rename. Never auto-delete an unverified entry on error.
        let move_new = |from: &Path, to: &Path| -> io::Result<()> {
            renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
            Ok(())
        };
        let claimed = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(RANDOM)
            .disable_cleanup(true)
            .make_in(pinned(&self.dir), |to| move_new(&self.path, to))?;
        if let Err(error) = self.verify(claimed.path()) {
            move_new(claimed.path(), &self.path)?;
            return Err(error);
        }
        claimed.close()
    }

    fn open(dir: Arc<File>, path: PathBuf) -> io::Result<(Self, Vec<u8>)> {
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(&path)?;
        file.try_lock().map_err(io::Error::other)?;
        let mut record = Self {
            dir,
            path,
            file,
            active: 0,
            outcome: Outcome::Unknown,
        };
        record.verify(&record.path)?;
        let mut selector = [0];
        record.file.read_exact_at(&mut selector, 0)?;
        record.active = selector[0] & 1;
        record.outcome = match selector[0] & !1 {
            0xa0 => Outcome::Unknown,
            0xb0 => Outcome::Completed,
            0xc0 => Outcome::FailedOrInterrupted,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let start = offset(record.active);
        let mut length = [0; 2];
        record.file.read_exact_at(&mut length, start)?;
        let length = usize::from(u16::from_le_bytes(length));
        if length > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; length];
        record.file.read_exact_at(&mut bytes, start + 2)?;
        Ok((record, bytes))
    }
}

#[cfg(test)]
pub(super) fn load(root: &Path) -> io::Result<Vec<(Record, Vec<u8>)>> {
    load_valid(root, MAX_RECORDS, Some)
}

pub(super) fn load_valid<T>(
    root: &Path,
    limit: usize,
    decode: impl FnMut((Record, Vec<u8>)) -> Option<T>,
) -> io::Result<Vec<T>> {
    let dir = match directory(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    Ok(fs::read_dir(pinned(&dir))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str()?.strip_prefix(PREFIX)?;
            if id.len() != RANDOM || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            // Don't race a creator for the lock on a newly named empty file.
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || meta.len() < 3 {
                return None;
            }
            Record::open(dir.clone(), entry.path()).ok()
        })
        .filter_map(decode)
        .take(limit.min(MAX_RECORDS))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn legacy_slots_are_unknown_and_invalid_selectors_are_ignored() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        for selector in [0xa0, 0xa1, 0xa2, 0xb2, 0xc2, 0xff] {
            let record = Record::create(&root, b"")?;
            // Use the original wire layout independently of the current writer.
            record.file.write_all_at(b"\x03\x00one", 1)?;
            record
                .file
                .write_all_at(b"\x03\x00two", 1 + 2 + 16 * 1024)?;
            record.file.write_all_at(&[selector], 0)?;
            drop(record);
            let mut records = load(&root)?;
            if selector <= 0xa1 {
                let (handle, payload) = records.pop().unwrap();
                assert_eq!(handle.outcome, Outcome::Unknown);
                assert_eq!(payload, if selector == 0xa0 { b"one" } else { b"two" });
                handle.discard()?;
            }
            assert!(records.is_empty());
        }
        Ok(())
    }

    #[test]
    fn interrupted_replace_preserves_last_commit_and_lock() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        assert!(load(&root)?.is_empty());
        let mut record = Record::create(&root, b"first")?;
        record.replace(b"\xff\0")?;
        record.settle(true)?;
        // Simulate process exit during the next, incomplete payload write.
        record.file.write_all_at(b"\x0a\0torn", offset(0))?;
        assert!(load(&root)?.is_empty());
        drop(record);
        let (mut recovered, bytes) = load(&root)?.pop().unwrap();
        assert_eq!(bytes, b"\xff\0");
        assert_eq!(recovered.outcome, Outcome::Completed);
        assert!(load(&root)?.is_empty());
        recovered.replace(b"")?;
        drop(recovered);
        let (record, bytes) = load(&root)?.pop().unwrap();
        assert!(bytes.is_empty());
        assert_eq!(record.outcome, Outcome::Unknown);
        record.discard()?;
        drop(record);
        assert_eq!(fs::read_dir(root)?.count(), 0);
        Ok(())
    }

    #[test]
    fn availability_stops_after_the_first_decodable_record() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        let locked = Record::create(&root, b"active")?;
        for _ in 0..5 {
            drop(Record::create(&root, b"review")?);
        }
        let mut attempts = 0;
        let found = load_valid(&root, 1, |(_, data)| {
            assert_eq!(data, b"review");
            attempts += 1;
            // Reject the first candidate regardless of read_dir order.
            (attempts > 1).then_some(())
        })?;
        assert_eq!(attempts, 2);
        assert_eq!(found, [()]);
        // A probe must release its locks even while a worker is active.
        assert_eq!(load(&root)?.len(), 5);
        drop(locked);
        assert_eq!(load(&root)?.len(), 6);
        Ok(())
    }

    #[test]
    fn payload_and_recovery_limits() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        let large = [1; MAX_BYTES + 1];
        assert!(Record::create(&root, &large).is_err());
        let mut record = Record::create(&root, &large[1..])?;
        assert!(record.replace(&large).is_err());
        drop(record);
        assert_eq!(load(&root)?[0].1, large[1..]);
        for _ in 0..MAX_RECORDS {
            Record::create(&root, b"next")?;
        }
        let records = load(&root)?;
        assert_eq!(records.len(), MAX_RECORDS);
        assert_eq!(load(&root)?.len(), 1);
        Ok(())
    }

    #[test]
    fn private_directory_and_replacement_checks() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        let moved = temp.path().join("moved");
        let mut record = Record::create(&root, b"first")?;
        fs::rename(&root, &moved)?;
        symlink(&moved, &root)?;
        assert!(Record::create(&root, b"other").is_err());
        assert!(load(&root).is_err());
        record.replace(b"second")?;
        fs::rename(&record.path, moved.join("old"))?;
        fs::write(&record.path, b"swapped")?;
        assert!(record.replace(b"third").is_err());
        assert!(record.settle(true).is_err());
        assert!(record.discard().is_err());
        assert_eq!(fs::read(&record.path)?, b"swapped");
        fs::set_permissions(&moved, fs::Permissions::from_mode(0o755))?;
        assert!(Record::create(&moved, b"other").is_err());
        assert!(load(&moved).is_err());
        Ok(())
    }

    #[test]
    fn skip_unsafe_and_malformed_entries_without_removing_them() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        let create = || -> io::Result<PathBuf> {
            let record = Record::create(&root, b"valid")?;
            Ok(root.join(record.path.file_name().unwrap()))
        };
        fs::set_permissions(create()?, fs::Permissions::from_mode(0o644))?;
        fs::hard_link(create()?, temp.path().join("link"))?;
        let path = create()?;
        let target = temp.path().join("target");
        fs::rename(&path, &target)?;
        symlink(&target, path)?;
        fs::write(create()?, [0xa0, 2, 0, 1])?;
        fs::write(create()?, [0xa1, 0, 0])?;
        fs::write(create()?, [0xa0, 255, 255])?;
        fs::write(create()?, [0xb2, 1, 0, 1])?;
        fs::write(create()?, [0, 0, 0])?;
        File::options()
            .write(true)
            .open(create()?)?
            .set_len(2 + 2 * SLOT)?;
        assert!(load(&root)?.is_empty());
        assert_eq!(fs::read_dir(root)?.count(), 9);
        Ok(())
    }
}
