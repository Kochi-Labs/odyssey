//! A trash:/// key can refer to a new generation immediately after resolution.
//! Claim both desktop Trash entries before deleting anything.
use super::{RecordIdentity, TrashItem};
use rustix::fs::{
    AtFlags, CWD, Mode, OFlags, RenameFlags, ResolveFlags, openat2, renameat_with, unlinkat,
};
use std::{
    fs::{self, File, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

fn changed() -> io::Error {
    io::Error::other("The Trash record changed. Select it again.")
}

fn pin(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn move_new(source: &Path, target: &Path) -> io::Result<()> {
    renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE)?;
    Ok(())
}

// An entry may contain symlinks or mount points. Work relative to open
// directory handles and refuse to descend across a mount (even a bind mount
// of the same filesystem). A failed removal returns the remainder to Trash.
fn remove_tree(parent: &File, name: &std::ffi::OsStr, depth: usize) -> io::Result<()> {
    if depth > 256 {
        return Err(io::Error::other(
            "The directory tree is too deep to remove safely.",
        ));
    }
    let dir = File::from(openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
    )?);
    for entry in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_tree(&dir, &entry.file_name(), depth + 1)?;
        } else {
            unlinkat(&dir, entry.file_name(), AtFlags::empty())?;
        }
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

pub(super) struct Confirmed {
    item: TrashItem,
    payload: File,
    record: File,
}

impl Confirmed {
    pub(super) fn pin(item: TrashItem) -> io::Result<Self> {
        let payload = pin(&item.payload)?;
        let meta = payload.metadata()?;
        let record = pin(&item.record)?;
        let info = record.metadata()?;
        if (meta.dev(), meta.ino()) != (item.identity.device, item.identity.inode)
            || !info.is_file()
            || RecordIdentity::from(&info) != item.identity.record
        {
            return Err(changed());
        }
        Ok(Self {
            item,
            payload,
            record,
        })
    }

    pub(super) fn discard(self) -> io::Result<()> {
        self.discard_with_checkpoint(|| {})
    }

    fn discard_with_checkpoint(self, before_claiming_record: impl FnOnce()) -> io::Result<()> {
        let root = self
            .item
            .record
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io::Error::other("Unrecognized desktop Trash storage"))?;
        let stage = Holding::create(root)?;
        // Keep the original Trash location with any interrupted transaction,
        // including a process exit between the two native rename operations.
        let mut source = File::open(format!("/proc/self/fd/{}", self.record.as_raw_fd()))?;
        let mut backup = File::create_new(stage.entry("confirmed.trashinfo"))?;
        io::copy(&mut source, &mut backup)?;
        drop(backup);
        let data = stage.entry("payload");
        let info = stage.entry("record.trashinfo");
        // Leave the sidecar reserving its desktop name while claiming the payload.
        move_new(&self.item.payload, &data)?;
        let claim = (|| {
            let before = self.record.metadata()?;
            if !same_inode(&fs::symlink_metadata(&data)?, &self.payload.metadata()?)
                || RecordIdentity::from(&before) != self.item.identity.record
            {
                return Err(changed());
            }
            before_claiming_record();
            move_new(&self.item.record, &info)?;
            // rename changes ctime. An open descriptor pins the previously
            // checked inode, including on filesystems that quickly recycle IDs.
            let captured = fs::symlink_metadata(&info)?;
            if !same_inode(&captured, &before)
                || (captured.len(), captured.mtime(), captured.mtime_nsec())
                    != (before.len(), before.mtime(), before.mtime_nsec())
            {
                return Err(changed());
            }
            if self.payload.metadata()?.is_dir() {
                remove_tree(&stage.directory, std::ffi::OsStr::new("payload"), 0)
            } else {
                fs::remove_file(&data)
            }
        })();
        if let Err(error) = claim {
            return Err(stage.recover(&self, error));
        }
        fs::remove_file(&info).map_err(|error| {
            io::Error::other(format!(
                "Removed the confirmed item, but its Trash metadata remains in {}: {error}",
                stage.path.display()
            ))
        })
    }
}

// A failing operation must never recursively clean up private storage: a
// concurrent writer may have occupied one of the public names during rollback.
struct Holding {
    path: PathBuf,
    directory: File,
}

