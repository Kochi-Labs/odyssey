use std::{
    cell::OnceCell,
    ffi::{CStr, CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const COPY_CHUNK: u64 = 1024 * 1024;

struct Destination {
    directory: File,
    path: PathBuf,
}

#[derive(Default)]
pub(crate) struct CopyBatch {
    // Open from the worker only once. A failed open stays failed; retargeting
    // a symlink during the job must never redirect later items.
    destination: OnceCell<io::Result<Destination>>,
}

impl CopyBatch {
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

    fn copy_with_checkpoint(
        &self,
        source: &Path,
        destination: &Path,
        progress: &mut dyn FnMut(u64, u64),
        checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let basename = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        self.copy_named(
            source,
            destination,
            basename,
            progress,
            checkpoint,
            &mut |_| Ok(()),
        )
    }

    pub(crate) fn copy_as(source: &Path, target: &Path) -> io::Result<()> {
        let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let basename = target.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        Self::default().copy_named(
            source,
            parent,
            basename,
            &mut |_, _| {},
            || Ok(()),
            &mut |_| Ok(()),
        )
    }

    pub(crate) fn copy_named(
        &self,
        source: &Path,
        destination: &Path,
        basename: &OsStr,
        progress: &mut dyn FnMut(u64, u64),
        mut checkpoint: impl FnMut() -> io::Result<()>,
        verify: &mut dyn FnMut(&fs::Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        checkpoint()?;
        let pinned = self
            .destination
            .get_or_init(|| {
                let directory = File::options()
                    .read(true)
                    .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
                    .open(destination)?;
                Ok(Destination {
                    path: fd_path(&directory),
                    directory,
                })
            })
            .as_ref()
            .map_err(|error| match error.raw_os_error() {
                Some(errno) => io::Error::from_raw_os_error(errno),
                None => io::Error::new(error.kind(), error.to_string()),
            })?;
        let name = CString::new(basename.as_bytes())?;
        // Inspect the opened file so that a concurrent replacement by a FIFO or
        // symlink cannot block the worker or cause it to copy a different target.
        let mut input = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(source)?;
        let metadata = input.metadata()?;
        verify(&metadata)?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Only regular files can be copied",
            ));
        }
        // Avoid copying a large file just to discover an existing destination.
        // The atomic publish below also covers destinations created after this check.
        match fs::symlink_metadata(pinned.path.join(basename)) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let (mut output, stage) = Stage::create(&pinned.path, basename, metadata.mode() & 0o777)?;
        let mut copied = 0;
        progress(0, metadata.len());
        loop {
            checkpoint()?;
            // io::copy can offload file-to-file transfers to the kernel. Bound
            // each request so large files still have cancellation checkpoints.
            let n = io::copy(&mut (&mut input).take(COPY_CHUNK), &mut output)?;
            copied += n;
            if n != 0 {
                progress(copied, metadata.len());
            }
            if n < COPY_CHUNK {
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
        stage.publish(&output, &pinned.directory, &name)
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

pub(crate) enum Stage {
    Anonymous,
    PrivateDir { path: PathBuf, directory: File },
}

impl Stage {
    pub(crate) fn create(
        parent: &Path,
        target_name: &OsStr,
        mode: u32,
    ) -> io::Result<(File, Self)> {
        match File::options()
            .write(true)
            .custom_flags(libc::O_TMPFILE)
            .mode(mode)
            .open(parent)
        {
            Ok(file) => Ok((file, Self::Anonymous)),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL)
                ) =>
            {
                Self::create_named(parent, target_name, mode)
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
        let stage = Self::PrivateDir { path, directory };
        if metadata.mode() & 0o011 != 0 && file.metadata()?.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Destination cannot protect partial copies from other writers",
            ));
        }
        Ok((file, stage))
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
            Self::PrivateDir { directory, .. } => {
                // SAFETY: both C strings and the destination descriptor are live.
                unsafe {
                    libc::renameat2(
                        directory.as_raw_fd(),
                        c"part".as_ptr(),
                        dir.as_raw_fd(),
                        name.as_ptr(),
                        libc::RENAME_NOREPLACE,
                    )
                }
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
        if let Self::PrivateDir { path, directory } = self {
            let _ = fs::remove_file(fd_path(directory).join("part"));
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
