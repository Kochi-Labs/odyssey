//! One atomic checkpoint per active item. No file contents or login details.
use super::Item;
use gtk::{gio, glib, prelude::*};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

#[derive(Clone)]
pub(super) struct Journal {
    pub path: PathBuf,
    // The application supports concurrent instances. Only an orphaned
    // checkpoint may be offered for recovery in a different process.
    lock: std::sync::Arc<std::sync::Mutex<Option<fs::File>>>,
}

fn root() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"))
        .join("odyssey/network")
}

impl Journal {
    pub fn new() -> Self {
        Self {
            path: root().join(glib::uuid_string_random().as_str()),
            lock: Default::default(),
        }
    }

    pub fn save(&self, item: &Item) -> io::Result<()> {
        let Some(version) = &item.version else {
            return Ok(());
        };
        let path = self.path.parent().unwrap();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        let meta = fs::symlink_metadata(path)?;
        // SAFETY: geteuid has no arguments.
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut file = tempfile::NamedTempFile::new_in(path)?;
        file.as_file().try_lock().map_err(io::Error::other)?;
        writeln!(
            file,
            "{}\n{}\n{}",
            item.source.uri(),
            item.target.uri(),
            version
        )?;
        let handle = file.persist(&self.path)?;
        *self.lock.lock().unwrap() = Some(handle);
        Ok(())
    }

    pub fn discard(&self) {
        let mut guard = self.lock.lock().unwrap();
        if let Some(handle) = guard.as_ref()
            && owns(handle, &self.path)
        {
            let _ = fs::remove_file(&self.path);
        }
        guard.take();
    }
}

const MAX_BYTES: u64 = 65536;

fn owns(handle: &fs::File, path: &std::path::Path) -> bool {
    let (Ok(open), Ok(link)) = (handle.metadata(), fs::symlink_metadata(path)) else {
        return false;
    };
    open.is_file()
        && open.nlink() == 1
        && open.mode() & 0o077 == 0
        // SAFETY: geteuid has no arguments.
        && open.uid() == unsafe { libc::geteuid() }
        && (open.dev(), open.ino()) == (link.dev(), link.ino())
}

fn parse(s: &str) -> Option<Item> {
    let mut lines = s.lines();
    let file = |uri: &str| {
        if let Ok((path, None)) = glib::filename_from_uri(uri) {
            return (path.is_absolute() && path.file_name().is_some())
                .then(|| gio::File::for_path(path));
        }
        crate::places::remote_folder(uri).ok()
    };
    let source = file(lines.next()?)?;
    let target = file(lines.next()?)?;
    let version = lines.next()?;
    if lines.next().is_some()
        || (source.is_native() && target.is_native())
        || version.len() != 64
        || !version.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(Item {
        source,
        target,
        version: Some(version.into()),
        moving: false,
        started: true,
    })
}

pub(super) fn load() -> Vec<(Journal, Item)> {
    let Ok(meta) = fs::symlink_metadata(root()) else {
        return vec![];
    };
    // SAFETY: geteuid has no arguments.
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
        return vec![];
    }
    let Ok(entries) = fs::read_dir(root()) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|entry| {
            if !glib::uuid_string_is_valid(entry.file_name().to_str()?)
                || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            let path = entry.path();
            let handle = fs::File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
                .ok()?;
            handle.try_lock().ok()?;
            if !owns(&handle, &path) {
                return None;
            }
            let mut text = String::new();
            (&handle)
                .take(MAX_BYTES + 1)
                .read_to_string(&mut text)
                .ok()?;
            if text.len() as u64 > MAX_BYTES {
                return None;
            }
            let item = parse(&text)?;
            Some((
                Journal {
                    path,
                    lock: std::sync::Arc::new(std::sync::Mutex::new(Some(handle))),
                },
                item,
            ))
        })
        .take(128)
        .collect()
}

#[test]
fn credentials_and_local_replays_are_rejected() {
    for uri in [
        "sftp://alice:secret@host/a",
        "sftp://host/a?secret",
        "file:///tmp/a",
    ] {
        assert!(parse(&format!("{uri}\nfile:///tmp/b\n{}", "a".repeat(64))).is_none());
    }
}

#[test]
fn discard_leaves_replaced_checkpoints_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = Journal::new();
    record.path = dir.path().join("checkpoint");
    let file = tempfile::NamedTempFile::new_in(dir.path())
        .unwrap()
        .persist(&record.path)
        .unwrap();
    assert!(owns(&file, &record.path));
    *record.lock.lock().unwrap() = Some(file);
    fs::rename(&record.path, dir.path().join("old")).unwrap();
    fs::write(&record.path, "other instance").unwrap();
    record.discard();
    assert_eq!(fs::read(&record.path).unwrap(), b"other instance");
}