impl Holding {
    fn create(root: &Path) -> io::Result<Self> {
        // The system temporary directory may be on a different filesystem.
        let dir = tempfile::Builder::new()
            .prefix(".odyssey-discard-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root)?;
        let directory = pin(dir.path())?;
        let meta = directory.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::other(
                "This Trash volume cannot provide private staging.",
            ));
        }
        Ok(Self {
            path: dir.keep(),
            directory,
        })
    }

    fn entry(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd())).join(name)
    }

    fn recover(&self, confirmed: &Confirmed, error: io::Error) -> io::Error {
        let mut failures = Vec::new();
        // Return metadata first so another ordinary Trash operation cannot
        // reserve the basename in between the two moves.
        for (held, target) in [
            ("record.trashinfo", &confirmed.item.record),
            ("payload", &confirmed.item.payload),
        ] {
            let held_path = self.entry(held);
            if fs::symlink_metadata(&held_path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }
            if let Err(e) = move_new(&held_path, target) {
                failures.push(format!("{held}: {e}"));
                // If the public record name is taken, keep its associated data
                // private as well; never attach data to an unrelated sidecar.
                break;
            }
        }
        if failures.is_empty() {
            return error;
        }
        io::Error::other(format!(
            "{error}. Could not return all entries to Trash ({}). Recover retained files from {}.",
            failures.join(", "),
            self.path.display()
        ))
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        let empty = ["payload", "record.trashinfo"].iter().all(|name| {
            fs::symlink_metadata(self.entry(name))
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        });
        if empty {
            let _ = fs::remove_file(self.entry("confirmed.trashinfo"));
        }
        if let (Ok(named), Ok(opened)) =
            (fs::symlink_metadata(&self.path), self.directory.metadata())
            && same_inode(&named, &opened)
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(root: &Path) -> TrashItem {
        let files = root.join("files");
        let info = root.join("info");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        let payload = files.join("foo");
        fs::write(&payload, b"first").unwrap();
        fs::write(info.join("foo.trashinfo"), b"old location").unwrap();
        TrashItem::from_payload(root.join("original"), payload).unwrap()
    }

    #[test]
    fn directory_disposal_only_removes_symlinks_inside_the_confirmed_tree() {
        let dir = tempfile::tempdir().unwrap();
        let item = item(dir.path());
        fs::remove_file(&item.payload).unwrap();
        fs::create_dir(&item.payload).unwrap();
        let outside = dir.path().join("keep");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("data"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, item.payload.join("link")).unwrap();
        let item = TrashItem::from_payload(item.original, item.payload).unwrap();
        Confirmed::pin(item).unwrap().discard().unwrap();
        assert_eq!(fs::read(outside.join("data")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(dir.path().join("files")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(dir.path().join("info")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn changed_record_between_payload_and_record_claims_keeps_both_entries() {
        let dir = tempfile::tempdir().unwrap();
        let item = item(dir.path());
        let record = item.record.clone();
        let payload = item.payload.clone();
        let confirmed = Confirmed::pin(item).unwrap();
        let result = confirmed.discard_with_checkpoint(|| {
            fs::rename(&record, dir.path().join("old-info")).unwrap();
            fs::write(&record, b"replacement location").unwrap();
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&record).unwrap(), b"replacement location");
        assert_eq!(fs::read(&payload).unwrap(), b"first");
        assert_eq!(
            fs::read(dir.path().join("old-info")).unwrap(),
            b"old location"
        );
    }

    #[test]
    fn edited_sidecar_is_returned_even_when_its_inode_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let item = item(dir.path());
        let record = item.record.clone();
        let payload = item.payload.clone();
        let confirmed = Confirmed::pin(item).unwrap();
        assert!(
            confirmed
                .discard_with_checkpoint(|| fs::write(&record, b"edited").unwrap())
                .is_err()
        );
        assert_eq!(fs::read(&record).unwrap(), b"edited");
        assert_eq!(fs::read(&payload).unwrap(), b"first");
    }

    #[test]
    fn rollback_collision_preserves_public_files_and_reports_private_recovery_location() {
        let dir = tempfile::tempdir().unwrap();
        let item = item(dir.path());
        let record = item.record.clone();
        let payload = item.payload.clone();
        let confirmed = Confirmed::pin(item).unwrap();
        let result = confirmed.discard_with_checkpoint(|| {
            fs::remove_file(&record).unwrap();
            fs::write(&record, b"replacement location").unwrap();
            fs::write(&payload, b"new arrival").unwrap();
        });
        let error = result.unwrap_err().to_string();
        assert_eq!(fs::read(&record).unwrap(), b"replacement location");
        assert_eq!(fs::read(&payload).unwrap(), b"new arrival");
        let held = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".odyssey-discard-")
            })
            .unwrap()
            .path();
        assert!(error.contains(held.to_str().unwrap()));
        assert_eq!(fs::read(held.join("payload")).unwrap(), b"first");
        assert_eq!(
            fs::read(held.join("confirmed.trashinfo")).unwrap(),
            b"old location"
        );
    }
}
