use rustix::fs::{AtFlags, CWD, Mode, OFlags, RenameFlags, openat, renameat_with, statat};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::{
    cell::OnceCell,
    ffi::{CStr, CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const COPY_CHUNK: u64 = 1024 * 1024;

// Creation time helps detect inode reuse but survives edits in place.
// Queue retries also need the version originally selected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CopyIdentity {
    device: u64,
    inode: u64,
    created: Option<std::time::SystemTime>,
    changed: (i64, i64),
    modified: (i64, i64),
    size: u64,
}

impl CopyIdentity {
    pub(crate) fn from_checkpoint(
        device: u64,
        inode: u64,
        created: impl Into<Option<std::time::SystemTime>>,
        changed: (i64, i64),
        modified: (i64, i64),
        size: u64,
    ) -> Self {
        Self {
            device,
            inode,
            created: created.into(),
            changed,
            modified,
            size,
        }
    }

    pub(crate) fn from_meta(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            created: meta.created().ok(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            modified: (meta.mtime(), meta.mtime_nsec()),
            size: meta.len(),
        }
    }
}

#[derive(Default)]
pub(crate) struct CopyBatch {
    // Open from the worker only once. A failed open stays failed; retargeting
    // a symlink during the job must never redirect later items.
    destination: OnceCell<io::Result<File>>,
}

impl CopyBatch {
    #[cfg(test)]
    pub fn copy_file(
        &self,
        source: &Path,
        destination: &Path,
        cancelled: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> io::Result<()> {
        self.copy_with_checkpoint(source, destination, progress, || {
            if cancelled.load(Ordering::Relaxed) {
                Err(io::Error::new(io::ErrorKind::Interrupted, "Copy cancelled"))
            } else {
                Ok(())
            }
        })
    }

    #[cfg(test)]
    fn copy_with_checkpoint(
        &self,
        source: &Path,
        destination: &Path,
        progress: &mut dyn FnMut(u64, u64),
        checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let basename = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        self.copy_named(source, destination, basename, progress, checkpoint)
    }

    pub(crate) fn copy_as(source: &Path, target: &Path) -> io::Result<()> {
        let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let basename = target.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        Self::default().copy_named(source, parent, basename, &mut |_, _| {}, || Ok(()))
    }

    fn copy_named(
        &self,
        source: &Path,
        destination: &Path,
        basename: &OsStr,
        progress: &mut dyn FnMut(u64, u64),
        mut checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        checkpoint()?;
        let pinned = self
            .destination
            .get_or_init(|| {
                File::options()
                    .read(true)
                    .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
                    .open(destination)
            })
            .as_ref()
            .map_err(|error| match error.raw_os_error() {
                Some(errno) => io::Error::from_raw_os_error(errno),
                None => io::Error::new(error.kind(), error.to_string()),
            })?;
        let name = CString::new(basename.as_bytes())?;
        let (input, metadata) = Self::open_source(CWD, source, &mut |_| Ok(()))?;
        match statat(pinned, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        Self::copy_opened(
            input,
            &metadata,
            pinned,
            &name,
            progress,
            checkpoint,
            |_| {},
        )
        .map(drop)
    }

    // Check the actual opened file again after an earlier lookup. A
    // replacement symlink or FIFO must neither redirect nor stall the worker.
    pub(crate) fn open_source(
        parent: impl AsFd,
        source: &Path,
        verify: &mut dyn FnMut(&fs::Metadata) -> io::Result<()>,
    ) -> io::Result<(File, fs::Metadata)> {
        let input = File::from(openat(
            parent,
            source,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = input.metadata()?;
        verify(&metadata)?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Only regular files can be copied",
            ));
        }
        Ok((input, metadata))
    }

    // The caller has verified this opened source and checked the pinned
    // destination. Atomic publication still guards against a racing creator.
    pub(crate) fn copy_opened(
        mut input: File,
        metadata: &fs::Metadata,
        directory: &File,
        name: &CStr,
        progress: &mut dyn FnMut(u64, u64),
        mut checkpoint: impl FnMut() -> io::Result<()>,
        before_publish: impl FnOnce(&File),
    ) -> io::Result<File> {
        let mode = metadata.mode() & 0o777;
        let anonymous = openat(
            directory,
            c".",
            OFlags::WRONLY | OFlags::TMPFILE | OFlags::CLOEXEC,
            Mode::from_raw_mode(mode),
        )
        .map(File::from)
        .map_err(io::Error::from);
        let (mut output, stage) = Stage::with_fallback(anonymous, || {
            Stage::create_named(
                &fd_path(directory),
                OsStr::from_bytes(name.to_bytes()),
                mode,
            )
        })?;
        let mut copied = 0;
        progress(0, metadata.len());
        loop {
            checkpoint()?;
            // io::copy can offload file-to-file transfers to the kernel. Bound
            // each request so large files still have cancellation checkpoints.
            // Stop at the known end without a second kernel call for EOF.
            // Virtual files can report zero size and still supply data.
            let limit = if metadata.len() == 0 {
                COPY_CHUNK
            } else {
                (metadata.len() - copied).min(COPY_CHUNK)
            };
            let n = stage.copy_chunk(&mut input, &mut output, copied, limit)?;
            copied += n;
            if n != 0 {
                progress(copied, metadata.len());
            }
            if n < COPY_CHUNK || copied == metadata.len() {
                break;
            }
        }
        metadata
            .modified()
            .and_then(|mtime| output.set_modified(mtime))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Could not preserve the file's modification time: {error}"),
                )
            })?;
        checkpoint()?;
        // The descriptor pins the inode even across renames. A rename can
        // change ctime without changing the bytes or modification time.
        let final_meta = input.metadata()?;
        if (metadata.len() != 0 && copied != metadata.len())
            || final_meta.len() != metadata.len()
            || final_meta.modified()? != metadata.modified()?
        {
            return Err(io::Error::other(
                "Source changed during the copy. Select it again to copy the current version.",
            ));
        }
        checkpoint()?;
        before_publish(&output);
        stage.publish_copy(&output, directory, name, copied)?;
        Ok(output)
    }
}

