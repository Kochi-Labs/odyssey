//! The worker owns a lazy, single-pass iterator. Look ahead only with recording
//! enabled and only far enough to fill one bounded review. Paths in the queue
//! have no identity proofs and must never authorize a retry.
use super::{Action, Journal};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(super) const LIMIT: usize = 32;
const MAX_BYTES: usize = 8192;
const HEADER: usize = 6;

pub(crate) struct Upcoming<I: Iterator> {
    items: I,
    ahead: VecDeque<I::Item>,
}

impl<I: ExactSizeIterator> Upcoming<I> {
    pub(crate) fn new(items: I) -> Self {
        Self {
            items,
            ahead: VecDeque::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len() + self.ahead.len()
    }

    // Only renames have a preselected target path for each item. A transfer
    // can change its target during a later conflict review.
    pub(crate) fn next(
        &mut self,
        journal: &mut Journal,
        paths: impl Fn(&I::Item) -> (&Path, Option<&Path>),
    ) -> Option<I::Item> {
        let item = self.ahead.pop_front().or_else(|| self.items.next())?;
        if journal.root.is_none() || journal.unavailable || self.len() == 0 {
            return Some(item);
        }
        let bytes = &mut journal.data;
        journal.body_start = Journal::reset_item(bytes);
        let header_end = journal.body_start + HEADER;
        bytes.extend_from_slice(b"ODQ1\0\0");
        for index in 0..LIMIT.min(self.len()) {
            if index == self.ahead.len() {
                let Some(next) = self.items.next() else { break };
                self.ahead.push_back(next);
            }
            let (source, target) = paths(&self.ahead[index]);
            let size = source.as_os_str().len() + 1 + target.map_or(0, |p| p.as_os_str().len() + 1);
            if size > header_end + MAX_BYTES - bytes.len()
                || !source.is_absolute()
                || source.file_name().is_none()
                || target.is_some_and(|path| !path.is_absolute())
                || [Some(source), target]
                    .into_iter()
                    .flatten()
                    .any(|path| path.as_os_str().as_bytes().contains(&0))
            {
                break;
            }
            bytes.extend_from_slice(source.as_os_str().as_bytes());
            bytes.push(0);
            if let Some(target) = target {
                bytes.extend_from_slice(target.as_os_str().as_bytes());
                bytes.push(0);
            }
        }
        if bytes.len() > header_end {
            let length = (bytes.len() - header_end) as u16;
            bytes[header_end - 2..header_end].copy_from_slice(&length.to_le_bytes());
            journal.body_start = bytes.len();
        }
        Some(item)
    }
}

// Envelope lengths are independent of the active payload, including its
// optional proof. Old records have no envelope and keep their wire format.
pub(super) fn split(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let Some(data) = bytes.strip_prefix(b"ODQ1") else {
        return Some((&[], bytes));
    };
    let (length, data) = data.split_first_chunk::<2>()?;
    let length = usize::from(u16::from_le_bytes(*length));
    if !(1..=MAX_BYTES).contains(&length) {
        return None;
    }
    data.split_at_checked(length)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub source: PathBuf,
    pub rename_to: Option<PathBuf>,
}

pub(super) fn decode(bytes: &[u8], action: u8, remaining: usize) -> Option<Vec<Pending>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    let mut paths = bytes.strip_suffix(&[0])?.split(|&b| b == 0);
    let mut items = Vec::new();
    while let Some(path) = paths.next() {
        if items.len() >= remaining.min(LIMIT) {
            return None;
        }
        let source = PathBuf::from(OsStr::from_bytes(path));
        let rename_to = if action == Action::Rename as u8 {
            Some(PathBuf::from(OsStr::from_bytes(paths.next()?)))
        } else {
            None
        };
        if !source.is_absolute()
            || source.file_name().is_none()
            || rename_to
                .as_ref()
                .is_some_and(|target| !target.is_absolute())
        {
            return None;
        }
        items.push(Pending { source, rename_to });
    }
    Some(items)
}

