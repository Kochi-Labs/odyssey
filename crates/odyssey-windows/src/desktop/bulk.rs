//! Review names first, then rename only the identities that were reviewed.
//! Both the forward pass and rollback use FileRenameInfo with replacement off.
use super::journal::{Journal, rename_open};
use crate::operations::{Identity, identity};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::ErrorKind,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};
use windows::{
    Win32::{Foundation::*, Storage::FileSystem::*, UI::WindowsAndMessaging::*},
    core::{Error, HSTRING, Result, w},
};

#[derive(Clone)]
pub(super) struct Change {
    from: PathBuf,
    to: PathBuf,
    id: Identity,
}
#[derive(Clone)]
pub(super) struct Batch {
    parent: Identity,
    changes: Vec<Change>,
}

fn invalid(message: &str) -> Error {
    Error::new(E_INVALIDARG, message)
}

fn available(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(invalid(&format!(
            "Already exists: {}. Choose a different prefix.",
            path.display()
        ))),
    }
}

fn plan(paths: Vec<PathBuf>, prefix: &str) -> Result<Batch> {
    if paths.len() > 10_000 {
        return Err(invalid("Choose at most 10,000 items."));
    }
    let mut seen = HashSet::new();
    for path in &paths {
        if !seen.insert(path)
            || path.components().any(|p| matches!(p, Component::ParentDir))
            || path
                .file_name()
                .is_none_or(|n| n.encode_wide().any(|c| c == 0 || c == b':' as u16))
        {
            return Err(invalid(
                "Choose distinct items without parent traversal or alternate streams.",
            ));
        }
    }
    let prefix = prefix.trim();
    if prefix.is_empty()
        || prefix.ends_with('.')
        || prefix
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        || prefix.encode_utf16().count() > 250
        || prefix.starts_with('.')
    {
        return Err(invalid(
            "Choose a short file name prefix without a path or a leading or trailing dot.",
        ));
    }
    // A dot after a DOS device name still denotes the device, even
    // when a sequence or extension follows the dot.
    if let Some((stem, _)) = prefix.split_once('.') {
        let stem = stem.trim_end().to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        }) {
            return Err(invalid(
                "Choose a prefix without a reserved Windows device name.",
            ));
        }
    }
    let folder = paths
        .first()
        .and_then(|p| p.parent())
        .filter(|p| p.is_absolute())
        .ok_or_else(|| invalid("Choose items in a folder."))?
        .to_path_buf();
    let parent = identity(&folder, true)?;
    let mut changes = Vec::new();
    let mut bytes = 0;
    for (i, from) in paths.into_iter().enumerate() {
        if from.parent() != Some(folder.as_path()) || from.file_name().is_none() {
            return Err(invalid("Choose items from the same folder."));
        }
        let id = identity(&from, false)?;
        let meta = fs::symlink_metadata(&from)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(invalid(
                "Remove links and cloud placeholders from the selection.",
            ));
        }
        let mut to = folder.join(format!("{prefix}-{:03}", i + 1));
        if meta.is_file()
            && let Some(ext) = from.extension().filter(|e| !e.is_empty())
        {
            to.as_mut_os_string().push(".");
            to.as_mut_os_string().push(ext);
        }
        if to == from {
            continue;
        }
        if to.file_name().unwrap().encode_wide().count() > 255 {
            return Err(invalid("The generated name is too long."));
        }
        bytes += from.as_os_str().len() + to.as_os_str().len();
        if bytes > 4 * 1024 * 1024 {
            return Err(invalid("Choose a smaller batch."));
        }
        available(&to)?;
        changes.push(Change { from, to, id });
    }
    if changes.is_empty() {
        return Err(invalid(
            "These names already match the prefix and sequence.",
        ));
    }
    Ok(Batch { parent, changes })
}

fn move_one(from: &Path, to: &Path, id: Identity, parent: Identity) -> Result<()> {
    let held = File::options()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(from)?;
    if held.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || crate::operations::handle_identity(&held)? != id
        || identity(from.parent().unwrap(), true)? != parent
    {
        return Err(invalid("The item or folder changed during review."));
    }
    available(to)?;
    rename_open(&held, to)?;
    Ok(())
}

fn apply(batch: &Batch) -> Result<usize> {
    for c in &batch.changes {
        if identity(&c.from, false)? != c.id {
            return Err(invalid("Selection changed. Review the names again."));
        }
        available(&c.to)?;
    }
    // Pin the containing folder against a competing rename during commit
    // and rollback. No open handles are kept during the user's review.
    let folder = batch.changes[0].from.parent().unwrap();
    let _folder = File::options()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(folder)?;
    if identity(folder, true)? != batch.parent {
        return Err(invalid("The folder changed during review."));
    }
    let paths: Vec<_> = batch
        .changes
        .iter()
        .flat_map(|c| [c.from.clone(), c.to.clone()])
        .collect();
    let note = Journal::begin("Batch rename (old and new path pairs)", &paths, None)?;
    for (i, c) in batch.changes.iter().enumerate() {
        let result = move_one(&c.from, &c.to, c.id, batch.parent);
        let verified = |p: &Path| identity(p, false).is_ok_and(|v| v == c.id);
        if result.is_ok() && verified(&c.to) {
            continue;
        }
        let mut restored = result.is_err() && verified(&c.from);
        for previous in batch.changes[..i].iter().rev() {
            restored &= move_one(&previous.to, &previous.from, previous.id, batch.parent).is_ok()
                && identity(&previous.from, false).is_ok_and(|v| v == previous.id);
        }
        if !restored {
            return Err(invalid(
                "Rename interrupted. Some names could not be verified or restored. Review the folder and the interrupted operation record.",
            ));
        }
        note.finish()?;
        return result.map(|_| 0);
    }
    note.finish()?;
    Ok(batch.changes.len())
}

