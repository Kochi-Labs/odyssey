//! Plan against the frozen selection. Never build absolute target paths for
//! the whole selection or send a rendered copy of the listing to GTK.
use super::{Pattern, RenameSource};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn read_sources(
    mut paths: impl ExactSizeIterator<Item = PathBuf>,
    cancel: &AtomicBool,
) -> io::Result<Vec<RenameSource>> {
    RenameSource::selection((0..paths.len()).map(|_| {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        RenameSource::read(paths.next().expect("selection has an exact size"))
    }))
}

pub(super) struct Row {
    pub name: OsString,
    pub error: Option<Box<str>>,
}

pub(super) struct Preview {
    pub sources: Arc<Vec<RenameSource>>,
    pub rows: Vec<Row>,
    pub conflicts: Vec<usize>,
    pub changed: Vec<usize>,
}

// Probe without creating files. Treat ambiguous filesystems conservatively.
fn distinguishes_case(sources: &[RenameSource], cancel: &AtomicBool) -> bool {
    for source in sources {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let mut spelling = source.path.file_name().unwrap().as_bytes().to_vec();
        let Some(letter) = spelling.iter_mut().find(|b| b.is_ascii_alphabetic()) else {
            continue;
        };
        *letter ^= 0x20;
        let other = source.path.with_file_name(OsString::from_vec(spelling));
        return match fs::symlink_metadata(other) {
            Err(e) => e.kind() == io::ErrorKind::NotFound,
            Ok(b) => fs::symlink_metadata(&source.path)
                .is_ok_and(|a| (a.dev(), a.ino()) != (b.dev(), b.ino())),
        };
    }
    false
}

fn key(name: &OsStr, exact: bool) -> Cow<'_, OsStr> {
    if exact {
        Cow::Borrowed(name)
    } else if let Some(text) = name.to_str().filter(|s| !s.contains('\0')) {
        Cow::Owned(gtk::glib::casefold(text).as_str().into())
    } else {
        Cow::Owned(name.to_ascii_lowercase())
    }
}

fn vacant(source: &RenameSource, name: &OsStr) -> io::Result<()> {
    match fs::symlink_metadata(source.path.with_file_name(name)) {
        Ok(_) => Err(io::Error::other("Name already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

impl Preview {
    pub fn build(
        sources: Arc<Vec<RenameSource>>,
        pattern: &Pattern,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let mut any_change = false;
        let mut rows = Vec::with_capacity(sources.len());
        for (index, source) in sources.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let old = source.path.file_name().unwrap();
            let name = pattern.name(old, source.directory, index);
            any_change |= name != old;
            rows.push(Row { name, error: None });
        }
        // The opening preview has no edits. It never enables Rename, so
        // displaying those rows requires neither metadata nor collision checks.
        if !any_change {
            return Some(Self {
                sources,
                rows,
                conflicts: Vec::new(),
                changed: Vec::new(),
            });
        }
        let exact = distinguishes_case(&sources, cancel);
        let mut originals = HashSet::with_capacity(sources.len());
        // Borrow the names in the common case. Mark *both* sides of every
        // collision before checking the filesystem.
        let mut duplicates = vec![false; rows.len()];
        {
            let mut seen = HashMap::with_capacity(rows.len());
            for (i, row) in rows.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                originals.insert(sources[i].path.file_name().unwrap());
                if let Some(first) = seen.insert(key(&row.name, exact), i) {
                    duplicates[first] = true;
                    duplicates[i] = true;
                }
            }
        }
        let mut conflicts = Vec::new();
        let mut changed = Vec::new();
        for (i, (source, row)) in sources.iter().zip(&mut rows).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let old = source.path.file_name().unwrap();
            let name = row.name.as_os_str();
            let result = source.check().and_then(|_| {
                if old == name {
                    return Ok(());
                }
                if matches!(name.as_bytes(), b"" | b"." | b"..")
                    || name.as_bytes().iter().any(|&b| b == b'/' || b == 0)
                {
                    return Err(io::Error::other("Enter a name without a slash, other than . or .."));
                }
                if name.len() > 255 {
                    return Err(io::Error::other("Name exceeds 255 bytes"));
                }
                if originals.contains(name) {
                    return Err(io::Error::other(
                        "Another selected item uses this name. Use separate batches for swaps or chains.",
                    ));
                }
                if duplicates[i] {
                    return Err(io::Error::other(if exact {
                        "Duplicate target name"
                    } else {
                        "Duplicate target name. Choose names that differ by more than case."
                    }));
                }
                vacant(source, name)?;
                changed.push(i);
                Ok(())
            });
            if let Err(e) = result {
                row.error = Some(e.to_string().into_boxed_str());
                conflicts.push(i);
            }
        }
        drop(originals);
        Some(Self {
            sources,
            rows,
            conflicts,
            changed,
        })
    }

    pub fn can_apply(&self) -> bool {
        self.conflicts.is_empty() && !self.changed.is_empty()
    }

    pub fn summary(&self) -> String {
        let count = self.changed.len();
        let total = self.rows.len();
        if let Some(&i) = self.conflicts.first() {
            return format!(
                "{} of {total} rows blocked. {}",
                self.conflicts.len(),
                self.rows[i].error.as_deref().unwrap()
            );
        }
        if count == 0 {
            return "No names would change.".into();
        }
        let mut message = format!("{count} of {total} names will change.");
        let limit = crate::undo::MAX_ITEMS;
        if count > limit {
            message.push_str(&format!(
                " Undo keeps only the last {limit} successful renames."
            ));
        }
        message
    }

    // Confirm the exact names the user saw. The queued job independently
    // checks source identity and publishes with RENAME_NOREPLACE.
    pub fn recheck(&self, cancel: &AtomicBool) -> io::Result<()> {
        for (source, row) in self.sources.iter().zip(&self.rows) {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            source.check()?;
            if source.path.file_name().unwrap() != row.name {
                vacant(source, &row.name)?;
            }
        }
        Ok(())
    }

    pub fn into_items(self: Arc<Self>) -> impl ExactSizeIterator<Item = (RenameSource, PathBuf)> {
        assert!(self.can_apply());
        (0..self.changed.len()).map(move |position| {
            let i = self.changed[position];
            let source = &self.sources[i];
            (
                source.clone(),
                source.path.with_file_name(&self.rows[i].name),
            )
        })
    }
}
