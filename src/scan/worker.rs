//! Keep stalled filesystem calls out of GIO's shared worker pool.
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

use futures_channel::oneshot;
use gtk::{gio, glib, prelude::*};

type Job = Box<dyn FnOnce() + Send>;
const LIMIT: usize = 4;
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

struct Queue {
    pending: VecDeque<Job>,
    threads: usize,
    busy: usize,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    pending: VecDeque::new(),
    threads: 0,
    busy: 0,
});
static WAKE: Condvar = Condvar::new();

#[cfg(test)]
thread_local! {
    static FAIL_NEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_worker() {
    FAIL_NEXT.set(true);
}

fn submit(job: Job) {
    #[cfg(test)]
    if FAIL_NEXT.take() {
        return;
    }

    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    // Count workers starting up as available, reserving one per queued job.
    // A failed spawn never publishes the job or changes the worker count.
    if queue.threads < LIMIT && queue.pending.len() >= queue.threads - queue.busy {
        if thread::Builder::new()
            .name("folder-scan".into())
            .spawn(run)
            .is_err()
        {
            return;
        }
        queue.threads += 1;
    }
    queue.pending.push_back(job);
    WAKE.notify_one();
}

fn run() {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        (queue, _) = WAKE
            .wait_timeout_while(queue, IDLE_TIMEOUT, |q| q.pending.is_empty())
            .unwrap_or_else(|e| e.into_inner());
        let Some(job) = queue.pending.pop_front() else {
            // Retire under the submission lock so no work gets stranded.
            queue.threads -= 1;
            return;
        };
        queue.busy += 1;
        drop(queue);
        // An unwinding job drops its result sender. Keep the thread usable.
        let _ = catch_unwind(AssertUnwindSafe(job));
        queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.busy -= 1;
    }
}

pub(super) fn spawn<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Result<T, glib::Error>> {
    let (send, receive) = oneshot::channel();
    // Submit before returning the future. Failed submissions and unwinding
    // tasks both close the channel without exposing paths or panic payloads.
    submit(Box::new(move || {
        let _ = send.send(task());
    }));
    async move {
        receive.await.map_err(|_| {
            glib::Error::new(gio::IOErrorEnum::Failed, "Directory worker unavailable.")
        })
    }
}

// A cancelled kernel read can outlive its pane. Repeatedly opening that
// same mount path must not consume every worker. Wait for that path on the
// caller's main context, without probing the mount or blocking a pool slot.
// The first visit still dispatches synchronously, before GTK starts up.
pub(crate) fn folder_worker<T: Send + 'static>(
    folder: gio::File,
    cancel: gio::Cancellable,
    task: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Result<T, glib::Error>> {
    use futures_util::{future::Either, lock::Mutex as PathLock};
    use std::{cell::RefCell, collections::HashMap, sync::Weak};

    thread_local! {
        static ACTIVE: RefCell<HashMap<PathBuf, Weak<PathLock<()>>>> = RefCell::default();
    }
    let path = folder.is_native().then(|| folder.path()).flatten();
    let slot = path.map(|path| {
        ACTIVE.with_borrow_mut(|active| {
            if let Some(slot) = active.get(&path).and_then(Weak::upgrade) {
                return slot;
            }
            active.retain(|_, entry| entry.strong_count() != 0);
            let slot = Arc::new(PathLock::new(()));
            active.insert(path, Arc::downgrade(&slot));
            slot
        })
    });
    let dispatch = move |guard| {
        spawn(move || {
            let _guard = guard;
            task()
        })
    };
    let guard = slot.as_ref().and_then(|slot| slot.try_lock_owned());
    if let Some(slot) = slot
        && guard.is_none()
    {
        return Either::Right(async move {
            // A cancelled scan still returns its captured change journal.
            // The task checks cancellation before touching the filesystem.
            let guard = gio::CancellableFuture::new(slot.lock_owned(), cancel)
                .await
                .ok();
            dispatch(guard).await
        });
    }
    Either::Left(dispatch(guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panicking_job_releases_the_path_and_allows_retry() {
        let context = glib::MainContext::new();
        let root = tempfile::tempdir().unwrap();
        let folder = gio::File::for_path(root.path());
        context.block_on(async {
            let failed = folder_worker(folder.clone(), gio::Cancellable::new(), || -> usize {
                panic!("private panic payload")
            });
            let retry = folder_worker(folder, gio::Cancellable::new(), || 42);
            let error = failed.await.unwrap_err();
            assert!(error.matches(gio::IOErrorEnum::Failed));
            assert_eq!(error.message(), "Directory worker unavailable.");
            assert_eq!(retry.await.unwrap(), 42);
        });
    }

    #[test]
    fn rejected_job_never_runs_and_can_be_retried() {
        let context = glib::MainContext::new();
        let (send, receive) = std::sync::mpsc::channel();
        fail_next_worker();
        let rejected = spawn(move || send.send(()).unwrap());
        let error = context.block_on(rejected).unwrap_err();
        assert!(error.matches(gio::IOErrorEnum::Failed));
        assert_eq!(error.message(), "Directory worker unavailable.");
        assert_eq!(
            receive.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
        assert_eq!(context.block_on(spawn(|| 42)).unwrap(), 42);
    }
}
