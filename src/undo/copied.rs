//! A queued copy owns only its published regular file. Undo moves it to
//! Trash. Redo restores that exact payload and never reads the source again.
use super::*;

fn changed() -> io::Error {
    io::Error::other("The copied file has changed.")
}

impl Version {
    // A rename or publication changes ctime. Accept that transition only
    // while verifying a move we just made, then freeze the new version.
    pub(super) fn verify(
        &self,
        pins: &Pins,
        original: &Path,
        path: &Path,
        moved: bool,
    ) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || !same_object(&pins.parent, &fs::metadata(original.parent().unwrap())?)?
        {
            return Err(changed());
        }
        let current = Self::from(&meta);
        if !same_object(&pins.item, &meta)? {
            return Err(changed());
        }
        let mut expected = Self { ..*self };
        if moved {
            expected.changed = current.changed;
        }
        if current != expected {
            return Err(changed());
        }
        Ok(current)
    }
}

impl Batch {
    pub(crate) fn copied(
        &mut self,
        original: PathBuf,
        parent: &Arc<File>,
        output: File,
        staged: Option<fs::Metadata>,
    ) {
        // A descriptor reopened from an anonymous temporary file retains
        // its deleted name after linkat. Pin the published directory entry
        // so its procfs link follows the subsequent move into Trash.
        let receipt = staged.and_then(|meta| {
            let pins = Pins::open_with_parent(&original, parent.clone()).ok()?;
            let version = Version::from(&meta);
            if !same_object(&pins.item, &meta).ok()? {
                return None;
            }
            let version = version.verify(&pins, &original, &original, true).ok()?;
            Some(Item {
                original,
                pins,
                change: Change::Copy(version),
            })
        });
        // Keep the original inode alive through verification, then release
        // the writable descriptor so the copy can be executed.
        drop(output);
        if let Some(item) = receipt {
            self.remember(item);
        } else {
            // Publication already succeeded. Failure to pin is an exclusion,
            // never a retry of the copy or a reason to remove the output.
            self.omit();
        }
    }
}

// Carry the observed ctime change across a rename. Do not relax the copy
// receipt's normal checks or reread files with the history lock held.
#[derive(Debug)]
pub(super) struct RenameVersion {
    before: Version,
    changed: (i64, i64),
}

impl Change {
    pub(super) fn rename(
        current: PathBuf,
        before: Option<fs::Metadata>,
        after: &fs::Metadata,
    ) -> Self {
        let transition = before.and_then(|before| {
            if !before.is_file() || before.nlink() != 1 || after.nlink() != 1 {
                return None;
            }
            let before = Version::from(&before);
            let mut actual = Version::from(after);
            let changed = actual.changed;
            actual.changed = before.changed;
            (before == actual && changed != before.changed)
                .then_some(RenameVersion { before, changed })
        });
        Self::Rename {
            current,
            transition,
        }
    }
}

impl History {
    pub(super) fn advance_copy(&mut self, item: &Item) {
        let Change::Rename {
            transition: Some(rename),
            ..
        } = &item.change
        else {
            return;
        };
        for batch in self.actions.iter_mut().rev() {
            let Some(index) = batch.items.iter().rposition(|receipt| {
                matches!(&receipt.change, Change::Copy(version) if *version == rename.before)
            }) else {
                continue;
            };
            // Replacing the immutable receipt invalidates any old confirmation.
            let copy = &mut Arc::make_mut(batch).items[index];
            *copy = copy.copy_inverse(Change::Copy(Version {
                changed: rename.changed,
                ..rename.before
            }));
            break;
        }
    }
}

impl Item {
    fn copy_inverse(&self, change: Change) -> Arc<Self> {
        Arc::new(Self {
            original: self.original.clone(),
            pins: self.pins.clone(),
            change,
        })
    }

    pub(super) fn undo_copy(
        &self,
        version: &Version,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> io::Result<()> {
        version.verify(&self.pins, &self.original, &self.original, false)?;
        trash::move_to_trash(&self.original)?;
        let Some(item) = Self::trash_receipt(&self.original, &self.pins) else {
            committed(None);
            return Err(io::Error::other(
                "Could not verify the copied file in Trash. Inspect both locations.",
            ));
        };
        match version.verify(&self.pins, &self.original, &item.payload, true) {
            Ok(updated) => {
                committed(Some(
                    self.copy_inverse(Change::RestoreCopy(Box::new((item, updated)))),
                ));
                Ok(())
            }
            Err(_) => {
                // A concurrent writer changed the file during the move.
                // Return it only through the verified, no-replace receipt.
                committed(None);
                self.pins.verify(&self.original, &item.payload)?;
                let path = fd_path(&self.pins.parent).join(self.original.file_name().unwrap());
                let mut restored = false;
                let result = item.undo(&path, || restored = true);
                if !restored {
                    return Err(io::Error::other(
                        "The copy changed during Undo. Check Trash and the destination before restoring.",
                    ));
                }
                result?;
                Err(io::Error::other(
                    "The copy changed during Undo and was returned to its folder.",
                ))
            }
        }
    }

    pub(super) fn redo_copy(
        &self,
        item: &TrashItem,
        version: &Version,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> io::Result<()> {
        version.verify(&self.pins, &self.original, &item.payload, false)?;
        let path = fd_path(&self.pins.parent).join(self.original.file_name().unwrap());
        let mut verified = false;
        item.undo(&path, || {
            let inverse = version
                .verify(&self.pins, &self.original, &self.original, true)
                .map(|updated| self.copy_inverse(Change::Copy(updated)));
            verified = inverse.is_ok();
            committed(inverse.ok());
        })?;
        if !verified {
            return Err(io::Error::other(
                "The copy changed during Redo. Inspect the restored file.",
            ));
        }
        Ok(())
    }
}
