use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use futures_channel::mpsc;
use futures_util::StreamExt;

use crate::job_copy::CopyIdentity;
use crate::local_recovery::{Action, Journal, Upcoming};
use crate::transfer::DestinationGuard;
use crate::undo::{Batch, History};

mod history;
mod reviewed;
pub(crate) use history::HistoryReview;

pub(crate) type JobId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Running,
    Cancelling,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    CopyTo(Arc<Path>),
    MoveTo(Arc<Path>),
    Duplicate,
    CreateLinks,
    Compress(Arc<Path>),
    Extract(Arc<Path>),
    SaveArchive(Arc<Path>),
    TestArchive(Arc<Path>),
    ConvertTo(Arc<Path>),
    Trash,
    Restore,
    DiscardTrash,
    Rename,
    Undo,
    Redo,
}

/// Per observer. Worker completions are in submission order, but a queued
/// cancellation may be visible before an earlier job finishes.
#[derive(Default)]
pub(crate) struct CompletionCursor {
    runs: u64,
    through: JobId,
}

#[derive(Clone, Debug)]
pub(crate) struct JobSnapshot {
    pub id: JobId,
    pub operation: Operation,
    pub phase: Phase,
    pub cancelled: bool,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub interrupted_copy: bool,
    pub undo_omitted: usize,
    pub recovery_unavailable: bool,
    pub current_bytes: Option<(u64, u64)>,
    pub archive_progress: Option<ArchiveProgress>,
    pub retry_archive: bool,
}

impl JobSnapshot {
    /// Shared by the panel and desktop notifications. A completed copy may
    /// still need attention when the undo history couldn't cover every item.
    pub fn complete(&self) -> bool {
        self.phase == Phase::Finished
            && self.completed == self.total
            && !self.cancelled
            && !self.interrupted_copy
            && !self.recovery_unavailable
            && !self.retry_archive
            && self.undo_omitted == 0
            && self.failed == 0
            && self.skipped == 0
    }
}

// The archive writers report an absolute byte count within each member.
// Keep the accumulator local to the worker, even when the UI is closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArchiveProgress {
    pub members: u64,
    pub bytes: u64,
}

impl ArchiveProgress {
    fn report(&mut self, previous: &mut u64, bytes: u64, size: u64) {
        self.bytes = self.bytes.saturating_add(bytes.saturating_sub(*previous));
        if bytes == size {
            // In particular (0, 0) completes one empty member.
            self.members += 1;
            *previous = 0;
        } else {
            *previous = bytes;
        }
    }
}

struct Failure {
    path: PathBuf,
    message: String,
    source: Option<CopyIdentity>,
    skipped: bool,
}

enum CopyAttempt {
    Initial,
    Retry(Option<CopyIdentity>),
}

enum Publication {
    Progress(Option<(u64, u64)>),
    Finished(Option<(PathBuf, CopyIdentity)>, usize, bool),
}

