//! Stream filename matches without retaining entries from ordinary directories.
use std::{collections::HashSet, ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

use gtk::{gio, glib, prelude::*};
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, fstat, open, statat},
    io::Errno,
};

use super::Paths;
use crate::{directory::FilenameMatcher, scan::hidden_names};

/// Return the number of inaccessible entries. Only pending directories and
/// emitted hits need owned paths. Directory descriptors are released on each
/// step, even for a very deep tree.
pub(super) fn walk(
    root: PathBuf,
    text: &str,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    mut emit: impl FnMut(Paths) -> bool,
) -> usize {
    if text.is_empty() || cancel.is_cancelled() {
        return 0;
    }
    let mut packet = Paths::default();
    let mut first = true;
    let mut flush = |packet: &mut Paths| packet.len() == 0 || emit(std::mem::take(packet));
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
        loop {
            // Flush before a potentially slow buffer refill. Never hold a
            // sparse result while waiting for more I/O or the next directory.
            #[cfg(target_os = "linux")]
            if children.is_buffer_empty() && !flush(&mut packet) {
                return skipped;
            }
            let Some(result) = children.next() else {
                break;
            };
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
                FileType::Unknown if !flush(&mut packet) => return skipped,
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
            let matches = if utf8 {
                query.matches_filename(name)
            } else {
                query.matches(&glib::filename_display_name(name))
            };
            if matches {
                packet.push(&folder, name);
                if first || packet.len() == super::PACKET_SIZE || cfg!(not(target_os = "linux")) {
                    first = false;
                    if !flush(&mut packet) {
                        return skipped;
                    }
                }
            }
        }
        if !flush(&mut packet) {
            return skipped;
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
            |paths| {
                hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
                true
            },
        );
        assert_eq!(skipped, 0);
        assert_eq!(hits, [alias.join(name)]);
    }
}

// Keep the packed result model: each remote hit stores its escaped basename
// and a shared URI prefix. Do not go through a session-specific FUSE path.
pub(super) fn remote(
    root: gio::File,
    text: &str,
    hidden: bool,
    cancel: &gio::Cancellable,
    mut emit: impl FnMut(Paths) -> bool,
) -> usize {
    if text.is_empty() {
        return 0;
    }
    let query = FilenameMatcher::new(text);
    let mut pending = vec![(root.clone(), 0)];
    let mut skipped = 0;
    let mut hits = 0;
    let mut packet = Paths::default();
    while let Some((dir, depth)) = pending.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(children)=dir.enumerate_children(
            "standard::name,standard::type,standard::is-hidden,standard::is-symlink,unix::is-mountpoint",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,Some(cancel)) else{skipped+=1;continue};
        loop {
            let child = match children.next_file(Some(cancel)) {
                Ok(Some(info)) => info,
                Ok(None) => break,
                Err(_) => {
                    skipped += 1;
                    break;
                }
            };
            let name = child.name();
            if !name
                .file_name()
                .is_some_and(|base| base == name.as_os_str())
                || (!hidden
                    && (child.boolean("standard::is-hidden")
                        || name.as_os_str().as_bytes().starts_with(b".")))
            {
                continue;
            }
            let file = dir.child(&name);
            if !file.has_prefix(&root) {
                skipped += 1;
                continue;
            }
            if child.file_type() == gio::FileType::Directory
                && !child.boolean("standard::is-symlink")
                && !child.boolean("unix::is-mountpoint")
            {
                if pending.len() < 4096 && depth < 64 {
                    pending.push((file.clone(), depth + 1));
                } else {
                    skipped += 1;
                }
            }
            if query.matches_filename(name.as_os_str()) {
                let uri = file.uri();
                if let Some((parent, base)) = uri.rsplit_once('/') {
                    packet.push(std::path::Path::new(parent), OsStr::new(base));
                    hits += 1;
                    if (hits == 1 || packet.len() == super::PACKET_SIZE)
                        && !emit(std::mem::take(&mut packet))
                    {
                        return skipped;
                    }
                }
            }
        }
        if packet.len() > 0 && !emit(std::mem::take(&mut packet)) {
            break;
        }
    }
    skipped
}

#[test]
fn gio_walk_preserves_escaped_paths_and_skips_links() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b", ".hidden"] {
        let sub = dir.path().join(name);
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("Report #1"), []).unwrap();
    }
    std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
    let mut found = vec![];
    let skipped = remote(
        gio::File::for_path(dir.path()),
        "report",
        false,
        &gio::Cancellable::new(),
        |paths| {
            found.extend((0..paths.len()).map(|i| {
                gio::File::for_uri(paths.get(i).unwrap().to_str().unwrap())
                    .path()
                    .unwrap()
            }));
            true
        },
    );
    found.sort();
    assert_eq!(skipped, 0);
    assert_eq!(
        found,
        [
            dir.path().join("a/Report #1"),
            dir.path().join("b/Report #1")
        ]
    );
}
