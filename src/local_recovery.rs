//! A worker records its active local item and a bounded queue snapshot for
//! review after process exit. Only the current item can offer a guarded copy.
mod moves;
mod restart;
use restart::Restart;
pub(crate) use restart::supported;
mod preference;
mod queue;
pub(crate) use queue::Upcoming;
mod store;
use crate::i18n::mark;
pub(crate) use preference::{enabled, set_enabled};
use std::{
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
pub(crate) use store::Outcome;
use store::Record;

// ODJ1 + one random UUID per worker batch + optional ODQ1 + ODL1/2/3.
// The persisted success/failure counts already identify the current ordinal.
const JOB_PREFIX: &[u8; 4] = b"ODJ1";
const UUID_LEN: usize = 36;
const JOB_HEADER: usize = JOB_PREFIX.len() + UUID_LEN;

fn root() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| gtk::glib::home_dir().join(".local/state"))
        .join("odyssey/local")
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Copy = 1,
    Move,
    Rename,
    Trash,
}

pub(crate) struct Review {
    handle: Record,
    restart: Option<Restart>,
    job_id: Option<[u8; UUID_LEN]>,
    pub ordinal: usize,
    pub cross_drive: Option<moves::MoveReview>,
    pub operation: &'static str,
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub pending: Vec<queue::Pending>,
    pub outcome: Outcome,
    // These counts exclude the recorded item.
    pub completed: usize,
    pub failed: usize,
    pub total: usize,
}

impl Review {
    // Display only. Legacy records have no batch ID and cannot be grouped.
    pub fn job_id(&self) -> Option<&str> {
        std::str::from_utf8(self.job_id.as_ref()?).ok()
    }

    pub fn discard(&self) -> io::Result<()> {
        if let Some(item) = &self.cross_drive {
            return self.handle.resolve(&item.revision, || Ok(()));
        }
        self.handle.discard()
    }

    fn decode(handle: Record, bytes: &[u8]) -> Option<Self> {
        let revision = bytes;
        let (job_id, bytes) = if let Some(data) = bytes.strip_prefix(JOB_PREFIX) {
            let (id, body) = data.split_first_chunk::<UUID_LEN>()?;
            let text = std::str::from_utf8(id).ok()?;
            if id[14] != b'4'
                || !matches!(id[19], b'8' | b'9' | b'a' | b'b')
                || text.contains('\0')
                || !gtk::glib::uuid_string_is_valid(text)
            {
                return None;
            }
            (Some(*id), body)
        } else {
            (None, bytes)
        };
        let (pending, bytes) = queue::split(bytes)?;
        let mut cross_drive = None;
        let (data, restart) = if bytes.starts_with(b"ODL3") {
            let (body, item) = moves::MoveReview::decode(revision, bytes)?;
            if body.first() != Some(&(Action::Move as u8)) {
                return None;
            }
            handle.release().ok()?;
            cross_drive = Some(item);
            (body, None)
        } else if let Some(data) = bytes.strip_prefix(b"ODL2") {
            let (body, proof) = data.split_at_checked(data.len().checked_sub(restart::SIZE)?)?;
            (body, Some(Restart::decode(proof)?))
        } else {
            (bytes.strip_prefix(b"ODL1")?, None)
        };
        let (&action, mut remaining) = data.split_first()?;
        if restart.is_some() && action != Action::Copy as u8 {
            return None;
        }
        let operation = match action {
            1 => "Copy",
            2 if cross_drive.is_some() => mark("Cross-drive move"),
            2 => "Move",
            3 => "Rename",
            4 => "Move to Trash",
            _ => return None,
        };
        let mut count = || {
            let (number, rest) = remaining.split_at_checked(8)?;
            remaining = rest;
            usize::try_from(u64::from_le_bytes(number.try_into().ok()?)).ok()
        };
        let total = count()?;
        let completed = count()?;
        let failed = count()?;
        let ordinal = completed.checked_add(failed)?.checked_add(1)?;
        let pending = queue::decode(pending, action, total.checked_sub(ordinal)?)?;
        let mut paths = remaining.split(|&byte| byte == 0);
        let source = PathBuf::from(OsStr::from_bytes(paths.next()?));
        let target = paths
            .next()
            .map(|raw| PathBuf::from(OsStr::from_bytes(raw)));
        if !source.is_absolute()
            || paths.next().is_some()
            || (action == Action::Trash as u8) != target.is_none()
            || target.as_ref().is_some_and(|path| !path.is_absolute())
        {
            return None;
        }
        // Once the worker has reported a result, the copy is review-only
        // even if the destination has since disappeared.
        let outcome = handle.outcome;
        let restart = restart.filter(|_| {
            outcome == Outcome::Unknown
                && target
                    .as_ref()
                    .is_some_and(|dest| restart::valid_paths(&source, dest))
        });
        Some(Self {
            handle,
            job_id,
            ordinal,
            cross_drive,
            restart,
            operation,
            source,
            target,
            pending,
            outcome,
            total,
            completed,
            failed,
        })
    }
}