impl Batch {
    pub(super) fn reverse(&self) -> Self {
        Self {
            parent: self.parent,
            changes: self
                .changes
                .iter()
                .map(|c| Change {
                    from: c.to.clone(),
                    to: c.from.clone(),
                    id: c.id,
                })
                .collect(),
        }
    }
}
pub(super) fn rename(hwnd: HWND, paths: Vec<PathBuf>, prefix: String) -> Result<super::Reply> {
    let batch = plan(paths, &prefix)?;
    let count = review_and_apply(hwnd, &batch)?;
    if count == 0 {
        return Ok(super::Reply::Cancelled);
    }
    let msg = format!("Renamed {count} items");
    if count > 256
        || batch
            .changes
            .iter()
            .map(|c| c.from.as_os_str().len() + c.to.as_os_str().len())
            .sum::<usize>()
            > 512 * 1024
    {
        return Ok(super::Reply::Done(format!("{msg} · Too large for Undo")));
    }
    Ok(super::history::committed(
        super::history::Entry::Batch(batch.reverse()),
        msg,
    ))
}

pub(super) fn review_and_apply(hwnd: HWND, batch: &Batch) -> Result<usize> {
    let count = batch.changes.len();
    for (i, page) in batch.changes.chunks(10).enumerate() {
        let mut prompt = format!(
            "Review {count} names in {}\n\n",
            batch.changes[0].from.parent().unwrap().display()
        );
        for c in page {
            prompt.push_str(&format!(
                "{}  →  {}\n",
                c.from.file_name().unwrap().to_string_lossy(),
                c.to.file_name().unwrap().to_string_lossy()
            ));
        }
        prompt.push_str(if (i + 1) * 10 < count {
            "\nContinue reviewing names?"
        } else {
            "\nRename all reviewed items?"
        });
        if unsafe {
            MessageBoxW(
                Some(hwnd),
                &HSTRING::from(prompt),
                w!("Rename selected items"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            )
        } != IDYES
        {
            return Ok(0);
        }
    }
    apply(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(test: impl FnOnce(&Path)) {
        let id = unsafe { windows::Win32::System::Com::CoCreateGuid().unwrap() };
        let dir = std::env::temp_dir().join(format!("Odyssey bulk {id:?}"));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("item.txt"), b"original").unwrap();
        fs::write(dir.join("second.jpg"), b"second").unwrap();
        test(&dir);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn preserves_extensions_and_refuses_paths() {
        fixture(|dir| {
            let paths = vec![dir.join("item.txt"), dir.join("second.jpg")];
            for bad in [
                "..",
                "../escape",
                "sub\\folder",
                "C:escape",
                "file:ads",
                "NUL.txt",
                "",
            ] {
                assert!(plan(paths.clone(), bad).is_err());
            }
            assert!(plan(vec![paths[0].clone(), paths[0].clone()], "Again").is_err());
            let dotted = plan(paths.clone(), "Day.1").unwrap();
            assert_eq!(dotted.changes[0].to, dir.join("Day.1-001.txt"));
            let batch = plan(paths, "Holiday").unwrap();
            assert_eq!(apply(&batch).unwrap(), 2);
            assert_eq!(fs::read(dir.join("Holiday-001.txt")).unwrap(), b"original");
            assert_eq!(fs::read(dir.join("Holiday-002.jpg")).unwrap(), b"second");
        });
    }

    #[test]
    fn fails_closed_on_replaced_source_and_late_collision() {
        fixture(|dir| {
            let from = dir.join("item.txt");
            let batch = plan(vec![from.clone()], "Test").unwrap();
            let to = dir.join("Test-001.txt");
            fs::write(&to, b"unrelated").unwrap();
            assert!(apply(&batch).is_err());
            assert_eq!(fs::read(to).unwrap(), b"unrelated");
            let batch = plan(vec![from.clone()], "Next").unwrap();
            fs::rename(&from, dir.join("old")).unwrap();
            fs::write(&from, b"user replacement").unwrap();
            assert!(apply(&batch).is_err());
            assert_eq!(fs::read(from).unwrap(), b"user replacement");
        });
    }

    #[test]
    fn sharing_failure_rolls_back_earlier_moves() {
        fixture(|dir| {
            let from = dir.join("item.txt");
            let second = dir.join("second.jpg");
            let batch = plan(vec![from.clone(), second.clone()], "Test").unwrap();
            let _locked = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ.0)
                .open(second)
                .unwrap();
            assert!(apply(&batch).is_err());
            assert_eq!(fs::read(from).unwrap(), b"original");
            assert!(!dir.join("Test-001.txt").exists());
        });
    }

    #[test]
    fn reverse_move_never_replaces_a_new_file() {
        fixture(|dir| {
            let batch = plan(vec![dir.join("item.txt")], "Test").unwrap();
            let c = &batch.changes[0];
            move_one(&c.from, &c.to, c.id, batch.parent).unwrap();
            fs::write(&c.from, b"new").unwrap();
            assert!(move_one(&c.to, &c.from, c.id, batch.parent).is_err());
            assert_eq!(fs::read(&c.from).unwrap(), b"new");
            assert_eq!(fs::read(&c.to).unwrap(), b"original");
        });
    }
}
