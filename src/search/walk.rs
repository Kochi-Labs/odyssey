//! Stream filename matches without retaining entries from ordinary directories.
mod pending;

use std::{collections::HashSet, ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

use gtk::{gio, glib, prelude::*};
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, fstat, open, statat},
    io::Errno,
};

use super::{Paths, content::Filter};
use crate::places::library::NoteMatches;
use crate::{
    directory::{ItemKind, SearchQuery},
    scan::hidden_names,
};

#[cfg(test)]
pub(super) fn walk(
    root: PathBuf,
    text: &str,
    hidden: bool,
    cancel: &gio::Cancellable,
    emit: impl FnMut(Paths) -> bool,
) -> usize {
    local(
        root,
        &SearchQuery::new(text, Default::default()),
        None,
        hidden,
        cancel,
        emit,
    )
}

#[cfg(test)]
fn remote(
    root: gio::File,
    text: &str,
    hidden: bool,
    cancel: &gio::Cancellable,
    emit: impl FnMut(Paths) -> bool,
) -> usize {
    remote_query(
        root,
        &SearchQuery::new(text, Default::default()),
        hidden,
        cancel,
        emit,
    )
}

/// Return the number of inaccessible entries. Only pending directories and
/// emitted hits need owned paths. Directory descriptors are released on each
/// step, even for a very deep tree.
pub(super) fn local(
    root: PathBuf,
    query: &SearchQuery,
    content: Option<&mut Filter>,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    emit: impl FnMut(Paths) -> bool,
) -> usize {
    filtered(root, query, content, None, show_hidden, cancel, emit)
}

pub(super) fn filtered(
    root: PathBuf,
    query: &SearchQuery,
    content: Option<&mut Filter>,
    notes: Option<&NoteMatches>,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    mut emit: impl FnMut(Paths) -> bool,
) -> usize {
    let utf8 = glib::filename_charsets().0;
    // Select the common matcher once for the entire tree, outside the hot
    // loop. General queries can also filter links, files and directories.
    if utf8 && let Some(literal) = query.literal() {
        return walk_local(
            root,
            content,
            notes,
            show_hidden,
            cancel,
            &mut emit,
            |name, _| literal.matches_filename(name),
        );
    }
    walk_local(
        root,
        content,
        notes,
        show_hidden,
        cancel,
        &mut emit,
        |name, kind| {
            let include = match query.options.kind {
                ItemKind::Any => true,
                ItemKind::Files => kind == FileType::RegularFile,
                ItemKind::Folders => kind == FileType::Directory,
                ItemKind::Links => kind == FileType::Symlink,
            };
            include
                && if utf8 {
                    query.matches_filename(name)
                } else {
                    query.matches(&glib::filename_display_name(name))
                }
        },
    )
}