fn open_stage_directory(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

pub(crate) fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

// Directory-producing operations need a pinned private parent. Their public
// name is only created at commit, never while files are being prepared.
pub(crate) struct PrivateStage {
    path: PathBuf,
    pub(crate) dir: File,
}

impl PrivateStage {
    pub(crate) fn new(parent: &File, prefix: &str) -> io::Result<Self> {
        let path = tempfile::Builder::new()
            .prefix(prefix)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let dir = open_stage_directory(&path)?;
        let stage = Self { path, dir };
        let meta = stage.dir.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "Destination cannot protect a private staging folder.",
            ));
        }
        Ok(stage)
    }
}

impl Drop for PrivateStage {
    fn drop(&mut self) {
        remove_empty_stage(&self.path, &self.dir);
    }
}

pub(crate) enum Stage {
    Anonymous,
    PrivateDir {
        path: PathBuf,
        directory: File,
        part: File,
    },
}

fn matches_part(expected: &fs::Metadata, directory: &File, name: &CStr) -> bool {
    statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|m| (m.st_dev, m.st_ino) == (expected.dev(), expected.ino()))
}

impl Stage {
    pub(crate) fn create(
        parent: &Path,
        target_name: &OsStr,
        mode: u32,
    ) -> io::Result<(File, Self)> {
        let anonymous = File::options()
            .write(true)
            .custom_flags(libc::O_TMPFILE)
            .mode(mode)
            .open(parent);
        Self::with_fallback(anonymous, || Self::create_named(parent, target_name, mode))
    }

