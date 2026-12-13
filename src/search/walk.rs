//! Stream filename matches without retaining entries from ordinary directories.
use std::{collections::HashSet, ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

use gtk::{gio, glib, prelude::*};
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, fstat, open, statat},
    io::Errno,
};

use crate::{directory::FilenameMatcher, scan::hidden_names};

/// Return the number of inaccessible entries. Only pending directories and
/// emitted hits need owned paths. Directory descriptors are released on each
/// step, even for a very deep tree.
pub(super) fn walk(
    root: PathBuf,
    text: &str,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    mut found: impl FnMut(&std::path::Path, &OsStr) -> bool,
) -> usize {
    if text.is_empty() || cancel.is_cancelled() {
        return 0;
    }
    let query = FilenameMatcher::new(text);
    let utf8 = glib::filename_charsets().0;
    let mut pending = vec![root];
    let mut visited = HashSet::new();
    let mut skipped = 0;
    #[cfg(target_os = "linux")]
    let mut buffer = Vec::with_capacity(65_536 + std::mem::align_of::<u64>());
    let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    while let Some(folder) = pending.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let opened = open(&folder, flags, Mode::empty());
        // The user may be browsing through a symlink. Only follow that
        // explicit root; do not follow a queued directory replaced by a link.
        flags |= OFlags::NOFOLLOW;
        let Ok(fd) = opened else {
            skipped += 1;
            continue;
        };
        let Ok(stat) = fstat(&fd) else {
            skipped += 1;
            continue;
        };
        if !visited.insert((stat.st_dev, stat.st_ino)) {
            continue;
        }
        let hidden = if show_hidden {
            HashSet::new()
        } else if let Ok(names) = hidden_names(&folder, cancel) {
            names
        } else {
            break;
        };
        #[cfg(target_os = "linux")]
        let mut children = rustix::fs::RawDir::new(&fd, buffer.spare_capacity_mut());
        #[cfg(not(target_os = "linux"))]
        let Ok(mut children) = rustix::fs::Dir::read_from(&fd) else {
            skipped += 1;
            continue;
        };
        while let Some(result) = children.next() {
            if cancel.is_cancelled() {
                return skipped;
            }
            let entry = match result {
                Ok(entry) => entry,
                Err(Errno::INTR) => continue,
                Err(_) => {
                    skipped += 1;
                    break;
                }
            };
            let raw = entry.file_name();
            let name = OsStr::from_bytes(raw.to_bytes());
            if name == "."
                || name == ".."
                || (!show_hidden && (raw.to_bytes().starts_with(b".") || hidden.contains(name)))
            {
                continue;
            }
            let kind = match entry.file_type() {
                FileType::Unknown => match statat(&fd, raw, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                    Err(_) => {
                        skipped += 1;
                        continue;
                    }
                },
                kind => kind,
            };
            if kind == FileType::Directory {
                pending.push(folder.join(name));
            }
            let matches = if utf8 && let Some(name) = name.to_str() {
                query.matches(name)
            } else {
                query.matches(&glib::filename_display_name(name))
            };
            if matches && !found(&folder, name) {
                return skipped;
            }
        }
    }
    skipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn search_through_explicit_link_preserves_filename_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("files");
        fs::create_dir(&root).unwrap();
        let name = OsStr::from_bytes(b"Trace-\xff");
        fs::write(root.join(name), []).unwrap();
        let alias = tmp.path().join("alias");
        symlink(&root, &alias).unwrap();
        symlink(&root, root.join("loop")).unwrap();
        let mut hits = Vec::new();
        let skipped = walk(
            alias.clone(),
            "TRACE",
            true,
            &gio::Cancellable::new(),
            |folder, name| {
                hits.push(folder.join(name));
                true
            },
        );
        assert_eq!(skipped, 0);
        assert_eq!(hits, [alias.join(name)]);
    }
}
