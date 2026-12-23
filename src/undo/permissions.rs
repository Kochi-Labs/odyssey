//! Retain the exact item edited by Properties, even after it loses read access.
//! No pathname is ever reopened for writing. Replay is local and nonrecursive.
use super::*;
use std::os::unix::fs::PermissionsExt;

#[derive(Debug)]
pub(super) struct Permissions {
    identity: (u64, u64),
    expected: Version,
    restore: u32,
    prior_changed: (i64, i64),
}

impl Permissions {
    pub(super) fn describe(&self, path: &Path) -> String {
        let from = self.expected.mode & 0o777;
        let to = self.restore;
        let notice = if to & !from != 0 {
            " This grants additional access."
        } else {
            ""
        };
        format!("Change permissions on {path:?} from {from:03o} to {to:03o}.{notice}")
    }

    // chmod advances ctime. Only accept that transition across our own
    // verified write. A later external edit invalidates this receipt.
    fn inverse(&self, pins: &Pins, path: &Path) -> io::Result<Self> {
        let actual = snapshot(pins, path)?;
        let expected = Version {
            mode: (self.expected.mode & !0o777) | self.restore,
            changed: actual.changed,
            ..self.expected
        };
        if actual != expected {
            return Err(changed());
        }
        Ok(Self {
            identity: self.identity,
            expected: actual,
            restore: self.expected.mode & 0o777,
            prior_changed: self.expected.changed,
        })
    }
}

fn changed() -> io::Error {
    io::Error::other("The item or its permissions changed")
}

fn snapshot(pins: &Pins, path: &Path) -> io::Result<Version> {
    pins.verify(path, path)?;
    let metadata = pins.item.metadata()?;
    if !(metadata.is_dir() || metadata.is_file() && metadata.nlink() == 1)
        || metadata.mode() & 0o7000 != 0
    {
        return Err(changed());
    }
    Ok(Version::from(&metadata))
}

pub(crate) struct PermissionEdit {
    pins: Pins,
    change: Permissions,
}

impl PermissionEdit {
    // Receipt preparation is optional. Failure must not prevent a user
    // from changing permissions in Properties.
    pub(crate) fn prepare(path: &Path, file: &File, before: u32, after: u32) -> Option<Self> {
        if before == after
            || before > 0o777
            || after > 0o777
            || !crate::local_recovery::supported(file)
        {
            return None;
        }
        let pins = Pins::new(file.try_clone().ok()?, Pins::open_parent(path).ok()?);
        let meta = pins.item.metadata().ok()?;
        let expected = snapshot(&pins, path).ok()?;
        (expected.mode & 0o777 == before).then_some(Self {
            pins,
            change: Permissions {
                identity: (meta.dev(), meta.ino()),
                prior_changed: expected.changed,
                expected,
                restore: after,
            },
        })
    }

    pub(crate) fn finish(self, path: &Path) -> Option<Batch> {
        let inverse = self.change.inverse(&self.pins, path).ok()?;
        let mut batch = Batch::default();
        batch.remember(Item {
            original: path.to_owned(),
            pins: self.pins,
            change: Change::Permissions(inverse),
        });
        Some(batch)
    }
}

impl Batch {
    // When two consecutive edits affected the same item, reversing the
    // second restores the first mode with a new ctime. Update that one
    // receipt only if its entire version matched before the second edit.
    // Replacing the receipt also invalidates outstanding confirmations.
    pub(super) fn advance_permissions(batch: &mut Arc<Self>, original: &Item, inverse: &Item) {
        let Some(previous) = batch.items.back() else {
            return;
        };
        let (Change::Permissions(earlier), Change::Permissions(edit), Change::Permissions(saved)) =
            (&previous.change, &original.change, &inverse.change)
        else {
            return;
        };
        let prior = Version {
            changed: edit.prior_changed,
            ..saved.expected
        };
        if previous.original != original.original
            || earlier.identity != edit.identity
            || earlier.expected != prior
        {
            return;
        }
        let updated = Item {
            original: previous.original.clone(),
            pins: previous.pins.clone(),
            change: Change::Permissions(Permissions {
                expected: Version { ..saved.expected },
                ..*earlier
            }),
        };
        *Arc::make_mut(batch).items.back_mut().unwrap() = Arc::new(updated);
    }
}

impl Item {
    pub(super) fn apply_permissions(
        &self,
        change: &Permissions,
        committed: impl FnOnce(Option<Arc<Item>>),
    ) -> io::Result<()> {
        if snapshot(&self.pins, &self.original)? != change.expected {
            return Err(changed());
        }
        let result = fs::set_permissions(
            fd_path(&self.pins.item),
            fs::Permissions::from_mode(change.restore),
        );
        if let Err(error) = result {
            if snapshot(&self.pins, &self.original).is_ok_and(|current| current == change.expected)
            {
                return Err(error);
            }
        } else if let Ok(inverse) = change.inverse(&self.pins, &self.original) {
            committed(Some(Arc::new(Item {
                original: self.original.clone(),
                pins: self.pins.clone(),
                change: Change::Permissions(inverse),
            })));
            return Ok(());
        }
        // An uncertain write is never automatically offered for retry.
        committed(None);
        Err(io::Error::other(
            "Permissions may have changed. Reopen Properties to verify them.",
        ))
    }
}
