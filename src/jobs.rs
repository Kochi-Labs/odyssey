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

use crate::undo::{Batch, History};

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
    ConvertTo(Arc<Path>),
    Trash,
    Restore,
    DiscardTrash,
    Rename,
    Undo,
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
    pub current_bytes: Option<(u64, u64)>,
}

struct Job {
    view: JobSnapshot,
    cancel: Arc<AtomicBool>,
    errors: Vec<(PathBuf, String)>,
}

// Keep the queue and progress loop shared by all operations. The iterator
// and its operation live together in one allocation per submitted batch.
type NextItem = dyn FnMut(&AtomicBool, &mut dyn FnMut(u64, u64), &mut Batch) -> Option<(PathBuf, io::Result<()>)>
    + Send;

struct Work {
    id: JobId,
    next: Box<NextItem>,
}

#[derive(Default)]
struct State {
    next_id: JobId,
    jobs: BTreeMap<JobId, Job>,
    pending: VecDeque<Work>,
    worker_live: bool,
    listeners: Vec<mpsc::Sender<()>>,
    undo: History,
}

impl State {
    fn notify(&mut self) {
        // A full mailbox already represents every change since its last read.
        self.listeners
            .retain_mut(|listener| match listener.try_send(()) {
                Ok(()) => true,
                Err(e) => e.is_full(),
            });
    }
}

#[derive(Clone, Default)]
pub(crate) struct Jobs(Arc<Mutex<State>>);

pub(crate) struct Updates(mpsc::Receiver<()>);

impl Updates {
    pub async fn next(&mut self) -> Option<()> {
        self.0.next().await
    }
}

impl Jobs {
    pub fn subscribe(&self) -> Updates {
        // A zero-buffer futures channel grants its single sender exactly one slot.
        let (mut sender, receiver) = mpsc::channel(0);
        sender.try_send(()).expect("fresh listener");
        let mut state = self.0.lock().unwrap();
        state.listeners.retain(|sender| !sender.is_closed());
        state.listeners.push(sender);
        Updates(receiver)
    }

    pub fn snapshots(&self) -> Vec<JobSnapshot> {
        self.0
            .lock()
            .unwrap()
            .jobs
            .values()
            .map(|job| job.view.clone())
            .collect()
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
            .cloned()
            .collect()
    }

