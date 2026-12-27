//! Immutable opt-in snapshots. Live traversal and readable file handles remain
//! authoritative. Hints only influence scan order, never the set of results.
mod controls;
mod resources;
mod settings;
#[cfg(test)]
mod tests;
pub(super) use controls::install;

use super::{SearchQuery, content::Filter, walk};
use gtk::{gio, glib, prelude::*};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

const BUDGET: u64 = 512 << 20;
const RESERVE: u64 = 1 << 30;
const CANDIDATES: usize = 4096;
const RETAINED_TEXT: usize = 1 << 20;

fn private(meta: &Metadata) -> bool {
    // SAFETY: geteuid takes no arguments.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

fn private_dir(base: &Path, create: bool) -> io::Result<PathBuf> {
    let dir = base.join("odyssey/content-v1");
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || !private(&meta) || fs::canonicalize(&dir)? != dir {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

fn database(dir: &Path, root: &Path) -> PathBuf {
    let digest =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, root.as_os_str().as_bytes())
            .expect("GLib provides SHA-256");
    dir.join(format!("{digest}.sqlite"))
}

fn pin(root: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    Ok(File::from(openat2(
        CWD,
        root,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?))
}
fn root_id(dir: &File) -> io::Result<[u8; 16]> {
    let m = dir.metadata()?;
    // Restrict acceleration to native ext, btrfs, XFS and tmpfs.
    if !m.is_dir()
        || !matches!(
            rustix::fs::fstatfs(dir)?.f_type as u64,
            0xef53 | 0x9123683e | 0x58465342 | 0x01021994
        )
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut id = [0; 16];
    id[..8].copy_from_slice(&m.dev().to_le_bytes());
    id[8..].copy_from_slice(&m.ino().to_le_bytes());
    Ok(id)
}

fn reader(path: &Path) -> Option<Connection> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.nlink() != 1 || !private(&meta) || meta.len() > BUDGET {
        return None;
    }
    #[cfg(test)]
    crate::tests::scroll::INDEX.hit();
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    conn.busy_timeout(Duration::ZERO).ok()?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA cache_size=-1024; BEGIN")
        .ok()?;
    Some(conn)
}

// The query closes the database before scanning. Only a bounded set of
// inode numbers survives. Missing, changed or corrupt entries can cost time
// but can neither exclude files nor disclose content.
pub(super) type Hints = HashSet<u64>;

pub(super) fn lookup(root: &Path, base: &Path, needle: &str) -> Option<Hints> {
    let folded = glib::casefold(needle);
    if folded.chars().take(3).count() < 3 {
        return None;
    }
    let dir = private_dir(base, false).ok()?;
    let path = database(&dir, root);
    let conn = reader(&path)?;
    let id: Vec<u8> = conn
        .query_row(
            "SELECT id FROM root WHERE version=2 AND length(id)=16 AND path=?1",
            [root.as_os_str().as_bytes()],
            |r| r.get(0),
        )
        .ok()?;
    if id != root_id(&pin(root).ok()?).ok()? {
        return None;
    }
    // A contentless index needs no token offsets. Intersect two literal
    // trigrams to limit the candidate set. Verify the whole phrase live.
    let first: String = folded.chars().take(3).collect();
    let last = &folded[folded.char_indices().nth_back(2)?.0..];
    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let phrase = format!("{} AND {}", quote(&first), quote(last));
    let possible = conn
        .prepare("SELECT files.inode FROM terms JOIN files ON terms.rowid=files.rowid WHERE terms MATCH ?1 LIMIT ?2")
        .ok()?
        .query_map(rusqlite::params![phrase, CANDIDATES + 1], |row| row.get::<_,i64>(0).map(|ino|ino as u64))
        .ok()?
        .collect::<rusqlite::Result<HashSet<u64>>>()
        .ok()?;
    (!possible.is_empty() && possible.len() <= CANDIDATES).then_some(possible)
}

// Pause between files without polling. Cancellation wakes a paused writer
// so closing the panel always releases its private stage and directory lock.
#[derive(Default)]
struct Pause {
    held: Mutex<bool>,
    wake: Condvar,
}

impl Pause {
    fn set(&self, value: bool) {
        *self.held.lock().unwrap() = value;
        if !value {
            self.wake.notify_all();
        }
    }
    fn wait(&self, cancel: &gio::Cancellable) -> io::Result<()> {
        let mut held = self.held.lock().unwrap();
        while *held && !cancel.is_cancelled() {
            held = self.wake.wait(held).unwrap();
        }
        if cancel.is_cancelled() {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    }
}

// Keep the common small-file buffer reusable. One large or invalid document
// must not pin its entire folded text through a pause or the rest of a build.
fn recycle_text(text: &mut String) {
    if text.capacity() > RETAINED_TEXT {
        *text = String::new();
    } else {
        text.clear();
    }
}

pub(super) struct Writer {
    policy: settings::Policy,
    throttle: resources::Throttle,
    batch_bytes: usize,
    cache: File,
    pause: Arc<Pause>,
    conn: Connection,
    pub(super) text: String,
    files: usize,
    failed: bool,
}

impl Writer {
    pub(super) fn include(&self, folder: &Path, name: &std::ffi::OsStr) -> bool {
        self.policy.include(folder, name)
    }

    pub(super) fn checkpoint(&mut self, cancel: &gio::Cancellable) -> io::Result<()> {
        recycle_text(&mut self.text);
        self.throttle.yield_if_needed(cancel);
        self.pause.wait(cancel)
    }

    pub(super) fn add(&mut self, version: &Metadata, cancel: &gio::Cancellable) {
        if cancel.is_cancelled() {
            return;
        }
        if self.insert(version).is_err() || self.failed {
            self.failed = true;
            cancel.cancel();
        }
    }
    fn insert(&mut self, meta: &Metadata) -> rusqlite::Result<()> {
        let changed = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO files VALUES(?1)")?
            .execute([meta.ino() as i64])?;
        if changed != 0 {
            let id = self.conn.last_insert_rowid();
            self.conn
                .prepare_cached("INSERT INTO terms(rowid,folded) VALUES(?1,?2)")?
                .execute(rusqlite::params![id, self.text])?;
            self.files += 1;
            self.batch_bytes += self.text.len();
            // Intermediate commits are private to the unpublished stage.
            if self.batch_bytes >= 4 << 20 || self.files.is_multiple_of(256) {
                self.conn.execute_batch("COMMIT; BEGIN")?;
                self.batch_bytes = 0;
                if free_bytes(&self.cache).unwrap_or_default() < RESERVE {
                    self.failed = true;
                }
            }
        }
        Ok(())
    }
}

fn free_bytes(cache: &File) -> io::Result<u64> {
    let space = rustix::fs::fstatvfs(cache)?;
    Ok(space.f_bavail.saturating_mul(space.f_frsize))
}

fn allowance(free: u64, used: u64) -> u64 {
    BUDGET
        .saturating_sub(used)
        .min(free.saturating_sub(RESERVE))
}

struct Report {
    files: usize,
    skipped: usize,
    bytes: u64,
}

#[cfg(test)]
fn build(
    root: &Path,
    base: &Path,
    cancel: &gio::Cancellable,
) -> Result<Report, Box<dyn std::error::Error>> {
    build_controlled(root, base, cancel, Arc::default(), "")
}

fn build_controlled(
    root: &Path,
    base: &Path,
    cancel: &gio::Cancellable,
    pause: Arc<Pause>,
    exclusions: &str,
) -> Result<Report, Box<dyn std::error::Error>> {
    let resume = pause.clone();
    cancel.connect_cancelled(move |_| resume.set(false));
    let policy = settings::Policy::parse(root, base, exclusions).ok_or("invalid policy")?;
    if !policy.eligible(root) {
        return Err("ineligible root".into());
    }
    let anchor = pin(root)?;
    let id = root_id(&anchor)?;
    let dir = private_dir(base, true)?;
    let lock = File::open(&dir)?;
    lock.try_lock()?;
    let db = database(&dir, root);
    let snapshots = settings::catalog(base)?;
    if settings::overlaps(&snapshots, root) {
        return Err("overlapping roots".into());
    }
    let previous = snapshots.iter().find(|entry| entry.db == db);
    if previous.is_some_and(|entry| !entry.can_refresh) {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    if previous.is_none() && snapshots.len() >= settings::MAX_ROOTS {
        return Err("too many indexes".into());
    }
    if previous.is_some_and(|entry| entry.exclusions != exclusions) {
        // A new exclusion takes effect even if rebuilding later fails.
        remove_snapshot(&db)?;
    }
    let pending = staging(&dir, root);
    clean_staging(&dir, &pending)?;
    let mut used = 0u64;
    for entry in fs::read_dir(&dir)? {
        used = used.saturating_add(entry?.metadata()?.len());
    }
    let available = allowance(free_bytes(&lock)?, used);
    if available < 1024 * 1024 {
        return Err("index budget exhausted".into());
    }
    let tmp = tempfile::Builder::new()
        .prefix(&pending)
        .tempfile_in(&dir)?;
    let conn = Connection::open_with_flags(
        tmp.path(),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.execute_batch(
        "PRAGMA page_size=4096; PRAGMA cache_size=-2048; PRAGMA journal_mode=OFF;
        PRAGMA synchronous=OFF; PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF;",
    )?;
    conn.pragma_update(None, "max_page_count", available / 4096)?;
    conn.execute_batch("BEGIN; CREATE TABLE root(id BLOB NOT NULL, path BLOB NOT NULL, exclusions TEXT NOT NULL, version INTEGER NOT NULL);
        CREATE TABLE files(inode INTEGER NOT NULL UNIQUE);
        CREATE VIRTUAL TABLE terms USING fts5(folded,content='',detail=none,columnsize=0,tokenize='trigram case_sensitive 1');")?;
    conn.execute(
        "INSERT INTO root VALUES(?1,?2,?3,2)",
        rusqlite::params![&id[..], root.as_os_str().as_bytes(), exclusions],
    )?;
    let mut filter = Filter::pinned(root, "index", false, anchor.into())?;
    filter.writer = Some(Writer {
        throttle: resources::Throttle::new(),
        batch_bytes: 0,
        cache: lock.try_clone()?,
        policy,
        pause,
        conn,
        text: String::new(),
        files: 0,
        failed: false,
    });
    let skipped = walk::local(
        root.to_owned(),
        &SearchQuery::new("", Default::default()),
        Some(&mut filter),
        false,
        cancel,
        |_| true,
    );
    let mut writer = filter.writer.take().unwrap();
    if writer.failed || cancel.is_cancelled() || root_id(&pin(root)?)? != id {
        return Err("interrupted".into());
    }
    writer.checkpoint(cancel)?;
    writer.conn.execute_batch("COMMIT")?;
    drop(writer.conn);
    let bytes = tmp.as_file().metadata()?.len();
    tmp.as_file().sync_all()?;
    if cancel.is_cancelled() || bytes > available || free_bytes(&lock)? < RESERVE {
        return Err("incomplete index".into());
    }
    remove_sidecars(&db)?;
    tmp.persist(db)?;
    Ok(Report {
        files: writer.files,
        skipped,
        bytes,
    })
}

fn staging(dir: &Path, root: &Path) -> String {
    format!(
        ".{}.pending-",
        database(dir, root).file_name().unwrap().to_string_lossy()
    )
}
fn clean_staging(dir: &Path, prefix: &str) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        if e.file_name().as_bytes().starts_with(prefix.as_bytes()) && e.file_type()?.is_file() {
            fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_sidecars(db: &Path) -> io::Result<()> {
    for ext in ["sqlite-journal", "sqlite-wal", "sqlite-shm"] {
        remove_if_present(&db.with_extension(ext))?;
    }
    Ok(())
}

fn remove_snapshot(db: &Path) -> io::Result<()> {
    remove_if_present(db)?;
    remove_sidecars(db)?;
    let prefix = format!(".{}.pending-", db.file_name().unwrap().to_string_lossy());
    clean_staging(db.parent().unwrap(), &prefix)
}

fn erase_db(db: &Path, base: &Path) -> io::Result<()> {
    let dir = match private_dir(base, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if db.parent() != Some(dir.as_path()) || !settings::valid_db(db) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let lock = File::open(&dir)?;
    lock.try_lock().map_err(io::Error::other)?;
    remove_snapshot(db)
}

#[cfg(test)]
fn erase(root: &Path, base: &Path) -> io::Result<()> {
    erase_db(&database(&base.join("odyssey/content-v1"), root), base)
}
