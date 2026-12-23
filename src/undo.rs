//! A short, process-local history of operations we can safely reverse.
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};

use rustix::fs::{CWD, RenameFlags, renameat_with};

use crate::{
    places::library::track_move,
    trash::{self, TrashItem},
};

const MAX_BATCHES: usize = 16;
pub(crate) const MAX_ITEMS: usize = 100;
// Each active batch and the combined history retain at most the old 64
// pairs of item and parent descriptors. Moves also share a destination.
const MAX_PINS: usize = 128;

mod copied;
mod folder;
mod history;
mod permissions;
pub(crate) use history::History;
pub(crate) use permissions::PermissionEdit;

#[derive(Debug, PartialEq)]
struct Version {
    identity: (u64, u64),
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
    owner: (u32, u32),
}

impl From<&fs::Metadata> for Version {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            identity: (meta.dev(), meta.ino()),
            bytes: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
            owner: (meta.uid(), meta.gid()),
        }
    }
}

// O_PATH keeps the inode allocated even if the user deletes the item and
// creates another with the same name. Never follow the final symlink.
#[derive(Clone, Debug)]
struct Pins {
    item: Arc<File>,
    parent: Arc<File>,
}

fn same_object(pin: &File, at: &fs::Metadata) -> io::Result<bool> {
    let held = pin.metadata()?;
    Ok((held.dev(), held.ino()) == (at.dev(), at.ino()))
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

impl Pins {
    fn new(item: File, parent: File) -> Self {
        Self {
            item: Arc::new(item),
            parent: Arc::new(parent),
        }
    }

    fn open_parent(path: &Path) -> io::Result<File> {
        File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
    }

    fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_parent(path, Arc::new(Self::open_parent(path)?))
    }

    fn open_with_parent(path: &Path, parent: Arc<File>) -> io::Result<Self> {
        let item = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self {
            item: Arc::new(item),
            parent,
        })
    }

    fn verify(&self, original: &Path, current: &Path) -> io::Result<()> {
        self.verified_metadata(original, current).map(drop)
    }

    fn verified_metadata(&self, original: &Path, current: &Path) -> io::Result<fs::Metadata> {
        let meta = fs::symlink_metadata(current)?;
        if !same_object(&self.parent, &fs::metadata(original.parent().unwrap())?)?
            || !same_object(&self.item, &meta)?
        {
            return Err(io::Error::other(
                "The item or its original folder has changed",
            ));
        }
        Ok(meta)
    }
}

// A preview may include thousands of files. Retain their identities, then pin
// just the two descriptors needed by the worker for the current rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameSource {
    pub path: PathBuf,
    pub directory: bool,
    parent: (u64, u64),
    item: (u64, u64),
    created: Option<std::time::SystemTime>,
    changed: Option<(i64, i64)>,
}

impl RenameSource {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let folder = fs::metadata(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let file = fs::symlink_metadata(&path)?;
        let created = file.created().ok();
        Ok(Self {
            path,
            directory: file.is_dir(),
            parent: (folder.dev(), folder.ino()),
            item: (file.dev(), file.ino()),
            created,
            changed: created.is_none().then(|| (file.ctime(), file.ctime_nsec())),
        })
    }

    pub fn selection(items: impl Iterator<Item = io::Result<Self>>) -> io::Result<Vec<Self>> {
        // Renaming a hard link changes the ctime of every alias. If ctime
        // is our only fallback, a second link would fail its identity check.
        let mut aliases = std::collections::HashSet::new();
        let mut sources = Vec::with_capacity(items.size_hint().0);
        for item in items {
            let source = item?;
            if source.created.is_none() && !aliases.insert(source.item) {
                return Err(io::Error::other(
                    "This filesystem lacks creation times. Rename hard links to the same file separately.",
                ));
            }
            sources.push(source);
        }
        Ok(sources)
    }

    pub fn check(&self) -> io::Result<()> {
        match Self::read(self.path.clone()) {
            Ok(current) if &current == self => Ok(()),
            _ => Err(io::Error::other(
                "Source changed or disappeared. Select the items again.",
            )),
        }
    }
}

#[derive(Debug)]
enum Change {
    Copy(Version),
    RestoreCopy(Box<(TrashItem, Version)>),
    Permissions(permissions::Permissions),
    NewFolder,
    RestoreNewFolder(TrashItem),
    Rename {
        current: PathBuf,
        transition: Option<copied::RenameVersion>,
    },
    Move {
        current: PathBuf,
        destination: Arc<File>,
    },
    Trash(TrashItem),
}