fn load_at(root: &Path) -> io::Result<Vec<Review>> {
    store::load_valid(root, store::MAX_RECORDS, |(handle, data)| {
        Review::decode(handle, &data)
    })
}

pub(crate) fn load() -> io::Result<Vec<Review>> {
    load_at(&root())
}

pub(crate) fn available() -> bool {
    // The toolbar only needs a yes/no answer. Validate the same payload as
    // the panel, but release the first valid record before returning.
    store::load_valid(&root(), 1, |(handle, data)| {
        Review::decode(handle, &data).map(drop)
    })
    .is_ok_and(|found| !found.is_empty())
}

// Creating state under the source would mutate the tree and could export
// the active record with the copy. Resolve symlinks in existing ancestors
// even before the private directory has been created.
fn inside_source(root: &Path, source: &Path) -> io::Result<bool> {
    use std::{fs, os::unix::fs::MetadataExt};
    if root.starts_with(source) {
        return Ok(true);
    }
    let meta = match fs::symlink_metadata(source) {
        Ok(meta) if meta.is_dir() => meta,
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for parent in root.ancestors() {
        let resolved = match parent.canonicalize() {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for ancestor in resolved.ancestors() {
            let item = fs::metadata(ancestor)?;
            if (item.dev(), item.ino()) == (meta.dev(), meta.ino()) {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(true)
}

pub(crate) struct Journal {
    root: Option<PathBuf>,
    record: Option<Record>,
    data: Vec<u8>,
    body_start: usize,
    total: usize,
    completed: usize,
    failed: usize,
    unavailable: bool,
}

impl Journal {
    pub fn new(enabled: bool, total: usize) -> Self {
        Self {
            root: enabled.then(root),
            record: None,
            data: Vec::new(),
            body_start: 0,
            total,
            completed: 0,
            failed: 0,
            unavailable: false,
        }
    }

    // The prefix stays with the batch when a cross-drive item takes its
    // own record. Disabled journals never allocate an ID or a buffer.
    fn reset_item(data: &mut Vec<u8>) -> usize {
        if data.is_empty() {
            data.extend_from_slice(JOB_PREFIX);
            data.extend_from_slice(gtk::glib::uuid_string_random().as_bytes());
        }
        data.truncate(JOB_HEADER);
        JOB_HEADER
    }

    // Recording is best effort. An unwritable state directory must not prevent
    // a user from moving files to free space. Surface failures in Operations.
    pub fn transfer(&mut self, action: Action, source: &Path, destination: &Path, name: &OsStr) {
        if self.root.is_some() && !self.unavailable {
            self.begin(action, source, Some(&destination.join(name)));
        }
    }

    pub fn begin(&mut self, action: Action, source: &Path, target: Option<&Path>) {
        let Some(root) = self.root.as_deref() else {
            return;
        };
        if self.unavailable {
            return;
        }
        if !source.is_absolute()
            || target.is_some_and(|p| !p.is_absolute())
            || source
                .as_os_str()
                .len()
                .saturating_add(target.map_or(0, |p| p.as_os_str().len()))
                > store::MAX_BYTES - JOB_HEADER - 30
            || inside_source(root, source).unwrap_or(true)
            || target.is_some_and(|path| root.starts_with(path))
        {
            self.disable();
            return;
        }
        // Keep room for the authoritative current item and its proof even
        // when a very long path leaves no space for the queue snapshot.
        let reserved = 30
            + source.as_os_str().len()
            + target.map_or(0, |path| path.as_os_str().len())
            + moves::SIZE.max(restart::SIZE);
        let data = &mut self.data;
        if self.body_start == 0 || self.body_start + reserved > store::MAX_BYTES {
            self.body_start = Self::reset_item(data);
        }
        data.truncate(self.body_start);
        data.extend_from_slice(b"ODL1");
        data.push(action as u8);
        for value in [self.total, self.completed, self.failed] {
            data.extend_from_slice(&(value as u64).to_le_bytes());
        }
        data.extend_from_slice(source.as_os_str().as_bytes());
        if let Some(path) = target {
            data.push(0);
            data.extend_from_slice(path.as_os_str().as_bytes());
        }
        let result = match &mut self.record {
            Some(handle) => handle.replace(data),
            None => Record::create(root, data).map(|handle| self.record = Some(handle)),
        };
        if result.is_err() {
            self.disable();
        }
    }

    fn disable(&mut self) {
        self.unavailable = true;
        if let Some(handle) = self.record.take() {
            let _ = handle.discard();
        }
    }

    pub fn outcome(&mut self, success: bool) {
        self.body_start = 0;
        if let Some(record) = &mut self.record
            && record.settle(success).is_err()
        {
            self.disable();
        }
        if success {
            self.completed += 1;
        } else {
            self.failed += 1;
        }
    }

    // A worker that unwinds or exits without finish() leaves a review record.
    pub fn finish(self) -> bool {
        let cleanup_failed = self.record.is_some_and(|record| record.discard().is_err());
        self.unavailable || cleanup_failed
    }
}

#[cfg(test)]
mod tests;