    fn with_fallback(
        anonymous: io::Result<File>,
        named: impl FnOnce() -> io::Result<(File, Self)>,
    ) -> io::Result<(File, Self)> {
        match anonymous {
            Ok(file) => Ok((file, Self::Anonymous)),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL)
                ) =>
            {
                named()
            }
            Err(error) => Err(error),
        }
    }

    // Filesystems without unnamed temporary files (e.g. FAT) stage inside a
    // private sibling directory. No partial file occupies the requested name.
    fn create_named(parent: &Path, target_name: &OsStr, mode: u32) -> io::Result<(File, Self)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(".odyssey-copy-{}-{n}", std::process::id()));
            if dir.file_name() == Some(target_name) {
                continue;
            }
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self::open_named(dir, mode),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn open_named(path: PathBuf, mode: u32) -> io::Result<(File, Self)> {
        let directory = open_stage_directory(&path)?;
        let metadata = directory.metadata()?;
        // FAT-style mounts can synthesize 0755 for a directory created as
        // 0700. Require owner-only write access to the staging namespace.
        // SAFETY: geteuid takes no arguments.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            remove_empty_stage(&path, &directory);
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Destination cannot provide a staging directory writable only by its owner",
            ));
        }
        let part = fd_path(&directory).join("part");
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&part)
        {
            Ok(file) => file,
            Err(error) => {
                remove_empty_stage(&path, &directory);
                return Err(error);
            }
        };
        // Keep the inode pinned for cleanup even if the caller closes its file first.
        let output = file.try_clone();
        let stage = Self::PrivateDir {
            path,
            directory,
            part: file,
        };
        let output = output?;
        if metadata.mode() & 0o011 != 0 && output.metadata()?.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Destination cannot protect partial copies from other writers",
            ));
        }
        Ok((output, stage))
    }

    fn copy_chunk(
        &self,
        input: &mut File,
        output: &mut File,
        copied: u64,
        limit: u64,
    ) -> io::Result<u64> {
        // A later write at the old offset could hide a truncated prefix.
        if copied != 0 {
            self.check_size(output, copied)?;
        }
        io::copy(&mut input.take(limit), output)
    }

    fn check_size(&self, file: &File, copied: u64) -> io::Result<()> {
        // Anonymous outputs have no directory entry during the copy. A named
        // fallback can be truncated without replacing the pinned inode.
        if matches!(self, Self::PrivateDir { .. }) && file.metadata()?.len() != copied {
            return Err(io::Error::other(
                "Staged copy size changed before publication.",
            ));
        }
        Ok(())
    }

    fn publish_copy(&self, file: &File, dir: &File, name: &CStr, copied: u64) -> io::Result<()> {
        self.check_size(file, copied)?;
        self.publish(file, dir, name)
    }

    pub(crate) fn publish(&self, file: &File, dir: &File, name: &CStr) -> io::Result<()> {
        let result = match self {
            Self::Anonymous => {
                let source = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
                // SAFETY: both C strings and file descriptors live through the call.
                unsafe {
                    libc::linkat(
                        libc::AT_FDCWD,
                        source.as_ptr(),
                        dir.as_raw_fd(),
                        name.as_ptr(),
                        libc::AT_SYMLINK_FOLLOW,
                    )
                }
            }
            Self::PrivateDir {
                directory, part, ..
            } => {
                let expected = part.metadata()?;
                let output = file.metadata()?;
                if (output.dev(), output.ino()) != (expected.dev(), expected.ino())
                    || !matches_part(&expected, directory, c"part")
                {
                    return Err(io::Error::other("The staged file changed during transfer"));
                }
                renameat_with(directory, c"part", dir, name, RenameFlags::NOREPLACE)?;
                if !matches_part(&expected, dir, name) {
                    return Err(io::Error::other(
                        "The published file changed. Check the destination.",
                    ));
                }
                return Ok(());
            }
        };
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Self::PrivateDir {
            path,
            directory,
            part,
        } = self
        {
            if let Ok(expected) = part.metadata()
                && matches_part(&expected, directory, c"part")
            {
                let _ = fs::remove_file(fd_path(directory).join("part"));
            }
            remove_empty_stage(path, directory);
        }
    }
}

fn remove_empty_stage(path: &Path, directory: &File) {
    if let (Ok(named), Ok(opened)) = (fs::symlink_metadata(path), directory.metadata())
        && named.dev() == opened.dev()
        && named.ino() == opened.ino()
    {
        let _ = fs::remove_dir(path);
    }
}

#[cfg(test)]
mod tests;