fn walk_local(
    root: PathBuf,
    mut content: Option<&mut Filter>,
    notes: Option<&NoteMatches>,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    emit: &mut dyn FnMut(Paths) -> bool,
    matches: impl Fn(&OsStr, FileType) -> bool,
) -> usize {
    if cancel.is_cancelled() {
        return 0;
    }
    let mut packet = Paths::default();
    let mut first = true;
    let mut flush = |packet: &mut Paths| {
        !cancel.is_cancelled() && (packet.len() == 0 || emit(std::mem::take(packet)))
    };
    let mut folder = root;
    let mut pending = pending::Pending::default();
    let mut visited = HashSet::new();
    let mut skipped = 0;
    #[cfg(target_os = "linux")]
    let mut buffer = Vec::with_capacity(65_536 + std::mem::align_of::<u64>());
    let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    // A tree of excluded entries or empty folders may never open a file.
    // Poll the writer at directory boundaries and in long directory runs.
    let interrupted = |filter: &mut Option<&mut Filter>| {
        #[cfg(feature = "content-index")]
        if let Some(writer) = filter.as_mut().and_then(|f| f.writer.as_mut()) {
            return writer.checkpoint(cancel).is_err();
        }
        #[cfg(not(feature = "content-index"))]
        let _ = filter;
        cancel.is_cancelled()
    };
    while pending.advance(&mut folder) {
        if interrupted(&mut content) {
            break;
        }
        let opened = match &content {
            Some(filter) => filter.directory(&folder, flags),
            None => open(&folder, flags, Mode::empty()).map_err(std::io::Error::from),
        };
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
        } else if content.is_some() {
            match super::content::hidden_names(&fd, cancel) {
                Ok(names) => names,
                Err(_) if cancel.is_cancelled() => break,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            }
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
        // Linux dirent supplies the inode without stat. Delay a bounded number
        // of low-priority siblings, then verify every one on the same pinned fd.
        #[cfg(feature = "content-index")]
        let mut deferred = Vec::new();
        let check_hidden = !hidden.is_empty();
        let mut polled = 0u8;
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
            // Avoid an FFI call per name. Also check cancellation before
            // each flush, buffer refill and fallback metadata read.
            polled = polled.wrapping_add(1);
            if polled == 0 && interrupted(&mut content) {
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
            if (raw.to_bytes().starts_with(b".") && (!show_hidden || name == "." || name == ".."))
                || (check_hidden && hidden.contains(name))
            {
                continue;
            }
            #[cfg(feature = "content-index")]
            if let Some(writer) = content.as_ref().and_then(|filter| filter.writer.as_ref())
                && !writer.include(&folder, name)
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
                pending.push(&folder, name);
            }
            // Type filters affect hits only. A file search must still
            // traverse directories that don't match the name or type.
            if matches(name, kind) && notes.is_none_or(|set| set.contains(&folder, name)) {
                if let Some(filter) = &mut content {
                    if kind != FileType::RegularFile {
                        continue;
                    }
                    if cancel.is_cancelled() {
                        return skipped;
                    }
                    #[cfg(feature = "content-index")]
                    if notes.is_none()
                        && deferred.len() < 4096
                        && filter
                            .hints
                            .as_ref()
                            .is_some_and(|ids| !ids.contains(&entry.ino()))
                    {
                        deferred.push(name.to_owned());
                        continue;
                    }
                    match filter.matches(&fd, &folder, name, cancel) {
                        Ok(true) => (),
                        Ok(false) => continue,
                        Err(_) => {
                            skipped += 1;
                            continue;
                        }
                    }
                }
                packet.push(&folder, name);
                if first
                    || content.is_some()
                    || packet.len() == super::PACKET_SIZE
                    || cfg!(not(target_os = "linux"))
                {
                    first = false;
                    if !flush(&mut packet) {
                        return skipped;
                    }
                }
            }
        }
        #[cfg(feature = "content-index")]
        if let Some(filter) = &mut content {
            for name in deferred {
                if cancel.is_cancelled() {
                    return skipped;
                }
                match filter.matches(&fd, &folder, &name, cancel) {
                    Ok(true) => {
                        packet.push(&folder, &name);
                        if !flush(&mut packet) {
                            return skipped;
                        }
                    }
                    Ok(false) => (),
                    Err(_) => skipped += 1,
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
        let nested = PathBuf::from(OsStr::from_bytes(b"folder-\xfe")).join(name);
        fs::create_dir(root.join(nested.parent().unwrap())).unwrap();
        fs::write(root.join(name), []).unwrap();
        fs::write(root.join(&nested), []).unwrap();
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
        assert_eq!(hits, [alias.join(name), alias.join(nested)]);
    }
}

// Inspect the root once, and only if there is a directory to descend into.
// Some backends omit filesystem IDs entirely. Reject inconsistent IDs and
// explicit mount points before making any requests to a nested filesystem.
fn searchable_folder(info: &gio::FileInfo, filesystem: Option<&str>) -> bool {
    !crate::read_denied(info)
        && !info.boolean("unix::is-mountpoint")
        && info.attribute_string("id::filesystem").as_deref() == filesystem
}

// Keep the packed result model: each remote hit stores its escaped basename
// and a shared URI prefix. Do not go through a session-specific FUSE path.
pub(super) fn remote_query(
    root: gio::File,
    query: &SearchQuery,
    hidden: bool,
    cancel: &gio::Cancellable,
    mut emit: impl FnMut(Paths) -> bool,
) -> usize {
    if cancel.is_cancelled() {
        return 0;
    }
    // GVfs WebDAV serializes the filesystem ID on every row when requested.
    // Ask for it only on folders we will actually traverse.
    let dav = root.has_uri_scheme("dav") || root.has_uri_scheme("davs");
    let attributes = if dav {
        "standard::name,standard::type,standard::is-hidden,standard::is-symlink,unix::is-mountpoint"
    } else {
        "standard::name,standard::type,standard::is-hidden,standard::is-symlink,unix::is-mountpoint,id::filesystem,access::can-read"
    };
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let mut pending = vec![(root.clone(), 0)];
    let mut filesystem = None;
    let mut skipped = 0;
    let mut first = true;
    let mut packet = Paths::default();
    while let Some((dir, depth)) = pending.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(children) = dir.enumerate_children(attributes, flags, Some(cancel)) else {
            if cancel.is_cancelled() {
                break;
            }
            skipped += 1;
            continue;
        };
        loop {
            if cancel.is_cancelled() {
                return skipped;
            }
            let child = match children.next_file(Some(cancel)) {
                Ok(Some(info)) => info,
                Ok(None) => break,
                Err(_) if cancel.is_cancelled() => return skipped,
                Err(_) => {
                    skipped += 1;
                    break;
                }
            };
            if !child.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_NAME) {
                skipped += 1;
                continue;
            }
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
            // Avoid allocating a GFile or constructing a URI for every miss.
            let kind = if child.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_TYPE) {
                child.file_type()
            } else {
                gio::FileType::Unknown
            };
            let link = (kind == gio::FileType::Directory || query.options.kind != ItemKind::Any)
                && child.boolean("standard::is-symlink");
            let matches =
                query.options.kind.accepts(kind, link) && query.matches_filename(name.as_os_str());
            let folder = kind == gio::FileType::Directory && !link;
            if !matches && !folder {
                continue;
            }
            let file = dir.child(&name);
            if !file.has_prefix(&root) {
                skipped += 1;
                continue;
            }
            if matches {
                let uri = file.uri();
                if let Some((parent, base)) = uri.rsplit_once('/') {
                    packet.push(std::path::Path::new(parent), OsStr::new(base));
                    if first || packet.len() == super::PACKET_SIZE {
                        first = false;
                        if !emit(std::mem::take(&mut packet)) || cancel.is_cancelled() {
                            return skipped;
                        }
                    }
                }
            }
            if folder {
                if pending.len() >= 4096
                    || depth >= 64
                    || child.boolean("unix::is-mountpoint")
                    || crate::read_denied(&child)
                {
                    skipped += 1;
                    continue;
                }
                let root_id = filesystem.get_or_insert_with(|| {
                    root.query_info("id::filesystem", flags, Some(cancel))
                        .map(|info| info.attribute_string("id::filesystem"))
                });
                let allowed = root_id.as_ref().is_ok_and(|id| {
                    if dav {
                        file.query_info("id::filesystem,access::can-read,unix::is-mountpoint,standard::is-symlink", flags, Some(cancel))
                            .is_ok_and(|meta| !meta.boolean("standard::is-symlink") && searchable_folder(&meta, id.as_deref()))
                    } else {
                        searchable_folder(&child, id.as_deref())
                    }
                });
                if cancel.is_cancelled() {
                    return skipped;
                }
                if allowed {
                    pending.push((file, depth + 1));
                } else {
                    skipped += 1;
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
fn content_hits_from_a_detached_directory_are_not_published() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("selected");
    let replacement = temp.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&replacement).unwrap();
    for name in ["a", "b", "c"] {
        fs::write(root.join(name), "needle").unwrap();
        fs::write(replacement.join(name), "absent").unwrap();
    }
    let mut filter = Filter::new(&root, "needle", true).unwrap();
    let mut hits = 0;
    let skipped = local(
        root.clone(),
        &SearchQuery::new("", Default::default()),
        Some(&mut filter),
        false,
        &gio::Cancellable::new(),
        |paths| {
            if hits == 0 {
                fs::rename(&root, temp.path().join("detached")).unwrap();
                fs::rename(&replacement, &root).unwrap();
            }
            hits += paths.len();
            true
        },
    );
    assert_eq!((hits, skipped), (1, 2));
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

#[test]
fn gio_walk_rejects_mounts_and_denied_directories() {
    let info = gio::FileInfo::new();
    assert!(searchable_folder(&info, None));
    info.set_attribute_string("id::filesystem", "share");
    assert!(searchable_folder(&info, Some("share")));
    assert!(!searchable_folder(&info, Some("other")));
    assert!(!searchable_folder(&info, None));
    info.set_attribute_boolean("unix::is-mountpoint", true);
    assert!(!searchable_folder(&info, Some("share")));
    info.set_attribute_boolean("unix::is-mountpoint", false);
    info.set_attribute_boolean("access::can-read", false);
    assert!(!searchable_folder(&info, Some("share")));
}

#[test]
fn gio_walk_hidden_unicode_hits_stop_immediately_on_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let hidden = dir.path().join(".private");
    std::fs::create_dir(&hidden).unwrap();
    for name in ["Résumé #1", "Résumé %2", "Résumé &3"] {
        std::fs::write(hidden.join(name), []).unwrap();
    }
    let root = gio::File::for_path(dir.path());
    let cancel = gio::Cancellable::new();
    assert_eq!(
        remote(root.clone(), "RÉSUMÉ", false, &cancel, |_| panic!()),
        0
    );
    let mut hits = 0;
    let skipped = remote(root.clone(), "RÉSUMÉ", true, &cancel, |paths| {
        hits += paths.len();
        cancel.cancel();
        true
    });
    assert_eq!((hits, skipped), (1, 0));
    assert_eq!(remote(root, "RÉSUMÉ", true, &cancel, |_| panic!()), 0);
    assert_eq!(
        remote(
            gio::File::for_path(hidden.join("absent")),
            "file",
            true,
            &gio::Cancellable::new(),
            |_| panic!()
        ),
        1
    );
}

#[test]
#[ignore = "run with cargo run --locked --example network-fixture -- measure --search"]
fn delayed_remote() {
    use std::time::Instant;
    let Ok(port) = std::env::var("ODYSSEY_MEASURE_DAV_PORT") else {
        return;
    };
    let count: usize = std::env::var("ODYSSEY_MEASURE_COUNT")
        .unwrap()
        .parse()
        .unwrap();
    let root = gio::File::for_uri(&format!("dav://127.0.0.1:{port}/"));
    glib::MainContext::default()
        .block_on(root.mount_enclosing_volume_future(
            gio::MountMountFlags::NONE,
            None::<&gio::MountOperation>,
        ))
        .unwrap();
    let cpu = || {
        let mut t = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: t is a valid writable timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) },
            0
        );
        t.tv_sec as f64 * 1000. + t.tv_nsec as f64 / 1e6
    };
    for (query, expected) in [("absent", 0), ("000.txt", count / 1000), ("entry", count)] {
        let mut first = None;
        let mut hits = 0;
        let cancel = gio::Cancellable::new();
        let before = cpu();
        let start = Instant::now();
        let skipped = remote(root.clone(), query, false, &cancel, |packet| {
            first.get_or_insert_with(|| start.elapsed().as_secs_f64() * 1000.);
            hits += packet.len();
            true
        });
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        let used = cpu() - before;
        assert_eq!((hits, skipped), (expected, 0));
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let rss = status.lines().find(|s| s.starts_with("VmRSS:")).unwrap();
        println!(
            "entries={count} hits={hits} first_ms={first:.2?} elapsed_ms={elapsed:.2} cpu_ms={used:.2} {rss}"
        );
    }
}
