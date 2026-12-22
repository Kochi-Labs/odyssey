//! File transfers, duplicates and symbolic links run on the jobs worker.
pub(crate) mod siblings;
pub(crate) mod staged;
use staged::{Staged, Visit};
use std::{
    cell::OnceCell,
    ffi::{CString, OsStr, OsString},
    fs::{self, File, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use rustix::fs::{AtFlags, CWD, RenameFlags, renameat_with, statat};

use crate::job_copy::CopyBatch;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Copy,
    Move,
}

#[derive(Default)]
pub(crate) struct Batch {
    destination: OnceCell<io::Result<Arc<File>>>,
    guard: Option<DestinationGuard>,
}

// Share the first opened folder's identity across retries. Do not hold a
// directory descriptor open while a completed job sits in Operations.
#[derive(Clone, Default)]
pub(super) struct DestinationGuard(Arc<GuardState>);

#[derive(Default)]
struct GuardState {
    identity: OnceLock<FolderIdentity>,
    checkpoint: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FolderIdentity {
    device: u64,
    inode: u64,
    created: Option<std::time::SystemTime>,
}

impl DestinationGuard {
    pub(super) fn from_checkpoint(device: u64, inode: u64, created: std::time::SystemTime) -> Self {
        Self(Arc::new(GuardState {
            identity: OnceLock::from(FolderIdentity {
                device,
                inode,
                created: Some(created),
            }),
            checkpoint: true,
        }))
    }

    pub(super) fn identified(&self) -> bool {
        self.0.identity.get().is_some()
    }

    fn verify(&self, folder: &File) -> io::Result<()> {
        let meta = folder.metadata()?;
        let current = FolderIdentity {
            device: meta.dev(),
            inode: meta.ino(),
            created: meta.created().ok(),
        };
        if *self.0.identity.get_or_init(|| current) != current {
            return Err(io::Error::other(
                "Destination folder changed. Select the destination again.",
            ));
        }
        Ok(())
    }
}

fn directory(path: &Path, flags: i32) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | flags)
        .open(path)
}

