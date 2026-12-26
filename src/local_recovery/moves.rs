//! One cross-drive item leaves the ordinary batch journal before publication.
//! After publication, only verified cleanup or an explicit non-destructive
//! decision retires it. No stored path is ever used to remove a user file.
use super::{Journal, Record, Review, restart};
use crate::i18n::tr;
use std::{
    fs::{self, File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    time::UNIX_EPOCH,
};

const READY: u8 = 1;
const CLEANING: u8 = 2;
const UUID: usize = 36;
const WORDS: usize = 4 * 4;
pub(super) const SIZE: usize = UUID + WORDS * 8 + 1;

fn identity(meta: &Metadata) -> [u64; 4] {
    let born = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    [
        meta.dev(),
        meta.ino(),
        born.map_or(u64::MAX, |d| d.as_secs()),
        born.map_or(u64::MAX, |d| u64::from(d.subsec_nanos())),
    ]
}

pub(crate) struct MoveReview {
    pub cleaning: bool,
    id: String,
    pub(super) revision: Vec<u8>,
}

impl MoveReview {
    pub(super) fn decode<'a>(revision: &[u8], bytes: &'a [u8]) -> Option<(&'a [u8], Self)> {
        let (body, proof) = bytes.split_at_checked(bytes.len().checked_sub(SIZE)?)?;
        let id = std::str::from_utf8(&proof[..UUID]).ok()?;
        if id.contains('\0') || !gtk::glib::uuid_string_is_valid(id) {
            return None;
        }
        let cleaning = match *proof.last()? {
            READY => false,
            CLEANING => true,
            _ => return None,
        };
        Some((
            body.get(4..)?,
            Self {
                cleaning,
                id: id.to_owned(),
                revision: revision.to_vec(),
            },
        ))
    }

    pub(crate) fn stage(&self, target: &std::path::Path) -> PathBuf {
        target.with_file_name(format!(".odyssey-transfer-{}", self.id))
    }

    // Check named parents and roots only on demand. Even matching root IDs
    // cannot authorize a destructive replay or establish tree completeness.
    fn check(&self, record: &Review) -> io::Result<()> {
        let source = &record.source;
        let target = record.target.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        if !restart::valid_paths(source, target) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let offset = self.revision.len() - WORDS * 8 - 1;
        let mut words = self.revision[offset..].as_chunks::<8>().0.iter();
        for meta in [
            fs::metadata(source.parent().unwrap())?,
            fs::symlink_metadata(source)?,
            fs::metadata(target.parent().unwrap())?,
            fs::symlink_metadata(target)?,
        ] {
            for field in identity(&meta) {
                if words.next() != Some(&field.to_le_bytes()) {
                    return Err(io::Error::other("A move location changed"));
                }
            }
        }
        Ok(())
    }
}

impl Review {
    pub(crate) fn keep_both(&self) -> io::Result<()> {
        let item = self
            .cross_drive
            .as_ref()
            .filter(|item| !item.cleaning)
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.handle.resolve(&item.revision, || item.check(self))
    }

    pub(crate) fn check_move(&self) -> io::Result<()> {
        let item = self
            .cross_drive
            .as_ref()
            .ok_or(io::ErrorKind::InvalidInput)?;
        // A stale READY review must not offer Keep Both once cleanup has
        // started, even when both root inodes still match.
        let _claim = self.handle.claim_revision(&item.revision)?;
        item.check(self)
    }
}

pub(crate) struct PendingMove {
    record: Record,
    root: PathBuf,
    bytes: Vec<u8>,
}

impl Journal {
    pub(crate) fn preflight_move(&self) -> io::Result<()> {
        if self.root.is_some()
            && (self.record.is_none()
                || !self.data[self.body_start..].starts_with(b"ODL1\x02")
                || self.data.len() + SIZE > super::store::MAX_BYTES)
        {
            return Err(io::Error::other(
                tr("Cannot save a cross-drive move record. The original was kept.").to_string(),
            ));
        }
        Ok(())
    }

