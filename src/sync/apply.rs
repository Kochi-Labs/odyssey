//! Apply just the reviewed versions. New names must never replace existing
//! files. Commit each file separately and never degrade Trash to deletion.
use super::*;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use scan::{boundary, changed, entry, identity, info, lookup};

struct EmptyStage(PathBuf);
impl Drop for EmptyStage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}
fn publish(from: &gio::File, to: &gio::File) -> Result<()> {
    if from.is_native() && to.is_native() {
        renameat_with(
            CWD,
            from.path().ok_or_else(changed)?,
            CWD,
            to.path().ok_or_else(changed)?,
            RenameFlags::NOREPLACE,
        )?;
        return Ok(());
    }
    from.move_(
        to,
        gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE | gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
        None,
    )
    .map_err(io::Error::other)
}
fn swap(a: &gio::File, b: &gio::File) -> Result<()> {
    renameat_with(
        CWD,
        a.path().ok_or_else(changed)?,
        CWD,
        b.path().ok_or_else(changed)?,
        RenameFlags::EXCHANGE,
    )?;
    Ok(())
}
pub(super) fn staged_backup(
    stage: &gio::File,
    target: &gio::File,
    old: &Entry,
    staged: &Entry,
    cancel: &gio::Cancellable,
) -> Result<Entry> {
    // A cancelled request cannot interrupt the check of the displaced file
    // or a rollback. Once published, verifying the new file is cancellable.
    let c = gio::Cancellable::new();
    let backup = if stage.is_native() {
        swap(stage, target)?;
        stage.clone()
    } else {
        let backup = stage
            .parent()
            .ok_or_else(changed)?
            .child(format!(".odyssey-backup-{}", glib::uuid_string_random()));
        publish(target, &backup)?;
        backup
    };
    let retained = |error: io::Error| {
        io::Error::other(format!(
            "Check both versions. Backup location: {}. {error}",
            backup.parse_name()
        ))
    };
    let verified = info(&backup, &c)
        .and_then(|m| entry(&backup, &m, None, &c))
        .is_ok_and(|e| e.content == old.content && (!backup.is_native() || e.id == old.id));
    if !verified {
        if backup.is_native() {
            swap(stage, target).map_err(retained)?
        } else {
            publish(&backup, target).map_err(retained)?
        }
        return Err(changed());
    }
    if !backup.is_native()
        && let Err(error) = publish(stage, target)
    {
        publish(&backup, target).map_err(retained)?;
        return Err(error);
    }
    // Reuse the final read of the destination. If the new file cannot be
    // verified, leave both names in place rather than touching a racing edit.
    let now = info(target, cancel)
        .and_then(|m| entry(target, &m, None, cancel))
        .map_err(retained)?;
    if now.content != staged.content || (target.is_native() && now.id != staged.id) {
        return Err(retained(changed()));
    }
    // Publication already succeeded. Keep the previous version if the
    // destination (especially a server) does not implement Trash.
    backup.trash(gio::Cancellable::NONE).map_err(|e| {
        io::Error::other(format!(
            "Updated file. Previous version kept at {} because Trash was unavailable: {e}",
            backup.parse_name()
        ))
    })?;
    Ok(now)
}
impl Plan {
    fn reviewed(&self, side: usize, path: &Path, c: &gio::Cancellable) -> Result<gio::File> {
        c.set_error_if_cancelled().map_err(io::Error::other)?;
        let root = &self.roots[side];
        let tree = &self.trees[side];
        let parent = path.parent().ok_or_else(changed)?;
        boundary(root, parent)?;
        for part in parent.ancestors() {
            let dir = if part.as_os_str().is_empty() {
                root.clone()
            } else {
                root.resolve_relative_path(part)
            };
            let meta = info(&dir, c)?;
            if meta.file_type() != gio::FileType::Directory
                || meta.boolean("standard::is-symlink")
                || identity(&dir, &meta)?.0 != tree.get(part).ok_or_else(changed)?.id
            {
                return Err(changed());
            }
        }
        let f = root.resolve_relative_path(path);
        match (lookup(&f, c)?, tree.get(path)) {
            (None, None) => (),
            (Some(m), Some(old)) => {
                boundary(root, path)?;
                if m.boolean("standard::is-symlink") {
                    return Err(changed());
                }
                // Locally the reviewed identity, mtime, ctime and size were
                // already hashed at scan. Avoid rereading the entire payload
                // on both sides of every copy. Remote stamps may be coarse.
                if f.is_native() && old.content != "D" && identity(&f, &m)?.1 == old.stamp {
                    return Ok(f);
                }
                let current = entry(&f, &m, None, c)?;
                if current.content != old.content
                    || current.id != old.id
                    || (current.content != "D" && current.stamp != old.stamp)
                {
                    return Err(changed());
                }
            }
            _ => return Err(changed()),
        }
        Ok(f)
    }

