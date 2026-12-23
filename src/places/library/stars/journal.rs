//! A single pending no-replace rename under the Starred lock. The file
//! operation is independent of metadata errors. Recovery needs both the
//! original root identity at the destination and each note's own file identity.
use super::*;
use gtk::{gio, prelude::*};

const JOURNAL: &str = ".pending-move";
const VERSION: &str = "odyssey-note-move-v1";
const LIMIT: u64 = 8 * 1024 * 1024;

// A batch often contains many unrelated folders. Cache only candidate
// paths, never note contents. Atomic record replacement changes the store
// directory's revision, and every candidate is re-read under its lock.
#[derive(Default)]
pub(crate) struct MoveIndex {
    revision: Option<(u64, u64, i64, i64)>,
    paths: std::collections::BTreeMap<std::path::PathBuf, String>,
}

type BatchScan<'a> = (&'a mut MoveIndex, &'a dyn Fn() -> io::Result<()>);

impl MoveIndex {
    pub(crate) fn track(
        &mut self,
        from: &Path,
        to: &Path,
        check: &dyn Fn() -> io::Result<()>,
        rename: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        track_move(
            &super::super::stars_dir(),
            from,
            from,
            to,
            Some((self, check)),
            || {
                check()?;
                rename()
            },
        )
    }

