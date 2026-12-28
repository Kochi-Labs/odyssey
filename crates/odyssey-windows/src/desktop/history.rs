//! Per-window undo for operations with exact receipts. Never infer an output
//! from its filename when the Windows Shell can merge, replace or auto-rename.
use super::*;
use crate::operations::{Identity, identity};
use std::{
    fs::File,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
};
use windows::Win32::Storage::FileSystem::*;

#[derive(Clone)]
pub(super) enum Entry {
    Trash(ops::Undo),
    Move(Relocation),
    Batch(bulk::Batch),
    Created(Output),
    Recover(Output, ops::Undo),
}

pub(super) enum Outcome {
    Committed(Entry, String),
    Reversed(Entry, bool),
}

pub(super) fn committed(entry: Entry, message: String) -> Reply {
    Reply::History(Box::new(Outcome::Committed(entry, message)))
}

fn changed() -> Error {
    Error::new(
        E_FAIL,
        "An item or its location changed. Check both folders before retrying.",
    )
}
fn parent(p: &Path) -> Result<&Path> {
    p.parent()
        .filter(|_| p.is_absolute() && p.file_name().is_some())
        .ok_or_else(changed)
}
fn vacant(p: &Path) -> Result<()> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(Error::new(
            E_FAIL,
            format!("{} already exists. Nothing was replaced.", p.display()),
        )),
    }
}
fn attributes(p: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(p)?;
    if meta.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0 {
        return Err(changed());
    }
    Ok(meta)
}
fn confirm(hwnd: HWND, title: &str, text: String) -> Result<()> {
    if unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    } != IDYES
    {
        return Err(E_ABORT.into());
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Relocation {
    from: PathBuf,
    to: PathBuf,
    item: Identity,
    origin: Identity,
    destination: Identity,
}
impl Relocation {
    fn new(source: &Path, destination: &Path) -> Result<Self> {
        attributes(source)?;
        vacant(destination)?;
        Ok(Self {
            from: source.into(),
            to: destination.into(),
            item: identity(source, false)?,
            origin: identity(parent(source)?, true)?,
            destination: identity(parent(destination)?, true)?,
        })
    }
    fn invert(mut self) -> Self {
        std::mem::swap(&mut self.from, &mut self.to);
        std::mem::swap(&mut self.origin, &mut self.destination);
        self
    }
    fn validate(&self) -> Result<()> {
        if identity(&self.from, false)? != self.item
            || identity(parent(&self.from)?, true)? != self.origin
            || identity(parent(&self.to)?, true)? != self.destination
        {
            return Err(changed());
        }
        attributes(&self.from)?;
        vacant(&self.to)
    }
    fn apply(self) -> Result<Self> {
        let pin = |p: &Path| -> Result<File> {
            Ok(File::options()
                .access_mode(FILE_READ_ATTRIBUTES.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(parent(p)?)?)
        };
        let _src = pin(&self.from)?;
        let _dst = pin(&self.to)?;
        let held = File::options()
            .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&self.from)?;
        if ops::handle_identity(&held)? != self.item {
            return Err(changed());
        }
        self.validate()?;
        let job = journal::Journal::begin(
            "Reviewed move or rename",
            std::slice::from_ref(&self.from),
            Some(&self.to),
        )?;
        if let Err(e) = journal::rename_open(&held, &self.to) {
            let _ = job.finish();
            return Err(e.into());
        }
        let inverse = self.invert();
        inverse.validate()?;
        job.finish()?;
        Ok(inverse)
    }
}

#[derive(Clone)]
pub(super) struct Output {
    path: PathBuf,
    original: Identity,
    folder: Identity,
    // A new directory must stay empty. Undo of a file copy also protects
    // edits to that same file (file ID and timestamps alone are insufficient).
    digest: Option<[u8; 32]>,
}
const MAX_COPY: u64 = 16 * 1024 * 1024;
impl Output {
    fn snapshot(path: &Path) -> Result<Self> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let original = identity(path, false)?;
        let folder = identity(parent(path)?, true)?;
        let meta = attributes(path)?;
        let digest = if meta.is_dir() {
            if fs::read_dir(path)?.next().is_some() {
                return Err(Error::new(
                    E_FAIL,
                    "This folder is no longer empty. Its contents were left in place.",
                ));
            }
            None
        } else {
            if meta.len() > MAX_COPY {
                return Err(changed());
            }
            let file = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(path)?;
            if ops::handle_identity(&file)? != original {
                return Err(changed());
            }
            let mut hash = Sha256::new();
            if io::copy(&mut file.take(MAX_COPY + 1), &mut hash)? != meta.len() {
                return Err(changed());
            }
            Some(hash.finalize().into())
        };
        Ok(Self {
            path: path.into(),
            original,
            folder,
            digest,
        })
    }
    fn validate(&self) -> Result<()> {
        let current = Self::snapshot(&self.path)?;
        if (current.original, current.folder, current.digest)
            != (self.original, self.folder, self.digest)
        {
            return Err(changed());
        }
        Ok(())
    }
}