fn pinned(directory: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn publish(source: &Path, target: &Path) -> io::Result<()> {
    Ok(renameat_with(
        CWD,
        source,
        CWD,
        target,
        RenameFlags::NOREPLACE,
    )?)
}

type VerifySource<'a> = &'a mut dyn FnMut(&Metadata) -> io::Result<()>;

pub(super) enum Request<'a> {
    Copy(Option<VerifySource<'a>>),
    TrackedCopy(
        VerifySource<'a>,
        &'a mut crate::local_recovery::Journal,
        &'a mut crate::undo::Batch,
    ),
    Move(&'a mut crate::undo::Batch),
}

impl Batch {
    pub(super) fn guarded(guard: DestinationGuard) -> Self {
        Self {
            guard: Some(guard),
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn transfer(
        &self,
        action: Action,
        source: &Path,
        destination: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> io::Result<()> {
        let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let mut undo = crate::undo::Batch::default();
        let request = match action {
            Action::Copy => Request::Copy(None),
            Action::Move => Request::Move(&mut undo),
        };
        self.transfer_checked(source, (destination, name), cancel, progress, request)
    }

    pub(super) fn transfer_checked(
        &self,
        source: &Path,
        (destination, target_name): (&Path, &OsStr),
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
        request: Request<'_>,
    ) -> io::Result<()> {
        check(cancel)?;
        let original = source;
        let (mut verify, mut history, tracked) = match request {
            Request::Copy(check) => (check, None, None),
            Request::TrackedCopy(check, journal, undo) => {
                (Some(check), None, Some((journal, undo)))
            }
            Request::Move(undo) => (None, Some(undo), None),
        };
        let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let parent = directory(source.parent().ok_or(io::ErrorKind::InvalidInput)?, 0)?;
        let source = pinned(&parent).join(name);
        let meta = fs::symlink_metadata(&source)?;
        if let Some(check_source) = &mut verify {
            check_source(&meta)?;
        }
        // A checkpoint authorizes only a regular file. Repeat these checks on
        // subsequent in-session retries, even if the record was malformed.
        let restarting = self.guard.as_ref().is_some_and(|guard| guard.0.checkpoint);
        if restarting && !meta.is_file() {
            return Err(io::Error::other("Only a regular file can be restarted."));
        }
        let out = self
            .destination
            .get_or_init(|| {
                let folder = directory(destination, 0)?;
                if let Some(guard) = &self.guard {
                    guard.verify(&folder)?;
                }
                Ok(Arc::new(folder))
            })
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))?;
        match statat(out.as_ref(), target_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Destination already exists. Neither item was replaced.",
                ));
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }

        if history.is_none() && meta.is_file() {
            check(cancel)?;
            let (input, opened) = CopyBatch::open_source(
                &parent,
                Path::new(name),
                verify.unwrap_or(&mut |_| Ok(())),
            )?;
            if restarting
                && !(crate::local_recovery::supported(&input)
                    && crate::local_recovery::supported(out))
            {
                return Err(io::Error::other(
                    "Cannot restart a copy on this filesystem.",
                ));
            }
            let undo = tracked.map(|(log, undo)| {
                log.allow_restart(&input, &opened, out);
                undo
            });
            let mut staged = None;
            let output = CopyBatch::copy_opened(
                input,
                &opened,
                out,
                &CString::new(target_name.as_bytes())?,
                progress,
                || check(cancel),
                |file| {
                    if undo.is_some() {
                        staged = file.metadata().ok();
                    }
                },
            )?;
            if let Some(undo) = undo {
                undo.copied(destination.join(target_name), out, output, staged);
            }
            return Ok(());
        }

        let base = pinned(out);
        let target = base.join(target_name);
        if meta.is_dir() && base.canonicalize()?.starts_with(source.canonicalize()?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "A folder cannot be transferred into itself or a subfolder.",
            ));
        }
        if let Some(undo) = history.as_deref_mut() {
            // Pin the source before publication, including dangling symlinks.
            // Hand off this exact parent and the batch's shared destination,
            // never freshly opened paths that another process could replace.
            let item = File::options()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(&source)?;
            if !same_file(&meta, &item.metadata()?) {
                return Err(io::Error::other("Source changed before moving"));
            }
            check(cancel)?;
            match publish(&source, &target) {
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
                Err(e) => return Err(e),
                Ok(()) => {
                    if fs::symlink_metadata(&target).is_ok_and(|m| same_file(&meta, &m)) {
                        undo.moved(original, destination.join(target_name), parent, out, item);
                    } else {
                        undo.omit();
                        return Err(io::Error::other(
                            "Move outcome uncertain. Check the source and destination before retrying.",
                        ));
                    }
                    return Ok(());
                }
            }
        }

        // A whole tree is one unit of publication, including on EXDEV.
        // Keep the staging directory private and on the destination volume.
        let stage = Stage::new(&base)?;
        let staged = pinned(&stage.directory).join(name);
        let mut outputs = Staged::new();
        let mut copy = TreeCopy {
            cancel,
            progress,
            moving: history.is_some(),
            destination: out.metadata()?,
            outputs: &mut outputs,
        };
        let publication = (|| {
            let (root, manifest) = copy.copy(&source, &stage.directory, verify)?;
            if let Some(node) = &manifest {
                node.visit(&source, Some(cancel))?;
            }
            copy.outputs.visit(&staged, Visit::Validate(cancel))?;
            check(cancel)?;
            verify_name(&staged, &root)?;
            publish(&staged, &target)?;
            Ok::<_, io::Error>((root, manifest))
        })();
        let (root, manifest) = publication.inspect_err(|_| {
            let _ = outputs.visit(&staged, Visit::Discard);
        })?;
        // Rename changes the root's ctime. Its open descriptor still pins
        // the inode. Never clean up the source after an uncertain publication.
        if manifest.is_some() {
            outputs.visit(&target, Visit::Published)?;
        }
        verify_name(&target, &root)?;
        drop(outputs);
        if let Some(node) = manifest {
            // Publication commits the move. Finish source cleanup rather than
            // interrupting it half way through a directory.
            node.visit(&source, None).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Copied successfully, but could not finish removing the source: {error}"
                    ),
                )
            })?;
        }
        // EXDEV moves are copy-and-remove operations. Their new inodes must
        // never be replayed as renames of the originals.
        if let Some(undo) = history {
            undo.omit();
        } else if let Some((_, undo)) = tracked {
            // A folder or symlink has no single regular-file receipt.
            undo.omit();
        }
        Ok(())
    }
}

pub(super) struct Stage {
    path: PathBuf,
    directory: File,
    cleanup: Cleanup,
}

enum Cleanup {
    Retain,
    EmptyOnly,
}

