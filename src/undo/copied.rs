//! A queued copy owns only its published regular file. Undo moves it to
//! Trash. Redo restores that exact payload and never reads the source again.
use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Version {
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
    owner: (u32, u32),
}

fn changed() -> io::Error {
    io::Error::other("The copied file has changed.")
}

impl Version {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            bytes: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
            owner: (meta.uid(), meta.gid()),
        }
    }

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
            || !same_object(&pins.parent, fs::metadata(original.parent().unwrap())?)?
        {
            return Err(changed());
        }
        let current = Self::from(&meta);
        if !same_object(&pins.item, meta)? {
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
            if !same_object(&pins.item, meta).ok()? {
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