    pub(crate) fn ready_to_publish(
        &mut self,
        id: &str,
        source_parent: &File,
        source: &Metadata,
        destination: &File,
        staged: &File,
    ) -> io::Result<Option<PendingMove>> {
        let Some(root) = &self.root else {
            return Ok(None);
        };
        self.preflight_move()?;
        let record = self.record.as_mut().unwrap();
        if !gtk::glib::uuid_string_is_valid(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = self.data.clone();
        bytes[self.body_start..][..4].copy_from_slice(b"ODL3");
        bytes.extend_from_slice(id.as_bytes());
        for item in [
            &source_parent.metadata()?,
            source,
            &destination.metadata()?,
            &staged.metadata()?,
        ] {
            for field in identity(item) {
                bytes.extend_from_slice(&field.to_le_bytes());
            }
        }
        bytes.push(READY);
        record.checkpoint(root, &bytes)?;
        // The application and local journal folders may both be new.
        for parent in root.ancestors().skip(1).take(2) {
            File::open(parent)?.sync_all()?;
        }
        Ok(Some(PendingMove {
            record: self.record.take().unwrap(),
            root: root.clone(),
            bytes,
        }))
    }
}

impl PendingMove {
    pub(crate) fn cleaning(&mut self) -> io::Result<()> {
        *self.bytes.last_mut().unwrap() = CLEANING;
        self.record.checkpoint(&self.root, &self.bytes)
    }

    pub(crate) fn retire(self) -> io::Result<()> {
        self.record.retire()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_recovery::{Action, load_at};

    #[test]
    fn review_is_unlocked_and_only_the_displayed_revision_can_be_retired() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path();
        let state = base.join("state");
        let source = base.join("source");
        let destination = base.join("out");
        let target = destination.join("source");
        fs::create_dir(&destination)?;
        fs::write(&source, b"original")?;
        fs::write(&target, b"copy")?;
        let mut journal = Journal::new(false, 1);
        journal.root = Some(state.clone());
        journal.begin(Action::Move, &source, Some(&target));
        let pending = journal
            .ready_to_publish(
                &gtk::glib::uuid_string_random(),
                &File::open(base)?,
                &source.metadata()?,
                &File::open(&destination)?,
                &File::open(&target)?,
            )?
            .unwrap();
        assert!(load_at(&state)?.is_empty());
        pending.record.release()?;
        drop(pending);
        let previous = load_at(&state)?.pop().unwrap();
        let (record, bytes) = super::super::store::load(&state)?.pop().unwrap();
        let mut pending = PendingMove {
            record,
            root: state.clone(),
            bytes,
        };
        pending.cleaning()?;
        pending.record.release()?;
        drop(pending);
        assert!(previous.check_move().is_err());
        assert!(previous.keep_both().is_err());
        assert!(!journal.finish());
        let first = load_at(&state)?.pop().unwrap();
        assert!(first.cross_drive.as_ref().unwrap().cleaning);
        let second = load_at(&state)?.pop().unwrap();
        first.check_move()?;
        fs::rename(&target, base.join("parked"))?;
        fs::write(&target, b"replacement")?;
        assert!(second.check_move().is_err());
        fs::rename(&target, base.join("replacement"))?;
        fs::rename(base.join("parked"), &target)?;
        second.check_move()?;
        first.discard()?;
        assert!(second.check_move().is_err());
        assert!(second.discard().is_err());
        assert!(load_at(&state)?.is_empty());
        assert_eq!(fs::read(source)?, b"original");
        assert_eq!(fs::read(target)?, b"copy");
        assert_eq!(fs::read(base.join("replacement"))?, b"replacement");
        Ok(())
    }

    #[test]
    fn malformed_move_trailers_are_never_accepted() {
        for n in 0..=SIZE + 4 {
            assert!(MoveReview::decode(&[], &vec![0; n]).is_none());
        }
    }

    #[test]
    #[ignore = "requires a writable tmpfs on a separate filesystem"]
    fn exdev_unavailable_record_stops_before_copy_progress() {
        use crate::{
            transfer::{Batch, Request},
            undo,
        };
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir_in("/dev/shm").unwrap();
        assert_ne!(
            root.path().metadata().unwrap().dev(),
            out.path().metadata().unwrap().dev()
        );
        let source = root.path().join("source");
        fs::write(&source, b"original").unwrap();
        let mut journal = Journal::new(false, 1);
        journal.root = Some(source.clone());
        journal.begin(Action::Move, &source, Some(&out.path().join("source")));
        let result = Batch::default().transfer_checked(
            &source,
            (out.path(), source.file_name().unwrap()),
            &std::sync::atomic::AtomicBool::new(false),
            &mut |_, _| panic!("unexpected copy progress"),
            Request::Move(None, &mut undo::Batch::default(), &mut journal),
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&source).unwrap(), b"original");
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }
}