impl Entry {
    fn reverse(self, hwnd: HWND, redo: bool) -> Result<Reply> {
        let title = if redo { "Review Redo" } else { "Review Undo" };
        let reverse = match self {
            Self::Move(change) => {
                change.validate()?;
                confirm(
                    hwnd,
                    title,
                    format!(
                        "Move or rename this item?\n\n{}\n→ {}",
                        change.from.display(),
                        change.to.display()
                    ),
                )?;
                Self::Move(change.apply()?)
            }
            Self::Batch(batch) => {
                if bulk::review_and_apply(hwnd, &batch)? == 0 {
                    return Ok(Reply::Cancelled);
                }
                Self::Batch(batch.reverse())
            }
            Self::Created(item) => {
                item.validate()?;
                let paths = std::slice::from_ref(&item.path);
                let receipt = actions::tracked_trash(paths, || {
                    ops::trash_checked(hwnd, paths, None, || item.validate())
                })?;
                Self::Recover(item, receipt)
            }
            Self::Recover(item, mut receipt) => {
                confirm(
                    hwnd,
                    title,
                    format!(
                        "Restore the original output from Trash?\n\n{}",
                        item.path.display()
                    ),
                )?;
                let job = journal::Journal::begin("Redo creation or copy", receipt.paths(), None)?;
                ops::undo(hwnd, &mut receipt)?;
                let _ = job.finish();
                Self::Created(item)
            }
            Self::Trash(_) => return Err(changed()),
        };
        Ok(Reply::History(Box::new(Outcome::Reversed(reverse, redo))))
    }
}