impl Stage {
    // Remote downloads use the same private staging and pinned parent
    // descriptors as native copies. Keep both handles through publication.
    pub(super) fn download(
        parent: &Path,
        resume: Option<&str>,
    ) -> io::Result<(File, Self, PathBuf, PathBuf)> {
        let handle = directory(parent, 0)?;
        let base = pinned(&handle);
        let stage = match resume {
            None => Self::new(&base)?,
            Some(id) if gtk::glib::uuid_string_is_valid(id) => Self::open(
                base.join(format!(".odyssey-transfer-{id}")),
                Cleanup::Retain,
            )?,
            Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let data = pinned(&stage.directory).join("payload");
        Ok((handle, stage, base, data))
    }

    pub(super) fn id(&self) -> &str {
        self.path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_prefix(".odyssey-transfer-")
            .unwrap()
    }

    pub(super) fn retain(&mut self) {
        self.cleanup = Cleanup::Retain;
    }

    pub(super) fn remove_if_empty(&mut self) {
        self.cleanup = Cleanup::EmptyOnly;
    }

    fn new(parent: &Path) -> io::Result<Self> {
        let path = parent.join(format!(
            ".odyssey-transfer-{}",
            gtk::glib::uuid_string_random()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Self::open(path, Cleanup::EmptyOnly)
    }

    fn open(path: PathBuf, cleanup: Cleanup) -> io::Result<Self> {
        let directory = directory(&path, libc::O_NOFOLLOW)?;
        let metadata = directory.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            if matches!(cleanup, Cleanup::EmptyOnly) {
                let _ = fs::remove_dir(&path);
            }
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Destination cannot provide private transfer staging",
            ));
        }
        Ok(Self {
            path,
            directory,
            cleanup,
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if matches!(self.cleanup, Cleanup::Retain) {
            return;
        }
        if let (Ok(named), Ok(open)) = (fs::symlink_metadata(&self.path), self.directory.metadata())
            && same_file(&named, &open)
        {
            // Only the manifest or a checkpoint can identify owned files.
            // An unrecognized child must keep this directory alive.
            let _ = fs::remove_dir(&self.path);
        }
    }
}

pub(crate) fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn verify_name(path: &Path, opened: &File) -> io::Result<()> {
    if !same_file(&fs::symlink_metadata(path)?, &opened.metadata()?) {
        return Err(io::Error::other("The transfer destination changed"));
    }
    Ok(())
}

struct TreeCopy<'a> {
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(u64, u64),
    moving: bool,
    destination: Metadata,
    outputs: &'a mut Staged,
}

struct PendingFolder {
    // DirEntry::path uses this descriptor's /proc path.
    _input: File,
    entries: fs::ReadDir,
    target: PathBuf,
    output: File,
    source: Option<Node>,
}

enum Started {
    Folder(PendingFolder),
    Leaf(File, Option<Node>),
}

impl TreeCopy<'_> {
    fn copy(
        &mut self,
        source: &Path,
        parent: &File,
        verify: Option<VerifySource<'_>>,
    ) -> io::Result<(File, Option<Node>)> {
        // Keep the directory stack on the heap, including for deep trees
        // on a worker with a small stack.
        let mut stack = Vec::new();
        let result = self.walk(source, parent, verify, &mut stack);
        // Close incomplete directory records too, so cancellation can
        // discard known siblings and leave unexpected items in place.
        for _ in stack {
            self.outputs.leave()?;
        }
        result
    }

    fn walk(
        &mut self,
        source: &Path,
        parent: &File,
        verify: Option<VerifySource<'_>>,
        stack: &mut Vec<PendingFolder>,
    ) -> io::Result<(File, Option<Node>)> {
        match self.start(source, parent, verify, 0)? {
            Started::Folder(folder) => stack.push(folder),
            Started::Leaf(output, node) => return Ok((output, node)),
        }
        loop {
            let depth = stack.len();
            let folder = stack.last_mut().unwrap();
            let completed = if let Some(item) = folder.entries.next() {
                let item = item?;
                match self.start(&item.path(), &folder.output, None, depth)? {
                    Started::Folder(child) => {
                        stack.push(child);
                        continue;
                    }
                    Started::Leaf(_, node) => node.map(|node| (item.file_name(), node)),
                }
            } else {
                let folder = stack.pop().unwrap();
                self.outputs.leave()?;
                verify_name(&folder.target, &folder.output)?;
                if stack.is_empty() {
                    return Ok((folder.output, folder.source));
                }
                folder
                    .source
                    .map(|node| (folder.target.file_name().unwrap().to_owned(), node))
            };
            if let Some(completed) = completed {
                stack
                    .last_mut()
                    .unwrap()
                    .source
                    .as_mut()
                    .unwrap()
                    .children
                    .push(completed);
            }
        }
    }

