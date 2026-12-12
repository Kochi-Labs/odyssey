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
            if self.items.len() == MAX_ITEMS {
                self.items.pop_front();
            }
            self.items.push_back(Item {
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