    fn visit(
        &mut self,
        dir: &Path,
        lock: &File,
        from: &Path,
        check: &dyn Fn() -> io::Result<()>,
        mut include: impl FnMut(Item) -> io::Result<()>,
    ) -> io::Result<()> {
        let m = lock.metadata()?;
        let stamp = (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
        if self.revision != Some(stamp) {
            self.revision = None;
            self.paths.clear();
            let mut budget = LIMIT as usize;
            let mut cacheable = true;
            scan(dir, check, |item| {
                if item.is_bound()
                    && let Some(path) = crate::file_manager::local_uri(&item.uri)
                {
                    if cacheable {
                        if let Some(left) =
                            budget.checked_sub(path.as_os_str().len() + item.uri.len() + 128)
                        {
                            budget = left;
                            self.paths.insert(path.clone(), item.uri.clone());
                        } else {
                            cacheable = false;
                            self.paths.clear();
                        }
                    }
                    if path.starts_with(from) {
                        include(item)?;
                    }
                }
                Ok(())
            })?;
            self.revision = cacheable.then_some(stamp);
        } else {
            for (path, uri) in self.paths.range(from.to_owned()..) {
                check()?;
                if !path.starts_with(from) {
                    break;
                }
                if let Some(item) = raw_existing(dir, uri)? {
                    include(item)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn warn(error: &io::Error) {
    eprintln!(
        "Could not relocate saved metadata. Check Starred for retained records ({:?}).",
        error.kind()
    );
}

// Retain the lock from the snapshot until publication, including across
// renameat2. Only the outcome of that operation is returned to Undo.
pub(in crate::places::library) fn track_move(
    dir: &Path,
    from: &Path,
    source: &Path,
    to: &Path,
    batch: Option<BatchScan<'_>>,
    rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let lock = match prepare(dir, from, source, to, batch) {
        Ok(Some(lock)) => lock,
        Ok(None) => return rename(),
        Err(error) => {
            warn(&error);
            return rename();
        }
    };
    let result = rename();
    let metadata = if result.is_ok() {
        recover(dir, &lock)
    } else {
        clear(dir, &lock)
    };
    if let Err(error) = metadata {
        warn(&error);
    }
    result
}

fn uri(path: &Path) -> String {
    gio::File::for_path(path).uri().into()
}

fn fingerprint(note: &Item) -> String {
    let (dev, ino, sec, ns) = note.revision.expect("stored note");
    let data = encode(note, note.starred, &note.annotation);
    key(&format!("{dev}:{ino}:{sec}:{ns}\n{data}"))
}

fn destination(note: &Item, from: &Path, to: &Path) -> Option<Item> {
    note.identity.as_ref()?;
    let source = crate::file_manager::local_uri(&note.uri)?;
    let suffix = source.strip_prefix(from).ok()?;
    let path = if suffix.as_os_str().is_empty() {
        to.to_owned()
    } else {
        to.join(suffix)
    };
    let mut moved = note.clone();
    moved.uri = uri(&path);
    moved.revision = None;
    valid(&moved.uri).then_some(moved)
}

// For a restore, `from` is the logical original location and `source`
// is the physical Trash payload. Never make a library entry for the payload.
pub(super) fn prepare(
    dir: &Path,
    from: &Path,
    source: &Path,
    to: &Path,
    batch: Option<BatchScan<'_>>,
) -> io::Result<Option<File>> {
    let Some(lock) = lock_existing(dir)? else {
        return Ok(None);
    };
    if !from.is_absolute()
        || !source.is_absolute()
        || !to.is_absolute()
        || dir.starts_with(source)
        || from == to
        || to.try_exists()?
    {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(source)?;
    let mut rows = String::new();
    let mut include = |note: Item| -> io::Result<()> {
        let Some(moved) = destination(&note, from, to) else {
            return Ok(());
        };
        // Even an identical pre-existing destination could be an independent
        // note for a hard link. Record only vacant slots.
        let Some(physical) = destination(&note, from, source) else {
            return Ok(());
        };
        if let Err(error) = validate(&physical) {
            warn(&error);
            return Ok(());
        }
        if fs::symlink_metadata(dir.join(key(&moved.uri))).is_ok() {
            warn(&io::ErrorKind::AlreadyExists.into());
            return Ok(());
        }
        rows.push_str(&format!("\n{} {}", key(&note.uri), fingerprint(&note)));
        if rows.len() as u64 > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(())
    };
    if meta.is_dir() {
        if let Some((index, check)) = batch {
            index.visit(dir, &lock, from, check, include)?;
        } else {
            scan(dir, &|| Ok(()), include)?;
        }
    } else if meta.is_file()
        && let Some(note) = raw_existing(dir, &uri(from))?
    {
        include(note)?;
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let id = object_identity(source, true)?;
    let body = format!(
        "{VERSION}\n{id}\n{}\n{}\n{}{rows}",
        uri(from),
        uri(source),
        uri(to)
    );
    let data = format!("{}\n{body}", key(&body));
    if data.len() as u64 > LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    stage(dir, &data)?
        .persist_noclobber(dir.join(JOURNAL))
        .map_err(|e| e.error)?;
    lock.sync_all()?;
    Ok(Some(lock))
}

fn clear(dir: &Path, lock: &File) -> io::Result<()> {
    fs::remove_file(dir.join(JOURNAL))?;
    lock.sync_all()
}

fn local(value: &str) -> io::Result<std::path::PathBuf> {
    crate::file_manager::local_uri(value)
        .filter(|path| valid(value) && uri(path) == value)
        .ok_or(io::ErrorKind::InvalidData.into())
}

pub(super) fn recover(dir: &Path, lock: &File) -> io::Result<()> {
    let file = match open_record(&dir.join(JOURNAL)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let meta = file.metadata()?;
    let invalid = io::ErrorKind::InvalidData;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(invalid.into());
    }
    let mut data = String::new();
    file.take(LIMIT + 1).read_to_string(&mut data)?;
    let (checksum, body) = data.split_once('\n').ok_or(invalid)?;
    let mut lines = body.split('\n');
    if data.len() as u64 != meta.len()
        || data.contains('\0')
        || checksum != key(body)
        || lines.next() != Some(VERSION)
    {
        return Err(invalid.into());
    }
    let id = lines.next().ok_or(invalid)?;
    let from = local(lines.next().ok_or(invalid)?)?;
    let source = local(lines.next().ok_or(invalid)?)?;
    let to = local(lines.next().ok_or(invalid)?)?;
    if lines.clone().any(|line| {
        line.len() != 129
            || line.as_bytes()[64] != b' '
            || !line
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 64 || b.is_ascii_hexdigit())
    }) {
        return Err(invalid.into());
    }
    // A crash before rename leaves the source intact. Never infer a move
    // from a second name for the same inode, or from a replacement directory.
    match object_identity(&source, true) {
        Ok(found) if found == id => return clear(dir, lock),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // An offline volume is not proof that the rename failed. Preserve the
    // intent until the original object can be verified at either endpoint.
    if object_identity(&to, true)? != id {
        return Err(io::Error::other("The moved item cannot be verified."));
    }
    let catalog = Catalog::read(dir)?;
    for line in lines {
        let (name, expected) = line.split_once(' ').ok_or(invalid)?;
        let path = dir.join(name);
        let note = match read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let Some(note) = note.filter(|n| fingerprint(n) == expected) else {
            warn(&io::ErrorKind::InvalidData.into());
            continue;
        };
        let moved = destination(&note, &from, &to).ok_or(invalid)?;
        // A restore to another name may leave the original URI occupied by
        // a hard link. Keep its note if the old association is still valid.
        if validate(&moved).is_err() || (source != from && validate(&note).is_ok()) {
            warn(&io::ErrorKind::InvalidData.into());
            continue;
        }
        let target = dir.join(key(&moved.uri));
        if !target.try_exists()? {
            let data = encode(&moved, moved.starred, &moved.annotation);
            if data.len() as u64 > MAX_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let tmp = stage(dir, &data)?;
            if let Err(error) = validate(&moved) {
                warn(&error);
                continue;
            }
            tmp.persist_noclobber(&target).map_err(|e| e.error)?;
        }
        lock.sync_all()?;
        // Re-read both slots after syncing. A previous attempt may have
        // published the destination, or another writer may have edited it.
        let mut current = read(&target)?;
        if let Some(item) = &mut current {
            item.revision = None;
        }
        if current.as_ref() == Some(&moved)
            && read(&path)?.as_ref() == Some(&note)
            && validate(&moved).is_ok()
        {
            fs::remove_file(path)?;
            badges::changed(dir, &note.uri, &Annotation::default());
            let moved = resolve(moved, &catalog);
            badges::changed(dir, &moved.uri, &moved.annotation);
        } else {
            warn(&io::ErrorKind::AlreadyExists.into());
        }
    }
    lock.sync_all()?;
    clear(dir, lock)
}
