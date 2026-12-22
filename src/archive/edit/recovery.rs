//! Replacement uses a private sibling, never a stage whose destructor could
//! unlink the displaced original. Only a transaction for this name is probed.
use super::{
    Crc, File, Metadata, MetadataExt, OpenOptionsExt, Path, PathBuf, Read, Transfer, Write,
    fd_path, fs, io, regular, unchanged,
};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

const RECORD: &str = "transaction";
const STAMP: usize = 5 * 8;

// Never recursively clean a pathname in a user-controlled parent. Cleanup
// addresses the files we created through the held directory descriptor.
pub(super) struct Workspace {
    path: PathBuf,
    dir: File,
    pub(super) staged: PathBuf,
    handed_off: bool,
}

impl Workspace {
    pub(super) fn new(parent: &File, name: &std::ffi::OsStr) -> io::Result<Self> {
        let path = tempfile::Builder::new()
            .prefix(".odyssey-build-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let dir = match private(&path) {
            Ok(dir) => dir,
            Err(error) => {
                let _ = fs::remove_dir(path);
                return Err(error);
            }
        };
        let staged = fd_path(&dir).join(name);
        Ok(Self {
            path,
            dir,
            staged,
            handed_off: false,
        })
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if self.handed_off {
            return;
        }
        let _ = fs::remove_file(&self.staged);
        let _ = fs::remove_file(fd_path(&self.dir).join(RECORD));
        if check_dir(&self.path, &self.dir).is_ok() {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

fn private(path: &Path) -> io::Result<File> {
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let meta = dir.metadata()?;
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("A private staging directory is required."));
    }
    dir.try_lock().map_err(io::Error::other)?;
    Ok(dir)
}

fn slot(target: &Path) -> PathBuf {
    // The full filename is checked inside the record, including non-UTF8 bytes.
    let mut crc = Crc::new();
    crc.update(target.file_name().unwrap().as_bytes());
    target.with_file_name(format!(".odyssey-save-{:08x}", crc.sum()))
}

fn version(meta: &Metadata) -> [u8; STAMP] {
    // An exchange changes ctime on Linux for both inodes.
    let mut bytes = [0; STAMP];
    for (out, value) in bytes.chunks_exact_mut(8).zip([
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
    ]) {
        out.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn conflict(path: &Path) -> io::Error {
    io::Error::other(format!(
        "Archive recovery entries changed. Keep both versions and review {}.",
        path.file_name().unwrap().to_string_lossy()
    ))
}

fn check_dir(path: &Path, dir: &File) -> io::Result<()> {
    let actual = fs::symlink_metadata(path)?;
    let held = dir.metadata()?;
    if (actual.dev(), actual.ino()) != (held.dev(), held.ino()) {
        return Err(conflict(path));
    }
    Ok(())
}

pub(super) fn replace(
    target: &Path,
    before: &Metadata,
    after: &Metadata,
    mut workspace: Workspace,
    transfer: &Transfer<'_>,
) -> io::Result<()> {
    let parent = File::open(target.parent().unwrap())?;
    let name = target.file_name().unwrap();
    let dir = &workspace.dir;
    let staged = &workspace.staged;
    let path = slot(target);
    let mut record = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(fd_path(dir).join(RECORD))?;
    record.write_all(&version(before))?;
    record.write_all(&version(after))?;
    record.write_all(name.as_bytes())?;
    record.sync_all()?;
    dir.sync_all()?;
    check_dir(&workspace.path, dir)?;
    transfer.checkpoint()?;
    // Once this rename succeeds a restart can locate the fully verified file.
    renameat_with(CWD, &workspace.path, CWD, &path, RenameFlags::NOREPLACE)?;
    workspace.handed_off = true;
    parent.sync_all()?;
    let exchange = || -> io::Result<()> {
        check_dir(&path, dir)?;
        unchanged(before, target)?;
        unchanged(after, staged)?;
        transfer.checkpoint()?;
        renameat_with(CWD, staged, CWD, target, RenameFlags::EXCHANGE)?;
        Ok(())
    };
    let result = exchange();
    // If exchange fails, only discard a known, uncommitted candidate. Never
    // delete an unexpected file swapped into our staging slot by another app.
    finish(target, &parent, dir)?;
    result
}

pub(super) fn recover(source: &Path) -> io::Result<()> {
    if source.file_name().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (pinned, name) = super::super::destination(source)?;
    let target = fd_path(&pinned).join(name);
    let dir = match private(&slot(&target)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    let parent = File::open(fd_path(&pinned))?;
    finish(&target, &parent, &dir)
}

fn finish(target: &Path, parent: &File, dir: &File) -> io::Result<()> {
    let path = slot(target);
    check_dir(&path, dir)?;
    let name = target.file_name().unwrap();
    let staged = fd_path(dir).join(name);
    let record_path = fd_path(dir).join(RECORD);
    let record = match regular(&record_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // An empty directory without our record is not proof of ownership.
            // Leave it alone even if its name looks like ours.
            return Err(conflict(&path));
        }
        result => result?,
    };
    let meta = record.metadata()?;
    let mut receipt = Vec::new();
    (&record).take(512).read_to_end(&mut receipt)?;
    if receipt.get(2 * STAMP..) != Some(name.as_bytes()) {
        return Err(conflict(&path));
    }
    let old = &receipt[..STAMP];
    let new = &receipt[STAMP..2 * STAMP];
    // Sync both sides of the exchange before removing either version. The
    // checked inode pair records which side committed even after a crash.
    dir.sync_all()?;
    parent.sync_all()?;
    let live = fs::symlink_metadata(target)?;
    let expected = if live.is_file() && version(&live) == new {
        old
    } else if live.is_file() && version(&live) == old {
        new
    } else {
        return Err(conflict(&path));
    };
    match fs::symlink_metadata(&staged) {
        Ok(m) if m.is_file() && version(&m) == expected => {
            unchanged(&live, target)?;
            unchanged(&m, &staged)?;
            fs::remove_file(&staged)?;
            dir.sync_all()?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(conflict(&path)),
    }
    unchanged(&meta, &record_path)?;
    fs::remove_file(record_path)?;
    check_dir(&path, dir)?;
    fs::remove_dir(path)?;
    parent.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn cleanup_never_recurses_into_a_substituted_directory() {
        let temp = tempfile::tempdir().unwrap();
        let parent = File::open(temp.path()).unwrap();
        let workspace = Workspace::new(&parent, std::ffi::OsStr::new("a.zip")).unwrap();
        let name = workspace.path.clone();
        fs::write(&workspace.staged, "ours").unwrap();
        fs::rename(&name, temp.path().join("moved")).unwrap();
        fs::create_dir(&name).unwrap();
        fs::write(name.join("a.zip"), "other").unwrap();
        drop(workspace);
        assert_eq!(fs::read(name.join("a.zip")).unwrap(), b"other");
    }

    #[test]
    fn malformed_record_does_not_authorize_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("original.zip");
        let path = slot(&target);
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        fs::write(&target, "original").unwrap();
        fs::write(path.join("original.zip"), "unknown").unwrap();
        fs::write(path.join(RECORD), "incomplete").unwrap();
        assert!(recover(&target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(path.join("original.zip")).unwrap(), b"unknown");
    }

    #[test]
    fn recovery_handles_both_sides_of_exchange_and_preserves_conflicts() {
        for exchanged in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join("original.zip");
            let path = slot(&target);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            let staged = path.join("original.zip");
            fs::write(&target, "original").unwrap();
            fs::write(&staged, "verified").unwrap();
            let mut data = version(&target.metadata().unwrap()).to_vec();
            data.extend(version(&staged.metadata().unwrap()));
            data.extend(b"original.zip");
            fs::write(path.join(RECORD), data).unwrap();
            if exchanged {
                renameat_with(CWD, &target, CWD, &staged, RenameFlags::EXCHANGE).unwrap();
            }
            let lock = private(&path).unwrap();
            assert!(recover(&target).is_err());
            drop(lock);
            let held = path.join("held");
            fs::rename(&staged, &held).unwrap();
            fs::write(&staged, "other version").unwrap();
            assert!(recover(&target).is_err());
            assert_eq!(fs::read(&staged).unwrap(), b"other version");
            fs::rename(&held, &staged).unwrap();
            recover(&target).unwrap();
            recover(&target).unwrap();
            assert!(!path.exists());
            assert_eq!(
                fs::read_to_string(&target).unwrap(),
                if exchanged { "verified" } else { "original" }
            );
        }
    }
}
