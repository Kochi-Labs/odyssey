//! Inspect history without keeping the file descriptors of evicted batches alive.
use super::{Batch, History, Jobs, State};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Read, Write as _},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, MutexGuard, Weak},
};

pub(crate) struct HistoryReview {
    pub limit: usize,
    pub busy: bool,
    pub details: String,
    receipts: Vec<Weak<Batch>>,
}

fn path() -> PathBuf {
    gtk::glib::user_config_dir().join("odyssey/undo-limit")
}

fn read_limit(path: &Path) -> Option<usize> {
    let mut file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return None;
    }
    let mut bytes = [0; 2];
    let data = bytes.get_mut(..usize::try_from(meta.len()).ok()?)?;
    file.read_exact(data).ok()?;
    let limit = std::str::from_utf8(data).ok()?.parse().ok()?;
    History::LIMITS.contains(&limit).then_some(limit)
}

fn prepare_limit(path: &Path, limit: usize) -> io::Result<tempfile::NamedTempFile> {
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    write!(temp, "{limit}")?;
    Ok(temp)
}

impl Jobs {
    // No config read on launch or when merely opening Operations. The first
    // reversible edit or explicit inspection loads the setting for this queue.
    pub(super) fn history_state(&self) -> MutexGuard<'_, State> {
        let mut state = self.0.lock().unwrap();
        if state.undo.configured_limit().is_none() {
            drop(state);
            let saved = self.1.then(|| read_limit(&path())).flatten();
            state = self.0.lock().unwrap();
            if state.undo.configured_limit().is_none() {
                state
                    .undo
                    .set_limit(saved.unwrap_or(*History::LIMITS.end()));
            }
        }
        state
    }

    pub fn history_review(&self) -> HistoryReview {
        let state = self.history_state();
        let mut details = String::new();
        let mut receipts = Vec::new();
        for (redo, name) in [(false, "Undo"), (true, "Redo")] {
            let batches = state.undo.batches(redo);
            if redo {
                details.push('\n');
            }
            writeln!(details, "{name} · {} available", batches.len()).unwrap();
            for (index, batch) in batches.enumerate() {
                receipts.push(Arc::downgrade(batch));
                let unit = if batch.len() == 1 { "item" } else { "items" };
                writeln!(
                    details,
                    "{}. {} · {} {unit}",
                    index + 1,
                    batch.title(),
                    batch.len()
                )
                .unwrap();
                if batch.omitted() > 0 {
                    writeln!(details, "Excluded from history · {}", batch.omitted()).unwrap();
                }
                writeln!(details, "{}", batch.details()).unwrap();
            }
        }
        HistoryReview {
            limit: state.undo.configured_limit().unwrap(),
            busy: state.worker_live,
            details,
            receipts,
        }
    }

    pub fn set_history_limit(&self, review: &HistoryReview, limit: usize) -> io::Result<()> {
        if !History::LIMITS.contains(&limit) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Stage the private preference before locking. Commit the rename and
        // prune together only if both stacks still match the user's review.
        let saved = self.1.then(|| prepare_limit(&path(), limit)).transpose()?;
        let mut state = self.0.lock().unwrap();
        if review.busy
            || state.worker_live
            || state.undo.configured_limit() != Some(review.limit)
            || !state
                .undo
                .batches(false)
                .chain(state.undo.batches(true))
                .map(Arc::as_ptr)
                .eq(review.receipts.iter().map(Weak::as_ptr))
        {
            return Err(io::Error::other(
                "Operations changed. Reopen History to review them.",
            ));
        }
        if let Some(temp) = saved {
            temp.persist(path())?;
        }
        state.undo.set_limit(limit);
        state.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn preference_is_private_bounded_and_never_follows_links() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config/undo-limit");
        assert_eq!(read_limit(&path), None);
        for limit in [2, 16, 1, 17, 999] {
            prepare_limit(&path, limit).unwrap().persist(&path).unwrap();
            assert_eq!(
                read_limit(&path),
                History::LIMITS.contains(&limit).then_some(limit)
            );
        }
        fs::write(&path, "12").unwrap();
        let alias = root.path().join("alias");
        symlink(&path, &alias).unwrap();
        assert_eq!(read_limit(&alias), None);
        prepare_limit(&alias, 4).unwrap().persist(&alias).unwrap();
        assert_eq!(read_limit(&alias), Some(4));
        assert_eq!(fs::read(&path).unwrap(), b"12");
    }

    #[test]
    fn limit_requires_a_current_idle_review_and_never_keeps_evicted_files_pinned() {
        let root = tempfile::tempdir().unwrap();
        let jobs = Jobs::default();
        let add = |from: &str, to: &str| {
            let source = root.path().join(from);
            fs::write(&source, from).unwrap();
            jobs.remember(Batch::rename(source, root.path().join(to)).unwrap());
        };
        let empty = jobs.history_review();
        assert_eq!(empty.limit, 16);
        for invalid in [0, 1, 17, usize::MAX] {
            assert!(jobs.set_history_limit(&empty, invalid).is_err());
        }
        add("old", "old-done");
        add("middle", "middle-done");
        let stale = jobs.history_review();
        add("new\nname", "new-done");
        assert!(jobs.set_history_limit(&stale, 2).is_err());
        let review = jobs.history_review();
        assert_eq!(review.receipts.len(), 3);
        assert!(review.details.contains(r"new\nname"));
        assert!(review.details.find("new-done") < review.details.find("middle-done"));
        jobs.0.lock().unwrap().worker_live = true;
        assert!(jobs.set_history_limit(&review, 2).is_err());
        let busy = jobs.history_review();
        jobs.0.lock().unwrap().worker_live = false;
        assert!(jobs.set_history_limit(&busy, 2).is_err());
        jobs.set_history_limit(&review, 2).unwrap();
        assert!(review.receipts[2].upgrade().is_none());
        assert!(jobs.set_history_limit(&review, 16).is_err());
        let reduced = jobs.history_review();
        assert_eq!(reduced.receipts.len(), 2);
        assert!(!reduced.details.contains("old-done"));
        assert_eq!(fs::read(root.path().join("old-done")).unwrap(), b"old");
        add("later", "later-done");
        assert_eq!(jobs.history_review().receipts.len(), 2);
    }

    #[test]
    fn minimum_limit_keeps_retry_and_inverse_after_partial_replay() {
        use crate::undo::RenameSource;
        let root = tempfile::tempdir().unwrap();
        let file = |name: &str| root.path().join(name);
        let jobs = Jobs::default();
        jobs.set_history_limit(&jobs.history_review(), 2).unwrap();
        fs::write(file("earlier"), []).unwrap();
        jobs.remember(Batch::rename(file("earlier"), file("earlier-done")).unwrap());
        let mut batch = Batch::default();
        for (from, to) in [("a", "b"), ("c", "d")] {
            fs::write(file(from), from).unwrap();
            batch
                .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
                .unwrap();
        }
        jobs.remember(batch);
        fs::write(file("a"), b"conflict").unwrap();
        let receipt = jobs.latest_undo().unwrap();
        {
            let mut state = jobs.0.lock().unwrap();
            state.worker_live = true;
            jobs.submit_history(&mut state, &receipt).unwrap();
        }
        jobs.clone().drain();
        let review = jobs.history_review();
        assert_eq!(review.receipts.len(), 2);
        assert!(review.details.contains("1. Retry Undo · 1 item"));
        assert!(review.details.contains("1. Redo Rename · 1 item"));
        assert!(!review.details.contains("earlier-done"));
        assert_eq!(fs::read(file("a")).unwrap(), b"conflict");
    }
}