type CheckedArchive =
    dyn Fn(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()> + Send + Sync;

struct Job {
    archive_retry: Option<Arc<CheckedArchive>>,
    view: JobSnapshot,
    cancel: Arc<AtomicBool>,
    errors: Vec<Failure>,
    interrupted: Option<Box<(PathBuf, CopyIdentity)>>,
    destination_guard: Option<DestinationGuard>,
}

// Keep the queue and progress loop shared by all operations. The iterator
// and its operation live together in one allocation per submitted batch.
type NextItem = dyn FnMut(
        &AtomicBool,
        &mut dyn FnMut(u64, u64),
        &mut Batch,
        &mut Journal,
    ) -> Option<(PathBuf, io::Result<()>, Option<CopyIdentity>)>
    + Send;

struct Work {
    id: JobId,
    next: Box<NextItem>,
}

#[derive(Default)]
struct State {
    next_id: JobId,
    finished_runs: u64,
    panel_revision: u64,
    jobs: BTreeMap<JobId, Job>,
    pending: VecDeque<Work>,
    worker_live: bool,
    listeners: Vec<mpsc::Sender<()>>,
    undo: History,
}

impl State {
    fn check_history(&self, expected: &Arc<Batch>, redo: bool) -> io::Result<()> {
        // A different window may have submitted work since the review opened.
        let latest = if redo {
            self.undo.latest_redo()
        } else {
            self.undo.latest()
        };
        if self.worker_live || !latest.is_some_and(|batch| Arc::ptr_eq(batch, expected)) {
            return Err(io::Error::other(
                "Operations changed. Review the latest history entry before retrying.",
            ));
        }
        Ok(())
    }

    fn notify(&mut self) {
        self.panel_revision = self.panel_revision.wrapping_add(1);
        self.wake_listeners();
    }

    fn wake_listeners(&mut self) {
        // A full mailbox already represents every change since its last read.
        self.listeners
            .retain_mut(|listener| match listener.try_send(()) {
                Ok(()) => true,
                Err(e) => e.is_full(),
            });
    }
}

#[derive(Clone, Default)]
pub(crate) struct Jobs(Arc<Mutex<State>>, bool);

pub(crate) struct Updates(mpsc::Receiver<()>);

/// Each mapped panel tracks its own revision. The single worker can update
/// only the running row between changes of phase, queue or history.
#[derive(Default)]
pub(crate) struct PanelCursor {
    revision: u64,
    active: Option<JobId>,
}

pub(crate) enum PanelUpdate {
    All(Vec<JobSnapshot>),
    Progress(JobSnapshot),
}

impl PanelCursor {
    pub fn read(&mut self, jobs: &Jobs) -> PanelUpdate {
        let state = jobs.0.lock().unwrap();
        if self.revision == state.panel_revision
            && let Some(id) = self.active
            && let Some(job) = state.jobs.get(&id)
        {
            return PanelUpdate::Progress(job.view.clone());
        }
        self.revision = state.panel_revision;
        let rows = state.snapshots();
        self.active = rows
            .iter()
            .find(|job| matches!(job.phase, Phase::Running | Phase::Cancelling))
            .map(|job| job.id);
        PanelUpdate::All(rows)
    }
}

impl State {
    fn snapshots(&self) -> Vec<JobSnapshot> {
        self.jobs.values().map(|job| job.view.clone()).collect()
    }
}

impl Updates {
    pub async fn next(&mut self) -> Option<()> {
        self.0.next().await
    }
}

impl Jobs {
    pub fn with_user_preferences() -> Self {
        Self(Default::default(), true)
    }

    pub fn subscribe(&self) -> Updates {
        // A zero-buffer futures channel grants its single sender exactly one slot.
        let (mut sender, receiver) = mpsc::channel(0);
        sender.try_send(()).expect("fresh listener");
        let mut state = self.0.lock().unwrap();
        state.listeners.retain(|sender| !sender.is_closed());
        state.listeners.push(sender);
        Updates(receiver)
    }

    #[cfg(test)]
    pub fn snapshots(&self) -> Vec<JobSnapshot> {
        self.0.lock().unwrap().snapshots()
    }

    /// None means a progress-only update. Some(empty) still needs a space
    /// refresh if a worker finished and was dismissed before we woke up.
    pub fn completions(&self, cursor: &mut CompletionCursor) -> Option<Vec<JobSnapshot>> {
        use std::ops::Bound::{Excluded, Unbounded};
        let state = self.0.lock().unwrap();
        if cursor.runs == state.finished_runs {
            return None;
        }
        cursor.runs = state.finished_runs;
        let mut new = Vec::new();
        for (&id, job) in state.jobs.range((Excluded(cursor.through), Unbounded)) {
            // The single FIFO worker never finishes a later run first.
            // Stop before any out-of-order queued cancellations.
            if job.view.phase != Phase::Finished {
                break;
            }
            cursor.through = id;
            if !job.view.cancelled {
                new.push(job.view.clone());
            }
        }
        Some(new)
    }

    pub async fn wait_for_success(&self, id: JobId) -> bool {
        let mut updates = self.subscribe();
        while updates.next().await.is_some() {
            let state = self.0.lock().unwrap();
            let Some(job) = state.jobs.get(&id) else {
                return false;
            };
            let view = &job.view;
            if view.phase == Phase::Finished {
                return !view.cancelled && view.failed == 0 && view.completed == view.total;
            }
        }
        false
    }

    pub fn errors(&self, id: JobId, start: usize, limit: usize) -> Vec<(PathBuf, String)> {
        let state = self.0.lock().unwrap();
        state
            .jobs
            .get(&id)
            .and_then(|job| job.errors.get(start..))
            .unwrap_or_default()
            .iter()
            .take(limit)
            .map(|failure| (failure.path.clone(), failure.message.clone()))
            .collect()
    }

    pub fn is_idle(&self) -> bool {
        !self.0.lock().unwrap().worker_live
    }

    #[cfg(test)]
    pub fn enqueue_transfer<I>(
        &self,
        items: I,
        destination: PathBuf,
        action: crate::transfer::Action,
    ) -> io::Result<JobId>
    where
        I: IntoIterator<Item = PathBuf>,
        I::IntoIter: ExactSizeIterator + Send + 'static,
    {
        self.enqueue_guarded_transfer(items, destination, action, DestinationGuard::default())
    }

    pub fn enqueue_guarded_transfer<I>(
        &self,
        items: I,
        destination: PathBuf,
        action: crate::transfer::Action,
        guard: DestinationGuard,
    ) -> io::Result<JobId>
    where
        I: IntoIterator<Item = PathBuf>,
        I::IntoIter: ExactSizeIterator + Send + 'static,
    {
        let destination: Arc<Path> = destination.into();
        if action == crate::transfer::Action::Copy {
            return self.submit_copies(
                destination,
                guard,
                items.into_iter().map(|path| (path, CopyAttempt::Initial)),
            );
        }
        self.submit_moves(
            destination,
            guard,
            items.into_iter().map(|path| (path, None)),
        )
    }

    pub(crate) fn submit_moves(
        &self,
        destination: Arc<Path>,
        guard: DestinationGuard,
        items: impl ExactSizeIterator<Item = (PathBuf, Option<crate::transfer::EntryIdentity>)>
        + Send
        + 'static,
    ) -> io::Result<JobId> {
        let batch = crate::transfer::Batch::guarded(guard);
        let mut items = Upcoming::new(items);
        self.submit(
            Operation::MoveTo(destination.clone()),
            items.len(),
            Box::new(move |cancel, progress, undo, journal| {
                let (path, expected) = items.next(journal, |(path, _)| (path, None))?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = match path.file_name() {
                    Some(name) => {
                        journal.transfer(Action::Move, &path, &destination, name);
                        batch.transfer_checked(
                            &path,
                            (&destination, name),
                            cancel,
                            progress,
                            crate::transfer::Request::Move(expected, undo, journal),
                        )
                    }
                    None => Err(io::ErrorKind::InvalidInput.into()),
                };
                Some((path, result, None))
            }),
        )
    }

    pub fn restart_copy(&self, record: &crate::local_recovery::Review) -> io::Result<JobId> {
        let (destination, guard, identity) = record
            .restart()
            .ok_or_else(|| io::Error::other("Select the original file and destination again."))?;
        self.submit_copies(
            destination.into(),
            guard,
            std::iter::once((record.source.clone(), CopyAttempt::Retry(Some(identity)))),
        )
    }

    pub fn retry_copy(&self, id: JobId) -> io::Result<JobId> {
        let (destination, guard, items) = {
            let state = self.0.lock().unwrap();
            let Some(job) = state.jobs.get(&id) else {
                return Err(io::Error::other("The job was dismissed."));
            };
            let Operation::CopyTo(destination) = &job.view.operation else {
                return Err(io::Error::other("Only copy jobs can be retried."));
            };
            if job.view.phase != Phase::Finished
                || (job.view.failed == 0 && job.interrupted.is_none())
            {
                return Err(io::Error::other(
                    "There are no failed or interrupted copies to retry.",
                ));
            }
            let guard = job
                .destination_guard
                .as_ref()
                .filter(|guard| guard.identified())
                .ok_or_else(|| {
                    io::Error::other("Could not verify the original destination. Select it again.")
                })?
                .clone();
            let items: Vec<_> = job
                .errors
                .iter()
                .filter(|f| !f.skipped)
                .map(|f| (f.path.clone(), CopyAttempt::Retry(f.source)))
                .chain(
                    job.interrupted
                        .as_deref()
                        .into_iter()
                        .map(|(path, identity)| {
                            (path.clone(), CopyAttempt::Retry(Some(*identity)))
                        }),
                )
                .collect();
            (destination.clone(), guard, items)
        };
        self.submit_copies(destination, guard, items.into_iter())
    }

    // A retry carries the original identity, even if
    // the source was already missing and therefore could not be identified.
    fn submit_copies(
        &self,
        destination: Arc<Path>,
        guard: DestinationGuard,
        items: impl ExactSizeIterator<Item = (PathBuf, CopyAttempt)> + Send + 'static,
    ) -> io::Result<JobId> {
        let batch = crate::transfer::Batch::guarded(guard.clone());
        let job_destination = destination.clone();
        let mut items = Upcoming::new(items);
        let total = items.len();
        let next: Box<NextItem> = Box::new(move |cancel, progress, undo, journal| {
            let (path, previous) = items.next(journal, |(path, _)| (path, None))?;
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut expected = match previous {
                CopyAttempt::Initial => None,
                CopyAttempt::Retry(identity) => identity,
            };
            let mut verify = |meta: &std::fs::Metadata| {
                let found = CopyIdentity::from_meta(meta);
                if matches!(previous, CopyAttempt::Initial) && expected.is_none() {
                    expected = Some(found);
                }
                if expected == Some(found) {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        "Source changed or could not be identified during the original copy. Select it again.",
                    ))
                }
            };
            let result = match path.file_name() {
                Some(name) => {
                    journal.transfer(Action::Copy, &path, &destination, name);
                    batch.transfer_checked(
                        &path,
                        (&destination, name),
                        cancel,
                        progress,
                        crate::transfer::Request::TrackedCopy(&mut verify, journal, undo),
                    )
                }
                None => Err(io::ErrorKind::InvalidInput.into()),
            };
            // Retry currently derives its destination from the source name.
            // Never replay a reviewed alternate into a different location.
            if batch.changed_name() {
                expected = None;
            }
            Some((path, result, expected))
        });
        let mut state = self.0.lock().unwrap();
        let id = self.submit_locked(&mut state, Operation::CopyTo(job_destination), total, next)?;
        state.jobs.get_mut(&id).unwrap().destination_guard = Some(guard);
        Ok(id)
    }

    // Only single-output requests that recheck their captured source versions
    // and refuse to overwrite a destination may opt into retry.
    pub(crate) fn enqueue_archive(
        &self,
        operation: Operation,
        [output]: [PathBuf; 1],
        execute: impl Fn(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()>
        + Send
        + Sync
        + 'static,
    ) -> io::Result<JobId> {
        if !matches!(operation, Operation::Extract(_) | Operation::Compress(_)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = self.0.lock().unwrap();
        self.submit_archive(&mut state, operation, output, Arc::new(execute))
    }

    fn submit_archive(
        &self,
        state: &mut State,
        operation: Operation,
        output: PathBuf,
        execute: Arc<CheckedArchive>,
    ) -> io::Result<JobId> {
        let mut item = Some(output);
        let task = execute.clone();
        let id = self.submit_locked(
            state,
            operation,
            1,
            Box::new(move |cancel, progress, _, _| {
                let path = item.take()?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = task(&path, cancel, progress);
                Some((path, result, None))
            }),
        )?;
        state.jobs.get_mut(&id).unwrap().archive_retry = Some(execute);
        Ok(id)
    }

    pub(crate) fn retry_archive(&self, id: JobId) -> io::Result<JobId> {
        let mut state = self.0.lock().unwrap();
        let job = state
            .jobs
            .get(&id)
            .filter(|job| job.view.retry_archive)
            .ok_or_else(|| io::Error::other("This operation is no longer available for retry."))?;
        let operation = job.view.operation.clone();
        let output = job.errors[0].path.clone();
        let execute = job.archive_retry.as_ref().unwrap().clone();
        let retry = self.submit_archive(&mut state, operation, output, execute)?;
        let job = state.jobs.get_mut(&id).unwrap();
        job.archive_retry = None;
        job.view.retry_archive = false;
        Ok(retry)
    }

    pub(crate) fn enqueue_operation<I, F>(
        &self,
        operation: Operation,
        items: I,
        mut execute: F,
    ) -> io::Result<JobId>
    where
        I: IntoIterator<Item = PathBuf>,
        I::IntoIter: ExactSizeIterator + Send + 'static,
        F: FnMut(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()> + Send + 'static,
    {
        self.enqueue_with_history(operation, items, move |path, cancel, progress, _, _| {
            execute(path, cancel, progress)
        })
    }

    pub(crate) fn enqueue_with_history<I, F>(
        &self,
        operation: Operation,
        items: I,
        mut execute: F,
    ) -> io::Result<JobId>
    where
        I: IntoIterator<Item = PathBuf>,
        I::IntoIter: ExactSizeIterator + Send + 'static,
        F: FnMut(
                &Path,
                &AtomicBool,
                &mut dyn FnMut(u64, u64),
                &mut Batch,
                &mut Journal,
            ) -> io::Result<()>
            + Send
            + 'static,
    {
        let mut items = items.into_iter();
        self.submit(
            operation,
            items.len(),
            Box::new(move |cancel, progress, undo, journal| {
                let path = items.next()?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = execute(&path, cancel, progress, undo, journal);
                Some((path, result, None))
            }),
        )
    }

    pub fn enqueue_renames(
        &self,
        items: impl ExactSizeIterator<Item = (crate::undo::RenameSource, PathBuf)> + Send + 'static,
    ) -> io::Result<JobId> {
        let mut items = Upcoming::new(items);
        self.submit(
            Operation::Rename,
            items.len(),
            Box::new(move |cancel, _, batch, journal| {
                let (source, target) =
                    items.next(journal, |(source, target)| (&source.path, Some(target)))?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                journal.begin(Action::Rename, &source.path, Some(&target));
                let result = batch.rename_checked(&source, target);
                Some((source.path, result, None))
            }),
        )
    }

    // Test-only convenience for fixtures without a GTK selection or worker.
    #[cfg(test)]
    pub fn enqueue_trash(
        &self,
        items: impl ExactSizeIterator<Item = PathBuf> + Send + 'static,
    ) -> io::Result<JobId> {
        let items = items.collect::<Vec<_>>();
        let review = crate::trash::review::Review::capture_drop(&items, &AtomicBool::new(false))?;
        self.enqueue_reviewed_trash(items.into_iter(), review)
    }

    pub fn enqueue_reviewed_trash(
        &self,
        items: impl ExactSizeIterator<Item = PathBuf> + Send + 'static,
        mut review: crate::trash::review::Review,
    ) -> io::Result<JobId> {
        let mut items = Upcoming::new(items);
        self.submit(
            Operation::Trash,
            items.len(),
            Box::new(move |cancel, _, batch, journal| {
                let path = items.next(journal, |path| (path, None))?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                journal.begin(Action::Trash, &path, None);
                let result = batch.trash(&path, &mut review);
                Some((path, result, None))
            }),
        )
    }

    pub fn remember(&self, batch: Batch) {
        if batch.len() > 0 {
            let mut state = self.history_state();
            state.undo.push(batch);
            state.notify();
        }
    }

    pub fn latest_undo(&self) -> Option<Arc<Batch>> {
        let state = self.0.lock().unwrap();
        state.undo.latest().filter(|_| !state.worker_live).cloned()
    }

    pub fn latest_redo(&self) -> Option<Arc<Batch>> {
        let state = self.0.lock().unwrap();
        state
            .undo
            .latest_redo()
            .filter(|_| !state.worker_live)
            .cloned()
    }

    pub fn forget_undo(&self, expected: &Arc<Batch>) -> io::Result<()> {
        self.forget(expected, false)
    }

    pub fn forget_redo(&self, expected: &Arc<Batch>) -> io::Result<()> {
        self.forget(expected, true)
    }

    fn forget(&self, expected: &Arc<Batch>, redo: bool) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.check_history(expected, redo)?;
        state.undo.pop(redo);
        state.notify();
        Ok(())
    }

    pub fn undo(&self, expected: &Arc<Batch>) -> io::Result<JobId> {
        let mut state = self.0.lock().unwrap();
        state.check_history(expected, false)?;
        self.submit_history(&mut state, expected)
    }

    pub fn redo(&self, expected: &Arc<Batch>) -> io::Result<JobId> {
        let mut state = self.0.lock().unwrap();
        state.check_history(expected, true)?;
        self.submit_history(&mut state, expected)
    }

    fn submit_history(&self, state: &mut State, expected: &Arc<Batch>) -> io::Result<JobId> {
        let queue = Arc::downgrade(&self.0);
        let batch = expected.clone();
        let mut indices = (0..batch.len()).rev();
        let next: Box<NextItem> = Box::new(move |cancel, _, _, _| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let index = indices.next()?;
            let (path, result) = batch.reverse(index, |inverse| {
                if let Some(queue) = queue.upgrade() {
                    queue.lock().unwrap().undo.completed(&batch, index, inverse);
                }
            });
            Some((path, result, None))
        });
        let operation = if expected.is_redo() {
            Operation::Redo
        } else {
            Operation::Undo
        };
        let id = self.submit_locked(state, operation, expected.len(), next)?;
        state.undo.begin(expected.is_redo());
        Ok(id)
    }

    fn submit(&self, operation: Operation, total: usize, next: Box<NextItem>) -> io::Result<JobId> {
        self.submit_locked(&mut self.0.lock().unwrap(), operation, total, next)
    }

    fn submit_locked(
        &self,
        state: &mut State,
        operation: Operation,
        total: usize,
        next: Box<NextItem>,
    ) -> io::Result<JobId> {
        // Start while holding the lock so a failed spawn never leaves an accepted
        // job stranded, and a worker cannot race the first insertion.
        if !state.worker_live {
            let jobs = self.clone();
            thread::Builder::new()
                .name("odyssey-jobs".into())
                .spawn(move || jobs.drain())?;
            state.worker_live = true;
        }
        state.next_id += 1;
        let id = state.next_id;
        state.jobs.insert(
            id,
            Job {
                archive_retry: None,
                view: JobSnapshot {
                    id,
                    archive_progress: matches!(
                        operation,
                        Operation::Compress(_)
                            | Operation::Extract(_)
                            | Operation::SaveArchive(_)
                            | Operation::TestArchive(_)
                    )
                    .then(ArchiveProgress::default),
                    retry_archive: false,
                    operation,
                    phase: Phase::Queued,
                    total,
                    completed: 0,
                    failed: 0,
                    skipped: 0,
                    interrupted_copy: false,
                    undo_omitted: 0,
                    recovery_unavailable: false,
                    current_bytes: None,
                    cancelled: false,
                },
                cancel: Arc::new(AtomicBool::new(false)),
                errors: Vec::new(),
                interrupted: None,
                destination_guard: None,
            },
        );
        state.pending.push_back(Work { id, next });
        state.notify();
        Ok(id)
    }

    pub fn cancel(&self, id: JobId) {
        let mut state = self.0.lock().unwrap();
        let Some(job) = state.jobs.get_mut(&id) else {
            return;
        };
        match job.view.phase {
            Phase::Queued => {
                job.view.phase = Phase::Finished;
                job.view.cancelled = true;
                job.archive_retry = None;
                if matches!(job.view.operation, Operation::Undo | Operation::Redo) {
                    state.undo.finish();
                }
                state.pending.retain(|work| work.id != id);
            }
            Phase::Running => {
                job.view.phase = Phase::Cancelling;
                job.cancel.store(true, Ordering::Relaxed);
            }
            Phase::Cancelling | Phase::Finished => return,
        }
        state.notify();
    }

    pub fn dismiss(&self, id: JobId) {
        let mut state = self.0.lock().unwrap();
        if state
            .jobs
            .get(&id)
            .is_some_and(|job| job.view.phase == Phase::Finished)
        {
            state.jobs.remove(&id);
            state.notify();
        }
    }

    fn drain(self) {
        loop {
            let (work, cancel, archive, total, supports_review) = {
                let mut state = self.0.lock().unwrap();
                let Some(work) = state.pending.pop_front() else {
                    state.worker_live = false;
                    state.notify();
                    return;
                };
                let job = state.jobs.get_mut(&work.id).unwrap();
                job.view.phase = Phase::Running;
                let cancel = job.cancel.clone();
                let archive = job.view.archive_progress;
                let total = job.view.total;
                let supports_review = matches!(
                    job.view.operation,
                    Operation::CopyTo(_)
                        | Operation::MoveTo(_)
                        | Operation::Trash
                        | Operation::Rename
                );
                state.notify();
                (work, cancel, archive, total, supports_review)
            };
            // Read the preference once, off GTK and outside the queue lock.
            let record = self.1 && supports_review && crate::local_recovery::enabled();
            self.run(work, &cancel, archive, Journal::new(record, total));
        }
    }

    fn run(
        &self,
        mut work: Work,
        cancel: &AtomicBool,
        mut archive: Option<ArchiveProgress>,
        mut journal: Journal,
    ) {
        let mut previous = 0;
        let id = work.id;
        let mut batch = Batch::default();
        let mut completed = 0;
        let mut errors = Vec::new();
        let mut interrupted = None;
        let mut next_update = Instant::now();
        // Small batches always flush at completion. Long batches share one
        // publication deadline for file counts and individual-file byte reports.
        let mut publish_if_due =
            |completed: &mut usize, errors: &mut Vec<_>, current_bytes, archive| {
                let now = Instant::now();
                if now >= next_update {
                    self.progress(
                        id,
                        completed,
                        errors,
                        Publication::Progress(current_bytes),
                        archive,
                    );
                    next_update = now + Duration::from_millis(100);
                }
            };
        while let Some((path, result, source)) = (work.next)(
            cancel,
            &mut |bytes, total| {
                if let Some(summary) = &mut archive {
                    summary.report(&mut previous, bytes, total);
                }
                publish_if_due(&mut completed, &mut errors, Some((bytes, total)), archive);
            },
            &mut batch,
            &mut journal,
        ) {
            journal.outcome(result.is_ok());
            match result {
                Ok(()) => completed += 1,
                Err(e)
                    if e.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) =>
                {
                    interrupted = source.map(|identity| (path, identity));
                    break;
                }
                Err(e) => errors.push(Failure {
                    path,
                    message: e.to_string(),
                    source,
                    skipped: e
                        .get_ref()
                        .is_some_and(|cause| cause.is::<crate::transfer_ui::conflict::Skipped>()),
                }),
            }
            publish_if_due(&mut completed, &mut errors, None, archive);
        }
        let omitted = batch.omitted();
        self.remember(batch);
        self.progress(
            id,
            &mut completed,
            &mut errors,
            Publication::Finished(interrupted, omitted, journal.finish()),
            archive,
        );
    }

    fn progress(
        &self,
        id: JobId,
        completed: &mut usize,
        errors: &mut Vec<Failure>,
        publication: Publication,
        archive: Option<ArchiveProgress>,
    ) {
        let mut state = self.0.lock().unwrap();
        let job = state.jobs.get_mut(&id).unwrap();
        job.view.archive_progress = archive;
        job.view.completed += std::mem::take(completed);
        job.view.skipped += errors.iter().filter(|entry| entry.skipped).count();
        job.errors.append(errors);
        job.view.failed = job.errors.len() - job.view.skipped;
        match publication {
            Publication::Progress(bytes) => {
                job.view.current_bytes = bytes;
                state.wake_listeners();
                return;
            }
            Publication::Finished(interrupted, omitted, recovery_unavailable) => {
                job.view.recovery_unavailable = recovery_unavailable;
                job.view.retry_archive = job.archive_retry.is_some() && job.view.failed != 0;
                if !job.view.retry_archive {
                    job.archive_retry = None;
                }
                job.view.undo_omitted = omitted;
                job.view.current_bytes = None;
                job.view.interrupted_copy = interrupted.is_some();
                job.interrupted = interrupted.map(Box::new);
                if job.view.failed == 0 && job.interrupted.is_none() {
                    job.destination_guard = None;
                }
                // A successful operation has already committed. A late cancellation
                // never turns an already committed last item into a cancelled one.
                job.view.cancelled = job.cancel.load(Ordering::Relaxed)
                    && job.view.completed + job.errors.len() < job.view.total;
                job.view.phase = Phase::Finished;
                if matches!(job.view.operation, Operation::Undo | Operation::Redo) {
                    state.undo.finish();
                }
                state.finished_runs += 1;
            }
        }
        state.notify();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "undo/queue_tests.rs"]
