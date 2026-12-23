//! File transfers, duplicates and symbolic links run on the jobs worker.
pub(crate) mod siblings;
pub(crate) mod staged;
use staged::{Staged, Stamp, Visit};
use std::{
    cell::{Cell, OnceCell, RefCell},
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

use crate::{
    job_copy::{CopyBatch, CopyIdentity},
    transfer_ui::conflict::{Conflict, Policy},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Copy,
    Move,
}

#[derive(Default)]
pub(crate) struct Batch {
    destination: OnceCell<io::Result<Arc<File>>>,
    notes: RefCell<crate::places::library::MoveIndex>,
    guard: Option<DestinationGuard>,
    policy: RefCell<Option<Policy>>,
    changed_name: Cell<bool>,
}

// Share the first opened folder's identity across retries. Do not hold a
// directory descriptor open while a completed job sits in Operations.
#[derive(Clone, Default)]
pub(super) struct DestinationGuard(Arc<GuardState>);

#[derive(Default)]
struct GuardState {
    identity: OnceLock<FolderIdentity>,
    checkpoint: bool,
    parent: Option<gtk::glib::SendWeakRef<gtk::Window>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FolderIdentity {
    device: u64,
    inode: u64,
    created: Option<std::time::SystemTime>,
}

impl DestinationGuard {
    pub(crate) fn interactive(window: &gtk::Window) -> Self {
        use gtk::prelude::ObjectExt;
        Self(Arc::new(GuardState {
            parent: Some(window.downgrade().into()),
            ..GuardState::default()
        }))
    }

    pub(super) fn from_checkpoint(device: u64, inode: u64, created: std::time::SystemTime) -> Self {
        Self(Arc::new(GuardState {
            identity: OnceLock::from(FolderIdentity {
                device,
                inode,
                created: Some(created),
            }),
            checkpoint: true,
            parent: None,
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
    Move(
        &'a mut crate::undo::Batch,
        &'a mut crate::local_recovery::Journal,
    ),
}

impl Batch {
    pub(super) fn changed_name(&self) -> bool {
        self.changed_name.get()
    }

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
        let mut journal = crate::local_recovery::Journal::new(false, 1);
        let request = match action {
            Action::Copy => Request::Copy(None),
            Action::Move => Request::Move(&mut undo, &mut journal),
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
        self.changed_name.set(false);
        check(cancel)?;
        let original = source;
        let (mut verify, mut move_request, mut tracked) = match request {
            Request::Copy(check) => (check, None, None),
            Request::TrackedCopy(check, journal, undo) => {
                (Some(check), None, Some((journal, undo)))
            }
            Request::Move(undo, journal) => (None, Some((undo, journal)), None),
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
        let chosen;
        let target_name = match statat(out.as_ref(), target_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {
                let Some(window) = self
                    .guard
                    .as_ref()
                    .and_then(|guard| guard.0.parent.as_ref())
                else {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "Destination already exists. Neither item was replaced.",
                    ));
                };
                let existing = pinned(out).join(target_name);
                let target = fs::symlink_metadata(&existing)?;
                chosen = Conflict::local(original, &meta, &destination.join(target_name), &target)
                    .resolve(window.clone(), &mut self.policy.borrow_mut(), name, cancel)?;
                self.changed_name.set(true);
                check(cancel)?;
                if !same_file(&out.metadata()?, &fs::metadata(destination)?)
                    || !same_file(
                        &parent.metadata()?,
                        &fs::metadata(original.parent().unwrap())?,
                    )
                    || CopyIdentity::from_meta(&meta)
                        != CopyIdentity::from_meta(&fs::symlink_metadata(&source)?)
                    || CopyIdentity::from_meta(&target)
                        != CopyIdentity::from_meta(&fs::symlink_metadata(existing)?)
                {
                    return Err(io::Error::other(
                        "An item or folder changed during conflict review. Select the items again.",
                    ));
                }
                match statat(out.as_ref(), chosen.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(error) => return Err(error.into()),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "The new name is already in use. Select the items again.",
                        ));
                    }
                }
                // The queue recorded the original target before the review.
                // Update it before opening a staging file or moving anything.
                use crate::local_recovery::Action as Recorded;
                if let Some((journal, _)) = tracked.as_mut() {
                    journal.transfer(Recorded::Copy, original, destination, &chosen);
                } else if let Some((_, journal)) = move_request.as_mut() {
                    journal.transfer(Recorded::Move, original, destination, &chosen);
                }
                chosen.as_os_str()
            }
            Err(rustix::io::Errno::NOENT) => target_name,
            Err(error) => return Err(error.into()),
        };

        if move_request.is_none() && meta.is_file() {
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
        let mut move_input = None;
        if let Some((undo, journal)) = move_request.as_mut() {
            // Pin the source before publication, including dangling symlinks.
            // Hand off this exact parent and the batch's shared destination,
            // never freshly opened paths that another process could replace.
            let item = File::options()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(&source)?;
            let current = destination.join(target_name);
            match self
                .notes
                .borrow_mut()
                .track(original, &current, &|| check(cancel), || {
                    check(cancel)?;
                    if !same_file(&out.metadata()?, &fs::metadata(destination)?)
                        || !same_file(
                            &parent.metadata()?,
                            &fs::metadata(original.parent().unwrap())?,
                        )
                    {
                        return Err(io::Error::other("A folder changed before moving"));
                    }
                    if !same_file(&meta, &item.metadata()?)
                        || !same_file(&meta, &fs::symlink_metadata(&source)?)
                    {
                        return Err(io::Error::other("Source changed before moving"));
                    }
                    check(cancel)?;
                    publish(&source, &target)
                }) {
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                    if self.changed_name.get() {
                        // Cross-device recovery requires matching basenames.
                        return Err(io::Error::other(
                            "Use Copy for a different name across drives. The original was kept.",
                        ));
                    }
                    journal.preflight_move()?;
                    move_input = Some(item);
                    #[cfg(test)]
                    if let Some(change) = tests::BEFORE_STAGING.take() {
                        change();
                    }
                }
                Err(e) => return Err(e),
                Ok(()) => {
                    if fs::symlink_metadata(&target).is_ok_and(|m| same_file(&meta, &m)) {
                        undo.moved(original, current, parent, out, item);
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
        let mut pending = None;
        let mut copy = TreeCopy {
            cancel,
            progress,
            moving: move_request.is_some(),
            destination: out.metadata()?,
            outputs: &mut outputs,
        };
        let publication = (|| {
            // Retain the original descriptor across EXDEV. A new occupant
            // must never become the source just because rename failed.
            let (root, manifest) = if let Some(item) = &move_input {
                copy.copy(
                    &source,
                    &stage.directory,
                    Some(&mut |current| {
                        if !same_file(&item.metadata()?, current) {
                            return Err(io::Error::other("Source changed before moving"));
                        }
                        Ok(())
                    }),
                )?
            } else {
                copy.copy(&source, &stage.directory, verify)?
            };
            if let Some(node) = &manifest {
                node.validate(&source, cancel)?;
            }
            copy.outputs.visit(&staged, Visit::Validate(cancel))?;
            if let Some(node) = &manifest {
                File::open(pinned(&stage.directory))?.sync_all()?;
                File::open(&base)?.sync_all()?;
                let (_, journal) = move_request
                    .as_mut()
                    .expect("only moves create a source manifest");
                pending =
                    journal.ready_to_publish(stage.id(), &parent, &node.metadata, out, &root)?;
            }
            check(cancel)?;
            verify_name(&staged, &root)?;
            publish(&staged, &target)?;
            Ok::<_, io::Error>((root, manifest))
        })();
        let (root, mut manifest) = publication.inspect_err(|_| {
            let _ = outputs.visit(&staged, Visit::Discard);
            if let Some(record) = pending.take() {
                let _ = record.retire();
            }
        })?;
        // Rename changes the root's ctime. Its open descriptor still pins
        // the inode. Never clean up the source after an uncertain publication.
        if let Some(node) = &mut manifest {
            node.output.published(&root.metadata()?)?;
            File::open(pinned(&stage.directory))?.sync_all()?;
            File::open(&base)?.sync_all()?;
        }
        verify_name(&target, &root)?;
        if let Some(node) = manifest {
            #[cfg(test)]
            if let Some(root) = std::env::var_os("ODYSSEY_TEST_MOVE_ROOT") {
                fs::write(PathBuf::from(root).join("published"), b"")?;
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
            let cleanup = if let Some(record) = &mut pending {
                let folder = File::open(pinned(&parent))?;
                folder.sync_all()?;
                record.cleaning()?;
                Some(folder)
            } else {
                None
            };
            outputs.visit(&target, Visit::Published)?;
            if !same_file(
                &parent.metadata()?,
                &fs::metadata(original.parent().unwrap())?,
            ) {
                return Err(io::Error::other("A folder changed before moving"));
            }
            verify_name(&target, &root)?;
            verify_name(&destination.join(target_name), &root)?;
            #[cfg(test)]
            if let Some(change) = tests::BEFORE_CLEANUP.take() {
                change();
            }
            // Publication commits the move. Finish source cleanup rather than
            // interrupting it half way through a directory.
            node.cleanup(&source, &target, &mut LinkChanges::new())
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "Copied successfully, but could not finish removing the source: {error}"
                        ),
                    )
                })?;
            if let (Some(record), Some(folder)) = (pending, cleanup) {
                folder.sync_all()?;
                record.retire()?;
            }
        }
        // EXDEV moves are copy-and-remove operations. Their new inodes must
        // never be replayed as renames of the originals.
        if let Some((undo, _)) = move_request {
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
                if self.moving {
                    File::open(pinned(&folder.output))?.sync_all()?;
                }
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
            let staged = output.metadata()?;
            self.outputs.record(name, &staged)?;
            return Ok(Started::Folder(PendingFolder {
                _input: dir,
                entries,
                target,
                output,
                source: self.moving.then(|| Node {
                    metadata,
                    output: Stamp::from(&staged),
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
        if self.moving && staged.is_file() {
            output.sync_all()?;
        }
        Ok(Started::Leaf(
            output,
            self.moving.then(|| Node {
                metadata,
                output: Stamp::from(&staged),
                children: Vec::new(),
            }),
        ))
    }
}

// Only cross-volume moves retain a manifest. Never remove_dir_all a source:
// an item added during copying or a modified file must not be discarded.
struct Node {
    metadata: Metadata,
    output: Stamp,
    children: Vec<(OsString, Node)>,
}

// Removing a name changes the ctime of its surviving hard links. Carry
// forward only transitions observed on the inode pinned across that unlink.
type LinkChanges = std::collections::HashMap<(u64, u64), (u64, i64, i64)>;

fn change(meta: &Metadata) -> (u64, i64, i64) {
    (meta.nlink(), meta.ctime(), meta.ctime_nsec())
}

impl Node {
    fn check_source(&self, current: &Metadata, links: Option<&LinkChanges>) -> io::Result<()> {
        let expected = links
            .and_then(|seen| seen.get(&(self.metadata.dev(), self.metadata.ino())))
            .copied()
            .unwrap_or_else(|| change(&self.metadata));
        if !same_file(&self.metadata, current)
            || current.len() != self.metadata.len()
            || current.modified()? != self.metadata.modified()?
            || change(current) != expected
        {
            return Err(io::Error::other("The source changed during transfer"));
        }
        Ok(())
    }

    fn validate(&self, path: &Path, cancel: &AtomicBool) -> io::Result<()> {
        check(cancel)?;
        self.check_source(&fs::symlink_metadata(path)?, None)?;
        if self.metadata.is_dir() {
            let dir = directory(path, libc::O_NOFOLLOW)?;
            self.check_source(&dir.metadata()?, None)?;
            let base = pinned(&dir);
            for (name, child) in &self.children {
                child.validate(&base.join(name), cancel)?;
            }
        }
        Ok(())
    }

    fn cleanup(&self, path: &Path, target: &Path, links: &mut LinkChanges) -> io::Result<()> {
        if self.metadata.is_dir() {
            let dir = directory(path, libc::O_NOFOLLOW)?;
            self.check_source(&dir.metadata()?, None)?;
            let out = directory(target, libc::O_NOFOLLOW)?;
            let dest = pinned(&out);
            self.output.verify(target)?;
            verify_name(target, &out)?;
            let base = pinned(&dir);
            for (name, child) in &self.children {
                child.cleanup(&base.join(name), &dest.join(name), links)?;
            }
            verify_name(target, &out)?;
            verify_name(path, &dir)?;
            return fs::remove_dir(path);
        }

        let held = if self.metadata.nlink() > 1 {
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(path)?;
            self.check_source(&file.metadata()?, Some(links))?;
            Some(file)
        } else {
            None
        };
        // Another process can modify either leaf while earlier siblings
        // are being removed. Recheck both versions at this removal too.
        self.output.verify(target)?;
        let current = fs::symlink_metadata(path)?;
        self.check_source(&current, Some(links))?;
        fs::remove_file(path)?;
        if let Some(file) = held {
            let after = file.metadata()?;
            if after.nlink().checked_add(1) != Some(current.nlink()) {
                return Err(io::Error::other("The source changed during transfer"));
            }
            links.insert((after.dev(), after.ino()), change(&after));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