#[cfg(test)]
mod identity;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_recovery::{JOB_HEADER, Outcome, Record, load_at, store};
    use std::io;

    #[test]
    fn queue_review_advances_and_preserves_rename_bytes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        let source = Path::new(OsStr::from_bytes(b"/source/\xff\n"));
        let target = Path::new(OsStr::from_bytes(b"/target/\t\xfe"));
        let mut items = Upcoming::new(
            [
                (Path::new("/first"), Path::new("/other")),
                (Path::new("/second"), Path::new("/another")),
                (source, target),
            ]
            .into_iter(),
        );
        let mut journal = Journal::new(false, items.len());
        journal.root = Some(state.clone());
        for success in [true, false] {
            let (from, to) = items
                .next(&mut journal, |&(from, to)| (from, Some(to)))
                .unwrap();
            journal.begin(Action::Rename, from, Some(to));
            journal.outcome(success);
        }
        assert!(load_at(&state)?.is_empty());
        drop(journal);
        let review = load_at(&state)?.pop().unwrap();
        assert_eq!(review.outcome, Outcome::FailedOrInterrupted);
        assert_eq!(review.source, Path::new("/second"));
        assert_eq!(
            review.pending,
            [Pending {
                source: source.into(),
                rename_to: Some(target.into())
            }]
        );
        assert!(!review.can_restart());
        review.discard()?;
        assert!(load_at(&state)?.is_empty());
        Ok(())
    }

    #[test]
    fn queue_recording_is_opt_in_and_byte_bounded() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        let long_path = PathBuf::from(format!("/{}", "x".repeat(MAX_BYTES)));
        let mut items = Upcoming::new(
            [
                PathBuf::from("/first"),
                "/second".into(),
                "/third".into(),
                long_path,
            ]
            .into_iter(),
        );
        let mut journal = Journal::new(false, items.len());
        items.next(&mut journal, |path| (path, None)).unwrap();
        assert!(items.ahead.is_empty());
        assert_eq!(journal.data.capacity(), 0);
        journal.outcome(true);
        journal.root = Some(state.clone());
        let path = items.next(&mut journal, |path| (path, None)).unwrap();
        journal.begin(Action::Trash, &path, None);
        drop(journal);
        let review = load_at(&state)?.pop().unwrap();
        assert_eq!(
            review.pending,
            [Pending {
                source: "/third".into(),
                rename_to: None
            }]
        );
        assert_eq!(review.total, 4);
        Ok(())
    }

    #[test]
    fn queue_envelope_keeps_active_copy_proof_and_move_revision() -> io::Result<()> {
        use std::fs::{self, File};
        for action in [Action::Copy, Action::Move] {
            let fixture = tempfile::tempdir_in("/dev/shm")?;
            let base = fixture.path();
            let state = base.join("state");
            let destination = base.join("out");
            let source = base.join("first");
            let target = destination.join("first");
            let next = base.join("later");
            fs::create_dir(&destination)?;
            fs::write(&source, b"original")?;
            let mut items = Upcoming::new([source.clone(), next.clone()].into_iter());
            let mut journal = Journal::new(false, items.len());
            journal.root = Some(state.clone());
            let active = items.next(&mut journal, |path| (path, None)).unwrap();
            journal.begin(action, &active, Some(&target));
            let id = journal.data[4..JOB_HEADER].to_vec();
            let out = File::open(&destination)?;
            let original = File::open(&source)?;
            let meta = original.metadata()?;
            if matches!(action, Action::Copy) {
                journal.allow_restart(&original, &meta, &out);
            } else {
                fs::write(&target, b"published")?;
                let pending = journal.ready_to_publish(
                    &gtk::glib::uuid_string_random(),
                    &File::open(base)?,
                    &meta,
                    &out,
                    &File::open(&target)?,
                )?;
                drop(pending.unwrap());
            }
            drop(journal);
            // Earlier writers could wrap these proofs in ODQ1 without a job ID.
            let legacy = base.join("legacy");
            let (_, bytes) = store::load(&state)?.pop().unwrap();
            drop(Record::create(&legacy, &bytes[JOB_HEADER..])?);
            let old = load_at(&legacy)?.pop().unwrap();
            let review = load_at(&state)?.pop().unwrap();
            assert_eq!(old.job_id(), None);
            assert_eq!(old.ordinal, 1);
            assert_eq!(old.pending, review.pending);
            assert_eq!(old.can_restart(), review.can_restart());
            assert_eq!(old.cross_drive.is_some(), review.cross_drive.is_some());
            assert_eq!(review.job_id().unwrap().as_bytes(), id);
            assert_eq!(review.ordinal, 1);
            assert_eq!(review.source, source);
            assert_eq!(review.pending[0].source, next);
            if matches!(action, Action::Copy) {
                if meta.created().is_ok() && out.metadata()?.created().is_ok() {
                    assert!(review.can_restart());
                }
                review.discard()?;
                assert!(!target.exists());
            } else {
                review.keep_both()?;
                assert_eq!(fs::read(target)?, b"published");
            }
            assert!(load_at(&state)?.is_empty());
            assert_eq!(fs::read(source)?, b"original");
            assert!(!next.exists());
        }
        Ok(())
    }

    #[test]
    fn malformed_or_inconsistent_queue_snapshots_are_rejected() {
        for data in [
            &b"ODQ1"[..],
            b"ODQ1\0\0",
            b"ODQ1\xFF\xFF",
            b"ODQ1\x05\0/x\0",
        ] {
            assert!(split(data).is_none());
        }
        for data in [
            &b"/unterminated"[..],
            b"relative\0",
            b"/a\0/b\0",
            b"/\0",
            b"\0",
        ] {
            assert!(decode(data, Action::Copy as u8, 1).is_none());
        }
        assert!(decode(b"/a\0", Action::Rename as u8, 1).is_none());
        assert!(decode(b"/a\0relative\0", Action::Rename as u8, 1).is_none());
        assert!(decode(b"/a\0", Action::Move as u8, 0).is_none());
        assert!(decode(&b"/a\0".repeat(LIMIT + 1), Action::Move as u8, LIMIT + 1).is_none());
    }
}
