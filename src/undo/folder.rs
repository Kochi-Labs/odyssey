//! New Folder publishes an already-pinned directory. Undo is a normal Trash
//! operation with additional checks that the folder is still empty. Redo
//! restores that specific Trash record, preserving permissions and identity.
use super::*;
use crate::job_copy::PrivateStage;

impl Batch {
    pub(crate) fn create_folder(folder: &Path, name: &Path) -> io::Result<Self> {
        Self::create_folder_with(folder, name, publish_folder)
    }

    fn create_folder_with(
        folder: &Path,
        name: &Path,
        publish: impl FnOnce(&Path, &File, &Path) -> io::Result<File>,
    ) -> io::Result<Self> {
        if name.file_name() != Some(name.as_os_str()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let original = folder.join(name);
        let parent = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(folder)?;

        let item = match publish(folder, &parent, name) {
            Ok(item) => item,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) => {
                // Some mounts lack private staging or no-replace rename.
                // mkdir is exclusive, but opening an item *after* creation
                // could pin a replacement. Offer no Undo in this fallback.
                check_parent(folder, &parent)?;
                rustix::fs::mkdirat(&parent, name, rustix::fs::Mode::from_raw_mode(0o777))?;
                check_parent(folder, &parent).map_err(|e| io::Error::other(format!(
                    "Folder created but its parent changed. Check {original:?} before continuing. {e}"
                )))?;
                return Ok(Self {
                    omitted: 1,
                    ..Self::default()
                });
            }
        };
        let pins = Pins { item, parent };
        pins.verify(&original, &original).map_err(|e| {
            io::Error::other(format!(
                "Folder creation outcome uncertain. Check {original:?} before continuing. {e}"
            ))
        })?;
        let mut batch = Self::default();
        batch.remember(Item {
            original,
            pins,
            change: Change::NewFolder,
        });
        Ok(batch)
    }
}

fn check_parent(folder: &Path, parent: &File) -> io::Result<()> {
    if !same_object(parent, fs::metadata(folder)?)? {
        return Err(io::Error::other(
            "The parent folder changed. Reopen it and try again.",
        ));
    }
    Ok(())
}

fn publish_folder(folder: &Path, parent: &File, name: &Path) -> io::Result<File> {
    let stage = PrivateStage::new(parent, ".odyssey-new-")?;
    let candidate = fd_path(&stage.dir).join("folder");
    // Only the outer stage is private. Use ordinary mkdir permissions and
    // the process umask for the folder the user actually receives.
    fs::create_dir(&candidate)?;
    let result = (|| {
        let item = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&candidate)?;
        check_parent(folder, parent)?;
        renameat_with(&stage.dir, "folder", parent, name, RenameFlags::NOREPLACE)?;
        Ok(item)
    })();
    if result.is_err() {
        // Never recursively clean a directory that another process filled.
        let _ = fs::remove_dir(&candidate);
    }
    result
}

impl Item {
    fn check_empty(&self) -> io::Result<()> {
        if fs::read_dir(fd_path(&self.pins.item))?
            .next()
            .transpose()?
            .is_some()
        {
            return Err(io::Error::other("The folder is no longer empty"));
        }
        Ok(())
    }

    pub(super) fn undo_folder(&self, committed: impl FnOnce(Option<Arc<Item>>)) -> io::Result<()> {
        let pins = self.pins.duplicate()?;
        self.check_empty()?;
        self.pins.verify(&self.original, &self.original)?;
        trash::move_to_trash(&self.original)?;
        let Some(inverse) = Self::trashed(&self.original, pins, Change::RestoreNewFolder) else {
            committed(None);
            return Err(io::Error::other(
                "The move to Trash could not be verified. Check both the original folder and Trash.",
            ));
        };
        // GIO does not support an atomic move-if-empty. If a writer added
        // a child during the move, try to return the folder without replacing
        // anything. Keep the original receipt retryable after a safe rollback.
        if let Err(error) = inverse.check_empty() {
            let Change::RestoreNewFolder(item) = &inverse.change else {
                unreachable!()
            };
            let mut restored = false;
            let result = inverse.restore_folder(item, || restored = true);
            if !restored {
                committed(None);
                return Err(io::Error::other(
                    "The folder changed during Undo and could not be returned. Review it in Trash and use Restore.",
                ));
            }
            result?;
            return Err(error);
        }
        committed(Some(Arc::new(inverse)));
        Ok(())
    }

    fn restore_folder(&self, item: &TrashItem, committed: impl FnOnce()) -> io::Result<()> {
        self.pins.verify(&self.original, &item.payload)?;
        let path = fd_path(&self.pins.parent).join(self.original.file_name().unwrap());
        item.undo(&path, committed)
    }

    pub(super) fn redo_folder(
        &self,
        item: &TrashItem,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> io::Result<()> {
        let pins = self.pins.duplicate()?;
        self.check_empty()?;
        self.restore_folder(item, || {
            committed(Some(Arc::new(Self {
                pins,
                original: self.original.clone(),
                change: Change::NewFolder,
            })));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_folder_fallback_is_exclusive_and_reports_missing_undo() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        fs::create_dir(&parent).unwrap();
        let name = Path::new("Folder");
        let create = || {
            Batch::create_folder_with(&parent, name, |_, _, _| {
                Err(io::ErrorKind::Unsupported.into())
            })
        };
        let batch = create().unwrap();
        assert_eq!((batch.len(), batch.omitted()), (0, 1));
        let child = parent.join(name).join("existing");
        fs::write(&child, "keep").unwrap();
        assert_eq!(create().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(child).unwrap(), b"keep");

        let moved = root.path().join("moved");
        let name = Path::new("other");
        let stale = Batch::create_folder_with(&parent, name, |_, _, _| {
            fs::rename(&parent, &moved)?;
            fs::create_dir(&parent)?;
            Err(io::ErrorKind::Unsupported.into())
        });
        assert!(stale.is_err());
        assert!(!parent.join(name).exists() && !moved.join(name).exists());
    }
}