    fn copy(&mut self, side: usize, path: &Path, c: &gio::Cancellable) -> Result<()> {
        let src = self.reviewed(side, path, c)?;
        let dst = self.reviewed(1 - side, path, c)?;
        let original = &self.trees[side][path];
        let prior = self.trees[1 - side].get(path);
        let now = if original.content == "D" {
            if prior.is_some() {
                return Err(changed());
            }
            if dst.is_native() {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(dst.path().ok_or_else(changed)?)?;
            } else {
                dst.make_directory(Some(c)).map_err(io::Error::other)?;
            }
            entry(&dst, &info(&dst, c)?, None, c)?
        } else {
            let parent = dst.parent().ok_or_else(changed)?;
            let stage = parent.child(format!(".odyssey-sync-{}", glib::uuid_string_random()));
            // A private sibling directory keeps a replaced local version's
            // original basename in Trash. Only ever retire an empty directory.
            let _private;
            let stage = if dst.is_native() && prior.is_some() {
                use std::os::unix::fs::DirBuilderExt;
                let dir = stage.path().ok_or_else(changed)?;
                std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
                _private = EmptyStage(dir);
                stage.child(path.file_name().ok_or_else(changed)?)
            } else {
                stage
            };
            let mode = if dst.is_native() {
                use std::os::unix::fs::MetadataExt;
                if let Some(path) = dst.path()
                    && prior.is_some()
                {
                    let meta = std::fs::symlink_metadata(path)?;
                    if meta.nlink() != 1 {
                        return Err(io::Error::other(
                            "Cannot replace a hard-linked destination.",
                        ));
                    }
                    Some(meta.mode() & 0o777)
                } else {
                    None
                }
            } else {
                None
            };
            src.copy(&stage, gio::FileCopyFlags::NOFOLLOW_SYMLINKS, Some(c), None)
                .map_err(io::Error::other)?;
            if let Some(mode) = mode {
                stage
                    .set_attribute_uint32("unix::mode", mode, scan::FLAGS, Some(c))
                    .map_err(io::Error::other)?;
            }
            let staged = entry(&stage, &info(&stage, c)?, None, c)?;
            let check = (|| {
                if staged.content != original.content {
                    return Err(changed());
                }
                self.reviewed(side, path, c)?;
                self.reviewed(1 - side, path, c)?;
                let stage_info = info(&stage, c)?;
                let changed_stage = if stage.is_native() {
                    identity(&stage, &stage_info)?.1 != staged.stamp
                } else {
                    entry(&stage, &stage_info, None, c)? != staged
                };
                if changed_stage {
                    return Err(changed());
                }
                Ok(())
            })();
            if let Err(e) = check {
                let fresh = gio::Cancellable::new();
                if info(&stage, &fresh)
                    .and_then(|m| entry(&stage, &m, None, &fresh))
                    .as_ref()
                    .ok()
                    == Some(&staged)
                {
                    let _ = stage.delete(Some(&fresh));
                }
                return Err(e);
            }
            if let Some(old) = prior {
                staged_backup(&stage, &dst, old, &staged, c)?
            } else {
                publish(&stage, &dst)?;
                entry(&dst, &info(&dst, c)?, None, c)?
            }
        };
        if now.content != original.content {
            return Err(changed());
        }
        self.trees[1 - side].insert(path.to_owned(), now);
        Ok(())
    }
    fn trash(&mut self, side: usize, path: &Path, c: &gio::Cancellable) -> Result<bool> {
        // A deletion is only allowed while the other side is still absent.
        // For whole missing trees, locate the first absent ancestor.
        let missing = path
            .ancestors()
            .take_while(|p| !self.trees[1 - side].contains_key(*p))
            .last()
            .ok_or_else(changed)?;
        self.reviewed(1 - side, missing, c)?;
        let f = self.reviewed(side, path, c)?;
        if self.trees[side][path].content == "D" {
            let list = f
                .enumerate_children("standard::name", scan::FLAGS, Some(c))
                .map_err(io::Error::other)?;
            if list.next_file(Some(c)).map_err(io::Error::other)?.is_some() {
                return Ok(false);
            }
        }
        f.trash(Some(c)).map_err(io::Error::other)?;
        self.trees[side].remove(path);
        Ok(true)
    }
    pub fn apply(mut self, c: &gio::Cancellable) -> Result<usize> {
        let changes = std::mem::take(&mut self.changes);
        let mut count = 0;
        let mut created = BTreeSet::new();
        let mut writing = false;
        for change in &changes {
            if let Action::Copy(side) = change.action {
                let parent = change.path.parent().ok_or_else(changed)?;
                if !self.trees[1 - side].contains_key(parent) && !created.contains(&(side, parent))
                {
                    return Err(io::Error::other(
                        "Select the missing parent folder before copying its contents.",
                    ));
                }
                created.insert((side, change.path.as_path()));
            }
            writing |= matches!(change.action, Action::Copy(_) | Action::Trash(_));
        }
        if writing {
            self.history.begin()?
        }
        // Keep the stop marker if a skipped choice would be silently applied
        // by the next automatic pass. Unrelated copies can still proceed.
        let mut unresolved = self.interrupted
            && changes.iter().any(|change| {
                matches!(change.action, Action::Conflict | Action::Skip) && change.would_replay
            });
        let result = (|| -> Result<()> {
            // Parent folders first on creation, empty folders last on deletion.
            for change in &changes {
                if let Action::Copy(side) = change.action {
                    self.copy(side, &change.path, c)
                        .map_err(|e| change.with_path(e))?;
                    self.recent.record(change);
                    count += 1;
                }
            }
            for change in changes.iter().rev() {
                if let Action::Trash(side) = change.action {
                    if self
                        .trash(side, &change.path, c)
                        .map_err(|e| change.with_path(e))?
                    {
                        self.recent.record(change);
                        count += 1;
                    } else {
                        unresolved |= self.interrupted;
                    }
                }
            }
            c.set_error_if_cancelled().map_err(io::Error::other)?;
            self.history.save(&self.trees)
        })();
        // Persist once per batch, including partial success. Never hide a
        // backend error (which can include the location of a retained backup).
        if count != 0 {
            result.and(self.history.save_recent(&self.recent))?;
        } else {
            result?;
        }
        if (writing || self.interrupted) && !unresolved {
            self.history.finish()?
        }
        Ok(count)
    }
}