#[derive(Debug)]
pub(crate) struct Item {
    original: PathBuf,
    pins: Pins,
    change: Change,
}

impl Item {
    fn apply(
        self: &Arc<Self>,
        redo: bool,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> io::Result<()> {
        let name = self.original.file_name().unwrap();
        let parent = self.pins.parent.as_ref();
        match &self.change {
            Change::Permissions(change) => self.apply_permissions(change, committed)?,
            Change::Copy(version) => self.undo_copy(version, committed)?,
            Change::RestoreCopy(receipt) => self.redo_copy(&receipt.0, &receipt.1, committed)?,
            Change::NewFolder => self.undo_folder(committed)?,
            Change::RestoreNewFolder(item) => self.redo_folder(item, committed)?,
            Change::Rename { current, .. } | Change::Move { current, .. } => {
                let other = match &self.change {
                    Change::Move { destination, .. } => destination.as_ref(),
                    _ => parent,
                };
                let original = (parent, name);
                let changed = (other, current.file_name().unwrap());
                let (from, to) = if redo {
                    (original, changed)
                } else {
                    (changed, original)
                };
                let (source, target) = if redo {
                    (&self.original, current)
                } else {
                    (current, &self.original)
                };
                let mut before = None;
                track_move(source, target, || {
                    if !same_object(other, &fs::metadata(current.parent().unwrap())?)? {
                        return Err(io::Error::other("The destination folder has changed"));
                    }
                    before = Some(
                        self.pins
                            .verified_metadata(&self.original, &fd_path(from.0).join(from.1))?,
                    );
                    Ok(renameat_with(
                        from.0,
                        from.1,
                        to.0,
                        to.1,
                        RenameFlags::NOREPLACE,
                    )?)
                })?;
                let Some(after) = fs::symlink_metadata(fd_path(to.0).join(to.1))
                    .ok()
                    .filter(|meta| same_object(&self.pins.item, meta).unwrap_or(false))
                else {
                    committed(None);
                    return Err(io::Error::other(format!(
                        "Outcome uncertain. Check both {:?} and {current:?} before continuing.",
                        self.original
                    )));
                };
                let inverse = if matches!(self.change, Change::Rename { .. }) {
                    Arc::new(Self {
                        original: self.original.clone(),
                        pins: self.pins.clone(),
                        change: Change::rename(current.clone(), before, &after),
                    })
                } else {
                    self.clone()
                };
                committed(Some(inverse));
            }
            Change::Trash(_) if redo => {
                // A new Trash operation gets a different payload and record.
                // Reuse neither the old Trash key nor an unverified replacement.
                self.pins.verify(&self.original, &self.original)?;
                trash::move_to_trash(&self.original)?;
                let inverse = Self::trashed(&self.original, self.pins.clone(), Change::Trash);
                let recorded = inverse.is_some();
                committed(inverse.map(Arc::new));
                if !recorded {
                    return Err(io::Error::other(
                        "Moved to Trash but could not verify the new record. Use Restore in Trash.",
                    ));
                }
            }
            Change::Trash(item) => {
                self.pins.verify(&self.original, &item.payload)?;
                item.undo(&fd_path(parent).join(name), || {
                    committed(Some(self.clone()))
                })?;
            }
        }
        Ok(())
    }

    fn trash_receipt(original: &Path, pins: &Pins) -> Option<TrashItem> {
        // GIO does not return the generated Trash key. Follow the original
        // descriptor to distinguish entries with duplicate basenames.
        let payload = fs::read_link(fd_path(&pins.item)).ok()?;
        if payload == original {
            return None;
        }
        pins.verify(original, &payload).ok()?;
        TrashItem::from_payload(original.into(), payload).ok()
    }

    fn trashed(original: &Path, pins: Pins, change: fn(TrashItem) -> Change) -> Option<Self> {
        let item = Self::trash_receipt(original, &pins)?;
        Some(Self {
            original: original.into(),
            pins,
            change: change(item),
        })
    }
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Batch {
    // Share the original descriptors with the retry receipt without opening
    // the paths again or pinning another pair of descriptors per item.
    items: VecDeque<Arc<Item>>,
    // Each key lives only as long as its owning entries. Count parents
    // incrementally so enforcing the descriptor budget is constant time.
    parents: HashMap<RawFd, usize>,
    pub(crate) retry: bool,
    redo: bool,
    omitted: usize,
}

impl Batch {
    fn remember(&mut self, mut item: Item) {
        // Interleaved moves may revisit an earlier folder. Search at most
        // MAX_ITEMS paths, then verify just the most recent matching pin
        // in case the directory was replaced mid-batch.
        let parent = item.original.parent();
        if let Some(last) = self
            .items
            .iter()
            .rfind(|entry| entry.original.parent() == parent)
            && !Arc::ptr_eq(&last.pins.parent, &item.pins.parent)
            && item
                .pins
                .parent
                .metadata()
                .and_then(|at| same_object(&last.pins.parent, &at))
                .unwrap_or(false)
        {
            item.pins.parent = last.pins.parent.clone();
        }
        self.append(Arc::new(item));
        while self.len() > MAX_ITEMS || self.len() + self.parents.len() > MAX_PINS {
            self.remove(0);
            self.omitted += 1;
        }
    }

    fn append(&mut self, item: Arc<Item>) {
        *self
            .parents
            .entry(item.pins.parent.as_raw_fd())
            .or_default() += 1;
        self.items.push_back(item);
    }

    fn remove(&mut self, index: usize) {
        let item = self.items.remove(index).unwrap();
        let fd = item.pins.parent.as_raw_fd();
        let count = self.parents.get_mut(&fd).unwrap();
        *count -= 1;
        if *count == 0 {
            self.parents.remove(&fd);
        }
    }

    pub fn rename_checked(&mut self, source: &RenameSource, target: PathBuf) -> io::Result<()> {
        let original = &source.path;
        if target.parent() != original.parent() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Same-folder previews already know the expected parent. Reuse the
        // last open directory only after checking that identity. The normal
        // source and live path checks still run before renameat.
        let shared = self
            .items
            .back()
            .filter(|last| last.original.parent() == original.parent())
            .map(|last| &last.pins.parent)
            .filter(|pin| {
                pin.metadata()
                    .is_ok_and(|meta| (meta.dev(), meta.ino()) == source.parent)
            });
        let pins = match shared {
            Some(folder) => Pins::open_with_parent(original, folder.clone())?,
            None => Pins::open(original)?,
        };
        let mut before = None;
        track_move(original, &target, || {
            source.check()?;
            before = Some(pins.verified_metadata(original, original)?);
            Ok(renameat_with(
                pins.parent.as_ref(),
                original.file_name().ok_or(io::ErrorKind::InvalidInput)?,
                pins.parent.as_ref(),
                target.file_name().ok_or(io::ErrorKind::InvalidInput)?,
                RenameFlags::NOREPLACE,
            )?)
        })?;
        self.record_rename(original, target, pins, before)
    }

    fn record_rename(
        &mut self,
        original: &Path,
        target: PathBuf,
        pins: Pins,
        before: Option<fs::Metadata>,
    ) -> io::Result<()> {
        let after = pins.verified_metadata(original, &target).map_err(|error| {
            io::Error::other(format!(
                "Rename outcome uncertain. Check both {original:?} and {target:?}. {error}"
            ))
        })?;
        self.remember(Item {
            original: original.into(),
            pins,
            change: Change::rename(target, before, &after),
        });
        Ok(())
    }

    pub fn rename(original: PathBuf, target: PathBuf) -> io::Result<Self> {
        if original.parent() != target.parent() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // A filesystem operation can still succeed if recording identity
        // fails. In that case do not advertise an unsafe Undo.
        let pins = Pins::open(&original).ok();
        let mut before = None;
        track_move(&original, &target, || {
            if let Some(pins) = &pins {
                before = Some(pins.verified_metadata(&original, &original)?);
            }
            Ok(renameat_with(
                CWD,
                &original,
                CWD,
                &target,
                RenameFlags::NOREPLACE,
            )?)
        })?;
        let mut batch = Self::default();
        if let Some(pins) = pins
            && let Ok(after) = pins.verified_metadata(&original, &target)
        {
            batch.remember(Item {
                original,
                pins,
                change: Change::rename(target, before, &after),
            });
        }
        Ok(batch)
    }

    pub fn trash(&mut self, original: &Path, review: &mut trash::review::Review) -> io::Result<()> {
        // Consume a review entry even when opening failed. Otherwise a later
        // selection would be checked against the wrong identity.
        let pins = Pins::open(original);
        review.verify_next(original)?;
        let pins = pins?;
        pins.verify(original, original)?;
        trash::move_to_trash(original)?;
        if let Some(receipt) = Item::trashed(original, pins, Change::Trash) {
            self.remember(receipt);
        } else {
            self.omitted += 1;
        }
        Ok(())
    }

    pub fn moved(
        &mut self,
        original: &Path,
        current: PathBuf,
        parent: File,
        destination: &Arc<File>,
        item: File,
    ) {
        let pins = Pins::new(item, parent);
        self.remember(Item {
            original: original.into(),
            pins,
            change: Change::Move {
                current,
                destination: destination.clone(),
            },
        });
    }

    pub fn omit(&mut self) {
        self.omitted += 1;
    }

    pub fn omitted(&self) -> usize {
        self.omitted
    }

    pub fn is_redo(&self) -> bool {
        self.redo
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn title(&self) -> &'static str {
        if self.retry {
            return if self.redo {
                "Retry Redo"
            } else {
                "Retry Undo"
            };
        }
        match (&self.items[0].change, self.redo) {
            (Change::Permissions(_), false) => "Undo Permissions",
            (Change::Permissions(_), true) => "Redo Permissions",
            (Change::Copy(_), _) => "Undo Copy",
            (Change::RestoreCopy(_), _) => "Redo Copy",
            (Change::NewFolder, _) => "Undo New Folder",
            (Change::RestoreNewFolder(_), _) => "Redo New Folder",
            (Change::Rename { .. }, false) => "Undo Rename",
            (Change::Move { .. }, false) => "Undo Move",
            (Change::Trash(_), false) => "Undo Move to Trash",
            (Change::Rename { .. }, true) => "Redo Rename",
            (Change::Move { .. }, true) => "Redo Move",
            (Change::Trash(_), true) => "Redo Move to Trash",
        }
    }

    pub fn details(&self) -> String {
        // Escape control characters and invalid bytes so one filename cannot
        // masquerade as a second operation in the confirmation dialog.
        self.items
            .iter()
            .rev()
            .map(|item| {
                let original = &item.original;
                match &item.change {
                    Change::Permissions(change) => change.describe(original),
                    Change::Copy(_) => format!("Move the unchanged copy {original:?} to Trash"),
                    Change::RestoreCopy(_) => format!("Restore the copy {original:?} from Trash"),
                    Change::NewFolder => format!("Move the empty folder {original:?} to Trash"),
                    Change::RestoreNewFolder(_) => {
                        format!("Restore the empty folder {original:?} from Trash")
                    }
                    Change::Rename { current, .. } | Change::Move { current, .. } => {
                        let verb = if matches!(item.change, Change::Rename { .. }) {
                            "Rename"
                        } else {
                            "Move"
                        };
                        let (from, to) = if self.redo {
                            (original, current)
                        } else {
                            (current, original)
                        };
                        format!("{verb} {from:?} to {to:?}")
                    }
                    Change::Trash(_) if self.redo => format!("Move {original:?} to Trash"),
                    Change::Trash(_) => format!("Restore {original:?}"),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn reverse(
        &self,
        index: usize,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> (PathBuf, io::Result<()>) {
        let item = &self.items[index];
        let mut applied = false;
        let result = item
            .apply(self.redo, |inverse| {
                applied = true;
                committed(inverse);
            })
            .map_err(|error| {
                if applied {
                    return error;
                }
                let recovery = match (&item.change, self.redo) {
                    (Change::Permissions(_), _) => "Reopen Properties to check the current permissions before retrying.",
                    (Change::Copy(_), _) => "Check the copy and its folder. Only unchanged copies can be moved to Trash.",
                    (Change::RestoreCopy(_), _) => "Check the copy in Trash and free the destination name before retrying Redo.",
                    (Change::NewFolder, _) => {
                        "Only an empty original folder can be moved to Trash. Check it before retrying."
                    }
                    (Change::RestoreNewFolder(_), _) => {
                        "Check the original name and the empty folder in Trash, then choose Retry Redo."
                    }
                    (Change::Trash(_), false) => {
                        "Free the original name and choose Retry Undo, or use Restore in Trash."
                    }
                    (_, false) => {
                        "If the original name is occupied, free it with F2, then choose Retry Undo."
                    }
                    (_, true) => "Check the source and destination, then choose Retry Redo.",
                };
                let action = if self.redo { "redo" } else { "undo" };
                io::Error::new(
                    error.kind(),
                    format!("Could not {action} this item. {error}. {recovery}"),
                )
            });
        (item.original.clone(), result)
    }
}

#[cfg(test)]
mod tests;

mod ui;
pub(crate) use ui::{button, install, redo_button};

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod capacity_tests;