mod undo_queue_tests;

#[test]
fn archive_progress_flushes_empty_entries_and_retries_only_failed_requests() {
    let jobs = Jobs::default();
    let output = PathBuf::from("archive");
    let available = Arc::new(AtomicBool::new(false));
    let ready = available.clone();
    let id = jobs
        .enqueue_archive(
            Operation::Extract(output.clone().into()),
            [output],
            move |_, _, progress| {
                if !ready.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                progress(2, 3);
                progress(3, 3);
                progress(4, 4);
                for _ in 0..10_000 {
                    progress(0, 0);
                }
                Ok(())
            },
        )
        .unwrap();
    let wait = |id| {
        gtk::glib::MainContext::new().block_on(async {
            gtk::glib::future_with_timeout(Duration::from_secs(5), jobs.wait_for_success(id))
                .await
                .unwrap()
        })
    };
    assert!(!wait(id));
    available.store(true, Ordering::Relaxed);
    let retry = jobs.retry_archive(id).unwrap();
    assert!(wait(retry));
    assert!(jobs.retry_archive(id).is_err());
    assert!(jobs.retry_archive(retry).is_err());
    let done = jobs
        .snapshots()
        .into_iter()
        .find(|job| job.id == retry)
        .unwrap();
    assert_eq!(
        done.archive_progress,
        Some(ArchiveProgress {
            members: 10_002,
            bytes: 7
        })
    );
    assert_eq!(done.completed, 1);
}
