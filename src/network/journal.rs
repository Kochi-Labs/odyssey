//! One atomic checkpoint per active item. No file contents or login details.
use super::{Item, download::Checkpoint};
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
    lock: std::sync::Arc<std::sync::Mutex<Option<Record>>>,
}

struct Record {
    handle: fs::File,
    partial: Option<Partial>,
}

#[derive(Clone)]
enum Partial {
    Download(Checkpoint),
    Upload { id: String, offset: u64 },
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

    pub fn checkpoint(&self) -> Option<Checkpoint> {
        match self.lock.lock().unwrap().as_ref()?.partial.as_ref()? {
            Partial::Download(checkpoint) => Some(checkpoint.clone()),
            Partial::Upload { .. } => None,
        }
    }

    pub fn upload(&self) -> Option<String> {
        match self.lock.lock().unwrap().as_ref()?.partial.as_ref()? {
            Partial::Upload { id, .. } => Some(id.clone()),
            Partial::Download(_) => None,
        }
    }

    pub fn offset(&self) -> u64 {
        self.lock
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|r| r.partial.as_ref())
            .map_or(0, |partial| match partial {
                Partial::Download(d) => d.offset,
                Partial::Upload { offset, .. } => *offset,
            })
    }

    pub fn save(&self, item: &Item, download: Option<&Checkpoint>) -> io::Result<()> {
        self.store(item, download.cloned().map(Partial::Download))
    }

    pub fn save_upload(&self, item: &Item, id: &str, offset: u64) -> io::Result<()> {
        self.store(
            item,
            Some(Partial::Upload {
                id: id.into(),
                offset,
            }),
        )
    }

    fn store(&self, item: &Item, partial: Option<Partial>) -> io::Result<()> {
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
        match &partial {
            Some(Partial::Download(download)) => writeln!(file, "{download}")?,
            Some(Partial::Upload { id, offset }) => writeln!(file, "upload-v1 {id} {offset}")?,
            None => (),
        }
        if file.as_file().metadata()?.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut guard = self.lock.lock().unwrap();
        // A fresh job (including the next item after a discard) owns no
        // checkpoint. Never displace an unrelated entry at that name.
        let handle = match guard.as_ref() {
            None => file.persist_noclobber(&self.path)?,
            Some(record) if owns(&record.handle, &self.path) => file.persist(&self.path)?,
            Some(_) => return Err(io::ErrorKind::InvalidData.into()),
        };
        *guard = Some(Record { handle, partial });
        Ok(())
    }

    pub fn discard(&self) {
        let mut guard = self.lock.lock().unwrap();
        if let Some(record) = guard.as_ref()
            && owns(&record.handle, &self.path)
        {
            if let Some(Partial::Download(partial)) = &record.partial {
                partial.discard();
            }
            let _ = fs::remove_file(&self.path);
        }
        guard.take();
    }
}

const MAX_BYTES: u64 = 65536;

pub(super) fn owns(handle: &fs::File, path: &std::path::Path) -> bool {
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

fn parse(s: &str) -> Option<(Item, Option<Partial>)> {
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
    let partial = match lines.next() {
        Some(line) if !source.is_native() && target.is_native() => {
            Some(Partial::Download(Checkpoint::parse(line, target.path()?)?))
        }
        Some(line) if source.is_native() && super::upload::supported(&target) => {
            let (id, bytes) = line.strip_prefix("upload-v1 ")?.split_once(' ')?;
            let offset = bytes.parse::<u64>().ok()?;
            if !glib::uuid_string_is_valid(id) || offset > i64::MAX as u64 {
                return None;
            }
            Some(Partial::Upload {
                id: id.into(),
                offset,
            })
        }
        Some(_) => return None,
        None => None,
    };
    if lines.next().is_some()
        || (source.is_native() && target.is_native())
        || version.len() != 64
        || !version.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some((
        Item {
            source,
            target,
            version: Some(version.into()),
            reviewed_parent: None,
            moving: false,
            started: true,
        },
        partial,
    ))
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
            let (item, partial) = parse(&text)?;
            Some((
                Journal {
                    path,
                    lock: std::sync::Arc::new(std::sync::Mutex::new(Some(Record {
                        handle,
                        partial,
                    }))),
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
fn download_records_require_a_safe_stage_name_and_local_target() {
    let header = format!("sftp://host/a\nfile:///tmp/b\n{}\n", "a".repeat(64));
    assert!(parse(&header).unwrap().1.is_none());
    let line = format!(
        "download-v1 {} 1 2 3 4 5 {}",
        glib::uuid_string_random(),
        "f".repeat(64)
    );
    let valid = format!("{header}{line}");
    let (_, Some(Partial::Download(saved))) = parse(&valid).unwrap() else {
        panic!()
    };
    assert_eq!(saved.to_string(), line);
    for bad in [
        valid.replace("file:///tmp/b", "sftp://host/b"),
        valid.replace("download-v1 ", "download-v1 ../"),
        valid.replace(" 5 ", " -5 "),
        valid.replace(" 5 ", " 9223372036854775808 "),
        format!("{valid}\nextra"),
    ] {
        assert!(parse(&bad).is_none());
    }
}

#[test]
fn upload_records_require_a_uuid_and_local_source_on_a_supported_backend() {
    let prefix = format!(
        "file:///tmp/input\nsftp://host/output\n{}\n",
        "a".repeat(64)
    );
    let id = glib::uuid_string_random();
    let valid = format!("{prefix}upload-v1 {id} 131072");
    assert!(parse(&valid).is_some());
    for bad in [
        valid.replace("sftp:", "dav:"),
        valid.replace("file:///tmp/input", "sftp://other/input"),
        valid.replace(id.as_str(), "../other"),
        valid.replace("131072", "-1"),
        format!("{valid} extra"),
        format!("{valid}\nmore"),
    ] {
        assert!(parse(&bad).is_none());
    }
}

#[test]
fn new_checkpoint_never_replaces_an_unclaimed_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = Journal::new();
    let mut other = Journal::new();
    record.path = dir.path().join("network/checkpoint");
    other.path.clone_from(&record.path);
    let item = Item {
        source: gio::File::for_path(dir.path().join("source")),
        target: gio::File::for_uri("sftp://host/output"),
        version: Some("a".repeat(64)),
        reviewed_parent: None,
        moving: false,
        started: true,
    };
    let id = glib::uuid_string_random();
    record.save_upload(&item, &id, 10).unwrap();
    let first = fs::read(&record.path).unwrap();
    assert_eq!(
        other.save_upload(&item, &id, 20).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    other.discard();
    assert_eq!(fs::read(&record.path).unwrap(), first);
    record.save_upload(&item, &id, 30).unwrap();
    assert_eq!(record.offset(), 30);
    record.discard();
    assert!(!record.path.exists());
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
    *record.lock.lock().unwrap() = Some(Record {
        handle: file,
        partial: None,
    });
    fs::rename(&record.path, dir.path().join("old")).unwrap();
    fs::write(&record.path, "other instance").unwrap();
    record.discard();
    assert_eq!(fs::read(&record.path).unwrap(), b"other instance");
}