    pub fn is_idle(&self) -> bool {
        !self.0.lock().unwrap().worker_live
    }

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
        let batch = crate::transfer::Batch::default();
        let destination: Arc<Path> = destination.into();
        self.enqueue_operation(
            match action {
                crate::transfer::Action::Copy => Operation::CopyTo(destination.clone()),
                crate::transfer::Action::Move => Operation::MoveTo(destination.clone()),
            },
            items,
            move |source, cancel, progress| {
                batch.transfer(action, source, &destination, cancel, progress)
            },
        )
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
        let mut items = items.into_iter();
        self.submit(
            operation,
            items.len(),
            Box::new(move |cancel, progress, _| {
                let path = items.next()?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = execute(&path, cancel, progress);
                Some((path, result))
            }),
        )
    }

    pub fn enqueue_renames(
        &self,
        mut items: impl ExactSizeIterator<Item = (crate::undo::RenameSource, PathBuf)> + Send + 'static,
    ) -> io::Result<JobId> {
        self.submit(
            Operation::Rename,
            items.len(),
            Box::new(move |cancel, _, batch| {
                let (source, target) = items.next()?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = batch.rename_checked(&source, target);
                Some((source.path, result))
            }),
        )
    }

    pub fn enqueue_trash(
        &self,
        mut items: impl ExactSizeIterator<Item = PathBuf> + Send + 'static,
    ) -> io::Result<JobId> {
        self.submit(
            Operation::Trash,
            items.len(),
            Box::new(move |cancel, _, batch| {
                let path = items.next()?;
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = batch.trash(&path);
                Some((path, result))
            }),
        )
    }

    pub fn remember(&self, batch: Batch) {
        if batch.len() > 0 {
            let mut state = self.0.lock().unwrap();
            state.undo.push(batch);
            state.notify();
        }
    }

    pub fn latest_undo(&self) -> Option<Arc<Batch>> {
        let state = self.0.lock().unwrap();
        state.undo.latest().filter(|_| !state.worker_live).cloned()
    }

    pub fn undo(&self, expected: &Arc<Batch>) -> io::Result<JobId> {
        let mut state = self.0.lock().unwrap();
        // Another window may have started an operation or changed the top
        // of the history while the user was reviewing this confirmation.
        if state.worker_live
            || !state
                .undo
                .latest()
                .is_some_and(|batch| Arc::ptr_eq(batch, expected))
        {
            return Err(io::Error::other(
                "Operations changed. Review the latest Undo before retrying.",
            ));
        }
        let batch = expected.clone();
        let mut indices = 0..batch.len();
        let next: Box<NextItem> = Box::new(move |cancel, _, _| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            Some(batch.reverse(indices.next()?))
        });
        let id = self.submit_locked(&mut state, Operation::Undo, expected.len(), next)?;
        state.undo.pop();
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
                view: JobSnapshot {
                    id,
                    operation,
                    phase: Phase::Queued,
                    total,
                    completed: 0,
                    failed: 0,
                    current_bytes: None,
                    cancelled: false,
                },
                cancel: Arc::new(AtomicBool::new(false)),
                errors: Vec::new(),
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
            let (work, cancel) = {
                let mut state = self.0.lock().unwrap();
                let Some(work) = state.pending.pop_front() else {
                    state.worker_live = false;
                    state.notify();
                    return;
                };
                let job = state.jobs.get_mut(&work.id).unwrap();
                job.view.phase = Phase::Running;
                let cancel = job.cancel.clone();
                state.notify();
                (work, cancel)
            };
            self.run(work, &cancel);
        }
    }

    fn run(&self, mut work: Work, cancel: &AtomicBool) {
        let id = work.id;
        let mut batch = Batch::default();
        let mut completed = 0;
        let mut errors = Vec::new();
        let mut next_update = Instant::now();
        // Small batches always flush at completion. Long batches share one
        // publication deadline for file counts and individual-file byte reports.
        let mut publish_if_due = |completed: &mut usize, errors: &mut Vec<_>, current_bytes| {
            let now = Instant::now();
            if now >= next_update {
                self.progress(id, completed, errors, current_bytes, false);
                next_update = now + Duration::from_millis(100);
            }
        };
        while let Some((path, result)) = (work.next)(
            cancel,
            &mut |bytes, total| {
                publish_if_due(&mut completed, &mut errors, Some((bytes, total)));
            },
            &mut batch,
        ) {
            match result {
                Ok(()) => completed += 1,
                Err(e)
                    if e.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) =>
                {
                    break;
                }
                Err(e) => errors.push((path, e.to_string())),
            }
            publish_if_due(&mut completed, &mut errors, None);
        }
        self.remember(batch);
        self.progress(id, &mut completed, &mut errors, None, true);
    }

    fn progress(
        &self,
        id: JobId,
        completed: &mut usize,
        errors: &mut Vec<(PathBuf, String)>,
        current_bytes: Option<(u64, u64)>,
        finished: bool,
    ) {
        let mut state = self.0.lock().unwrap();
        let job = state.jobs.get_mut(&id).unwrap();
        job.view.completed += std::mem::take(completed);
        job.errors.append(errors);
        job.view.failed = job.errors.len();
        job.view.current_bytes = current_bytes;
        if finished {
            // A successful operation has already committed. A late cancellation
            // never turns an already committed last item into a cancelled one.
            job.view.cancelled = job.view.phase == Phase::Cancelling
                && job.view.completed + job.view.failed < job.view.total;
            job.view.phase = Phase::Finished;
        }
        state.notify();
    }
}

#[cfg(test)]
mod tests;