impl App {
    pub(super) fn record(&mut self, entry: Entry) {
        self.redo = None;
        self.undo.push(entry);
        if self.undo.len() > 16 {
            self.undo.remove(0);
        }
    }
    pub(super) fn accept_history(&mut self, result: Outcome) -> String {
        match result {
            Outcome::Committed(receipt, text) => {
                self.record(receipt);
                format!("{text} · Ctrl+Z to review")
            }
            Outcome::Reversed(receipt, true) => {
                self.record(receipt);
                "Redone · Ctrl+Z to review".into()
            }
            Outcome::Reversed(receipt, false) => {
                self.undo.pop();
                self.redo = Some(receipt);
                "Undone · Ctrl+Y to redo".into()
            }
        }
    }
    pub(super) fn create_recorded(&mut self, dir: &Path, name: &str) -> Result<PathBuf> {
        if self.pending {
            return Err(Error::new(E_FAIL, "Wait for the current operation."));
        }
        let dest = ops::create_folder(dir, name)?;
        self.redo = None;
        if preview::local(&dest)
            && attributes(&dest).is_ok_and(|m| m.is_dir())
            && let Ok(output) = Output::snapshot(&dest)
            && output.digest.is_none()
        {
            self.record(Entry::Created(output));
        }
        Ok(dest)
    }
    pub(super) fn rename_recorded(&mut self, source: &Path, name: &str) -> Result<PathBuf> {
        if self.pending {
            return Err(Error::new(E_FAIL, "Wait for the current operation."));
        }
        let original = if preview::local(source) {
            identity(source, false).ok()
        } else {
            None
        };
        let dest = ops::rename(source, name)?;
        if dest != source {
            self.redo = None;
            if let Some(id) = original
                && let Ok(inverse) = Relocation::new(&dest, source)
                && id == inverse.item
            {
                self.record(Entry::Move(inverse));
            }
        }
        Ok(dest)
    }
    pub(super) fn undo(&mut self) {
        if self.pending {
            return;
        }
        // Keep an untouched receipt through review/cancellation, but hand
        // potentially large Trash batches to the worker without cloning them.
        let Some(entry) = self.undo.pop() else {
            self.message = "Nothing to undo".into();
            return;
        };
        let Entry::Trash(mut batch) = entry else {
            self.undo.push(entry.clone());
            self.submit("Reviewing Undo…", move |hwnd| entry.reverse(hwnd, false));
            return;
        };
        self.submit("Restoring…", move |hwnd| {
            let job = match journal::Journal::begin("Restore", batch.paths(), None) {
                Ok(job) => job,
                Err(e) => return Ok(Reply::RestoreFailed(batch, e.to_string())),
            };
            Ok(match ops::undo(hwnd, &mut batch) {
                Ok(()) => {
                    let _ = job.finish();
                    Reply::Restored(batch)
                }
                Err(e) => Reply::RestoreFailed(batch, e.to_string()),
            })
        });
    }
    pub(super) fn redo(&mut self) {
        if self.pending {
            return;
        }
        let Some(entry) = self.redo.clone() else {
            self.message = "Nothing to redo".into();
            return;
        };
        let Entry::Trash(batch) = entry else {
            self.submit("Reviewing Redo…", move |hwnd| entry.reverse(hwnd, true));
            return;
        };
        let generation = self.generation;
        self.submit("Moving to Trash…", move |hwnd| {
            let receipt = actions::tracked_trash(batch.paths(), || ops::redo(hwnd, &batch))?;
            Ok(Reply::Deleted(receipt, generation))
        });
    }
}

/// Only Windows moves that preserve the exact source identity can be
/// reversed. Never interpret a merged folder or cross-volume copy as a move.
pub(super) fn planned_move(paths: &[PathBuf], dest: &Path) -> Option<Relocation> {
    let [path] = paths else { return None };
    if !preview::local(path) || !preview::local(dest) {
        return None;
    }
    Relocation::new(path, &dest.join(path.file_name()?)).ok()
}

pub(super) fn moved(plan: Option<Relocation>) -> Option<Reply> {
    let inverse = plan?.invert();
    inverse.validate().ok()?;
    Some(committed(Entry::Move(inverse), "Moved one item".into()))
}

