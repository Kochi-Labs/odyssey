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
const MAX_ITEMS: usize = 64;

#[derive(Default)]
pub(crate) struct History {
    actions: VecDeque<Arc<Batch>>,
    items: usize,
}

impl History {
    pub fn push(&mut self, batch: Batch) {
        if batch.items.is_empty() {
            return;
        }
        self.items += batch.items.len();
        self.actions.push_back(Arc::new(batch));
        while self.actions.len() > MAX_BATCHES || self.items > MAX_ITEMS {
            self.items -= self.actions.pop_front().unwrap().items.len();
        }
    }

    pub fn latest(&self) -> Option<&Arc<Batch>> {
        self.actions.back()
    }

    pub fn pop(&mut self) {
        self.items -= self.actions.pop_back().unwrap().items.len();
    }
}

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
    Rename(PathBuf),
    Trash(TrashItem),
}

#[derive(Debug)]
struct Item {
    original: PathBuf,
    pins: Pins,
    change: Change,
}

impl Item {
    fn reverse(&self) -> io::Result<()> {
        let name = self.original.file_name().unwrap();
        let parent = &self.pins.parent;
        match &self.change {
            Change::Rename(current) => {
                self.pins.verify(&self.original, current)?;
                renameat_with(
                    parent,
                    current.file_name().unwrap(),
                    parent,
                    name,
                    RenameFlags::NOREPLACE,
                )?;
            }
            Change::Trash(item) => {
                self.pins.verify(&self.original, &item.payload)?;
                item.undo(&fd_path(parent).join(name))?;
            }
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
pub(crate) struct Batch {
    items: VecDeque<Item>,
}

impl Batch {
    fn remember(&mut self, item: Item) {
        if self.items.len() == MAX_ITEMS {
            self.items.pop_front();
        }
        self.items.push_back(item);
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
        // A filesystem operation can still succeed if recording identity
        // fails. In that case do not advertise an unsafe Undo.
        let pins = Pins::open(&original).ok();
        renameat_with(CWD, &original, CWD, &target, RenameFlags::NOREPLACE)?;
        let mut batch = Self::default();
        if let Some(pins) = pins
            && pins.verify(&original, &target).is_ok()
        {
            batch.items.push_back(Item {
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
        // Follow the open descriptor across the move. GIO does not return
        // the generated Trash key and several entries can share a basename.
        if let Some(pins) = pins
            && let Ok(payload) = fs::read_link(fd_path(&pins.item))
            && payload != original
            && pins.verify(original, &payload).is_ok()
            && let Ok(item) = TrashItem::from_payload(original.into(), payload)
        {
            self.remember(Item {
                original: original.into(),
                pins,
                change: Change::Trash(item),
            });
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn title(&self) -> &'static str {
        match self.items[0].change {
            Change::Rename(_) => "Undo Rename",
            Change::Trash(_) => "Undo Move to Trash",
        }
    }

    pub fn details(&self) -> String {
        use gtk::{gio, prelude::*};
        let display = |path: &Path| gio::File::for_path(path).parse_name();
        self.items
            .iter()
            .map(|item| match &item.change {
                Change::Rename(current) => {
                    format!("Rename {} to {}", display(current), display(&item.original))
                }
                Change::Trash(_) => format!("Restore {}", display(&item.original)),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn reverse(&self, index: usize) -> (PathBuf, io::Result<()>) {
        let item = &self.items[index];
        let result = item.reverse().map_err(|error| {
            let recovery = match item.change {
                Change::Rename(_) => "Locate the original item and use F2 to choose a free name.",
                Change::Trash(_) => "Check Places → Trash and use Restore to choose a free name.",
            };
            io::Error::new(
                error.kind(),
                format!("Could not undo this item. {error}. {recovery}"),
            )
        });
        (item.original.clone(), result)
    }
}

#[cfg(test)]
mod tests;

mod ui;
pub(crate) use ui::button;