    fn start(
        &mut self,
        source: &Path,
        parent: &File,
        verify: Option<VerifySource<'_>>,
        depth: usize,
    ) -> io::Result<Started> {
        check(self.cancel)?;
        // Read a checked root through the *same* descriptor whose identity was
        // verified. A name can refer to a different object during traversal.
        let (handle, metadata) = if let Some(verify) = verify {
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(source)?;
            let meta = file.metadata()?;
            verify(&meta)?;
            (Some(file), meta)
        } else {
            (None, fs::symlink_metadata(source)?)
        };
        let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let target = pinned(parent).join(name);
        let output = if metadata.is_symlink() {
            if let Some(file) = handle {
                let contents = rustix::fs::readlinkat(file, c"", Vec::new())?;
                symlink(OsStr::from_bytes(contents.to_bytes()), &target)?;
            } else {
                symlink(fs::read_link(source)?, &target)?;
            }
            File::options()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(&target)?
        } else if metadata.is_dir() {
            // Bound the open directory stack and catch mount aliases.
            if same_file(&metadata, &self.destination) || depth >= 256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "The directory tree contains its destination or is too deep",
                ));
            }
            let dir = match handle {
                Some(file) => file,
                None => directory(source, libc::O_NOFOLLOW)?,
            };
            verify_name(source, &dir)?;
            let entries = fs::read_dir(pinned(&dir))?;
            fs::DirBuilder::new()
                .mode(metadata.mode() & 0o777 | 0o700)
                .create(&target)?;
            let output = directory(&target, libc::O_NOFOLLOW)?;
            self.outputs.record(name, &output.metadata()?)?;
            return Ok(Started::Folder(PendingFolder {
                _input: dir,
                entries,
                target,
                output,
                source: self.moving.then_some(Node {
                    metadata,
                    children: Vec::new(),
                }),
            }));
        } else if metadata.is_file() {
            let (input, opened) = CopyBatch::open_source(CWD, source, &mut |_| Ok(()))?;
            if !same_file(&metadata, &opened) {
                return Err(io::Error::other("Source changed before copying"));
            }
            CopyBatch::copy_opened(
                input,
                &opened,
                parent,
                &CString::new(name.as_bytes())?,
                self.progress,
                || check(self.cancel),
                |_| {},
            )?
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Cannot copy a special file",
            ));
        };
        let staged = output.metadata()?;
        if staged.file_type() != metadata.file_type() {
            return Err(io::Error::other("The staged file changed during transfer"));
        }
        self.outputs.record(name, &staged)?;
        Ok(Started::Leaf(
            output,
            self.moving.then_some(Node {
                metadata,
                children: Vec::new(),
            }),
        ))
    }
}

// Only cross-volume moves retain a manifest. Never remove_dir_all a source:
// an item added during copying or a modified file must not be discarded.
struct Node {
    metadata: Metadata,
    children: Vec<(OsString, Node)>,
}

impl Node {
    // First validate the complete tree (cancellable). After publication,
    // recheck identities and remove only the names we actually copied.
    fn visit(&self, path: &Path, verify: Option<&AtomicBool>) -> io::Result<()> {
        if let Some(cancel) = verify {
            check(cancel)?;
        }
        let current = fs::symlink_metadata(path)?;
        if !same_file(&self.metadata, &current)
            || current.len() != self.metadata.len()
            || current.modified()? != self.metadata.modified()?
            || (verify.is_some()
                && (current.ctime(), current.ctime_nsec())
                    != (self.metadata.ctime(), self.metadata.ctime_nsec()))
        {
            return Err(io::Error::other("The source changed during transfer"));
        }
        if current.is_dir() {
            let dir = directory(path, libc::O_NOFOLLOW)?;
            if !same_file(&current, &dir.metadata()?) {
                return Err(io::Error::other("Source folder changed during transfer"));
            }
            let base = pinned(&dir);
            for (name, child) in &self.children {
                child.visit(&base.join(name), verify)?;
            }
            if verify.is_none() {
                verify_name(path, &dir)?;
                fs::remove_dir(path)?;
            }
        } else if verify.is_none() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