/// Preserve Shell collision dialogs, long-running progress and provider
/// semantics. Only bounded, local, single-file copies use this direct path.
pub(super) fn copy(paths: &[PathBuf], dest: &Path) -> Result<Option<Reply>> {
    let [path] = paths else { return Ok(None) };
    if !preview::local(path) || !preview::local(dest) {
        return Ok(None);
    }
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    let Ok(meta) = attributes(path) else {
        return Ok(None);
    };
    if !preview::regular(&meta) || meta.len() > MAX_COPY {
        return Ok(None);
    }
    let mut target = dest.join(name);
    if path.parent() == Some(dest) {
        let mut duplicate = std::ffi::OsString::from("Copy of ");
        duplicate.push(name);
        target = dest.join(duplicate);
    }
    if vacant(&target).is_err() || target.as_os_str().len() > 240 {
        return Ok(None);
    }
    let job = journal::Journal::begin("Copy", paths, Some(&target))?;
    let id = ops::copy_new(path, &target)?;
    job.finish()?;
    if let Some(expected) = id
        && let Ok(item) = Output::snapshot(&target)
        && item.original == expected
        && item.digest.is_some()
    {
        return Ok(Some(committed(
            Entry::Created(item),
            "Copied one file".into(),
        )));
    }
    Ok(Some(Reply::Done(
        "Copied one file · No verified Undo receipt".into(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_dir(run: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let dir = std::env::temp_dir().join(format!("Odyssey undo Ω {:?}", unsafe {
            windows::Win32::System::Com::CoCreateGuid()?
        }));
        fs::create_dir(&dir)?;
        let result = run(&dir);
        fs::remove_dir_all(&dir)?;
        result
    }
    #[test]
    fn move_receipt_round_trips_and_refuses_collisions() -> Result<()> {
        with_dir(|dir| {
            let sub = dir.join("folder");
            fs::create_dir(&sub)?;
            let src = dir.join("sample.txt");
            let dest = sub.join("sample.txt");
            fs::write(&src, b"original")?;
            let plan = planned_move(std::slice::from_ref(&src), &sub).unwrap();
            fs::rename(&src, &dest)?;
            let undo = plan.invert();
            let redo = undo.apply()?;
            assert_eq!(fs::read(&src)?, b"original");
            let undo = redo.apply()?;
            fs::write(&src, b"unrelated")?;
            assert!(undo.apply().is_err());
            assert_eq!(fs::read(src)?, b"unrelated");
            assert_eq!(fs::read(dest)?, b"original");
            Ok(())
        })
    }
    #[test]
    fn changed_parent_or_item_blocks_moving_a_replacement() -> Result<()> {
        with_dir(|dir| {
            let src = dir.join("original");
            let folder = dir.join("out");
            fs::create_dir(&folder)?;
            fs::write(&src, b"original")?;
            let dest = folder.join("target");
            let action = Relocation::new(&src, &dest)?;
            fs::rename(&folder, dir.join("old folder"))?;
            fs::create_dir(&folder)?;
            assert!(action.apply().is_err());
            let action = Relocation::new(&src, &dest)?;
            fs::rename(&src, dir.join("old item"))?;
            fs::write(&src, b"new")?;
            assert!(action.apply().is_err());
            assert_eq!(fs::read(src)?, b"new");
            assert!(!dest.exists());
            Ok(())
        })
    }
    #[test]
    fn same_length_edits_and_nonempty_created_folders_block_undo() -> Result<()> {
        with_dir(|dir| {
            let path = dir.join("Output");
            fs::create_dir(&path)?;
            let empty = Output::snapshot(&path)?;
            empty.validate()?;
            let file = path.join("item");
            fs::write(&file, b"before")?;
            assert!(empty.validate().is_err());
            let output = Output::snapshot(&file)?;
            output.validate()?;
            fs::write(&file, b"change")?;
            assert!(output.validate().is_err());
            assert_eq!(fs::read(file)?, b"change");
            Ok(())
        })
    }
    #[test]
    fn collision_and_existing_copy_are_never_claimed() -> Result<()> {
        with_dir(|dir| {
            let src = dir.join("demo");
            fs::write(&src, b"latest")?;
            let other = dir.join("Copy of demo");
            fs::write(&other, b"original")?;
            assert!(copy(std::slice::from_ref(&src), dir)?.is_none());
            assert!(ops::copy_new(&src, &other).is_err());
            assert_eq!(fs::read(other)?, b"original");
            Ok(())
        })
    }
    #[test]
    fn duplicate_is_a_new_file_and_the_original_is_untouched() -> Result<()> {
        with_dir(|dir| {
            let src = dir.join("demo.txt");
            fs::write(&src, b"latest")?;
            let reply = copy(std::slice::from_ref(&src), dir)?.unwrap();
            match reply {
                Reply::History(receipt) => {
                    let Outcome::Committed(Entry::Created(item), _) = *receipt else {
                        panic!("unexpected copy action")
                    };
                    item.validate()?;
                    assert_ne!(item.original, identity(&src, false)?);
                }
                Reply::Done(info) => assert!(info.contains("No verified Undo receipt")),
                _ => panic!("unexpected result"),
            }
            assert_eq!(fs::read(dir.join("Copy of demo.txt"))?, b"latest");
            assert_eq!(fs::read(src)?, b"latest");
            Ok(())
        })
    }
}
