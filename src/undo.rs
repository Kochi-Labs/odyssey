//! A short, process-local history of operations we can safely reverse.
use std::{
    collections::VecDeque,
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};

use rustix::fs::{CWD, RenameFlags, renameat_with};

use crate::trash::{self, TrashItem};

const MAX_BATCHES: usize = 16;
pub(crate) const MAX_ITEMS: usize = 64;

mod folder;
mod history;
pub(crate) use history::History;

// O_PATH keeps the inode allocated even if the user deletes the item and
// creates another with the same name. Never follow the final symlink.
#[derive(Debug)]
struct Pins {
    item: File,
    parent: File,
}

fn same_object(pin: &File, at: fs::Metadata) -> io::Result<bool> {
    let held = pin.metadata()?;
    Ok((held.dev(), held.ino()) == (at.dev(), at.ino()))
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

impl Pins {
    fn duplicate(&self) -> io::Result<Self> {
        Ok(Self {
            item: self.item.try_clone()?,
            parent: self.parent.try_clone()?,
        })
    }

    fn open(path: &Path) -> io::Result<Self> {
        let parent = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let item = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self { item, parent })
    }

    fn verify(&self, original: &Path, current: &Path) -> io::Result<()> {
        if !same_object(&self.parent, fs::metadata(original.parent().unwrap())?)?
            || !same_object(&self.item, fs::symlink_metadata(current)?)?
        {
            return Err(io::Error::other(
                "The item or its original folder has changed",
            ));
        }
        Ok(())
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
    NewFolder,
    RestoreNewFolder(TrashItem),
    Rename(PathBuf),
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
        let parent = &self.pins.parent;
        match &self.change {
            Change::NewFolder => self.undo_folder(committed)?,
            Change::RestoreNewFolder(item) => self.redo_folder(item, committed)?,
            Change::Rename(current) | Change::Move { current, .. } => {
                let other = match &self.change {
                    Change::Move { destination, .. } => {
                        if !same_object(destination, fs::metadata(current.parent().unwrap())?)? {
                            return Err(io::Error::other("The destination folder has changed"));
                        }
                        destination.as_ref()
                    }
                    _ => parent,
                };
                let original = (parent, name);
                let changed = (other, current.file_name().unwrap());
                let (from, to) = if redo {
                    (original, changed)
                } else {
                    (changed, original)
                };
                self.pins
                    .verify(&self.original, &fd_path(from.0).join(from.1))?;
                renameat_with(from.0, from.1, to.0, to.1, RenameFlags::NOREPLACE)?;
                if !fs::symlink_metadata(fd_path(to.0).join(to.1))
                    .is_ok_and(|meta| same_object(&self.pins.item, meta).unwrap_or(false))
                {
                    committed(None);
                    return Err(io::Error::other(format!(
                        "Outcome uncertain. Check both {:?} and {current:?} before continuing.",
                        self.original
                    )));
                }
                committed(Some(self.clone()));
            }
            Change::Trash(_) if redo => {
                // A new Trash operation gets a different payload and record.
                // Reuse neither the old Trash key nor an unverified replacement.
                self.pins.verify(&self.original, &self.original)?;
                let pins = self.pins.duplicate()?;
                trash::move_to_trash(&self.original)?;
                let inverse = Self::trashed(&self.original, pins, Change::Trash);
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

    fn trashed(original: &Path, pins: Pins, change: fn(TrashItem) -> Change) -> Option<Self> {
        // GIO does not return the generated Trash key. Follow the original
        // descriptor to distinguish entries with duplicate basenames.
        let payload = fs::read_link(fd_path(&pins.item)).ok()?;
        if payload == original {
            return None;
        }
        pins.verify(original, &payload).ok()?;
        let item = TrashItem::from_payload(original.into(), payload).ok()?;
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
    pub(crate) retry: bool,
    redo: bool,
    omitted: usize,
}

impl Batch {
    fn remember(&mut self, item: Item) {
        if self.items.len() == MAX_ITEMS {
            self.items.pop_front();
            self.omitted += 1;
        }
        self.items.push_back(Arc::new(item));
    }

    pub fn rename_checked(&mut self, source: &RenameSource, target: PathBuf) -> io::Result<()> {
        let original = &source.path;
        if target.parent() != original.parent() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let pins = Pins::open(original)?;
        source.check()?;
        pins.verify(original, original)?;
        renameat_with(
            &pins.parent,
            original.file_name().ok_or(io::ErrorKind::InvalidInput)?,
            &pins.parent,
            target.file_name().ok_or(io::ErrorKind::InvalidInput)?,
            RenameFlags::NOREPLACE,
        )?;
        self.record_rename(original, target, pins)
    }

    fn record_rename(&mut self, original: &Path, target: PathBuf, pins: Pins) -> io::Result<()> {
        pins.verify(original, &target).map_err(|error| {
            io::Error::other(format!(
                "Rename outcome uncertain. Check both {original:?} and {target:?}. {error}"
            ))
        })?;
        self.remember(Item {
            original: original.into(),
            pins,
            change: Change::Rename(target),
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
        renameat_with(CWD, &original, CWD, &target, RenameFlags::NOREPLACE)?;
        let mut batch = Self::default();
        if let Some(pins) = pins
            && pins.verify(&original, &target).is_ok()
        {
            batch.remember(Item {
                original,
                pins,
                change: Change::Rename(target),
            });
        }
        Ok(batch)
    }

    pub fn trash(&mut self, original: &Path) -> io::Result<()> {
        let pins = Pins::open(original).ok();
        trash::move_to_trash(original)?;
        if let Some(receipt) = pins.and_then(|pins| Item::trashed(original, pins, Change::Trash)) {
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
        let pins = Pins { parent, item };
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
            (Change::NewFolder, _) => "Undo New Folder",
            (Change::RestoreNewFolder(_), _) => "Redo New Folder",
            (Change::Rename(_), false) => "Undo Rename",
            (Change::Move { .. }, false) => "Undo Move",
            (Change::Trash(_), false) => "Undo Move to Trash",
            (Change::Rename(_), true) => "Redo Rename",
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
                    Change::NewFolder => format!("Move the empty folder {original:?} to Trash"),
                    Change::RestoreNewFolder(_) => {
                        format!("Restore the empty folder {original:?} from Trash")
                    }
                    Change::Rename(current) | Change::Move { current, .. } => {
                        let verb = if matches!(item.change, Change::Rename(_)) {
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
