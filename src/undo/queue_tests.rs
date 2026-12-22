use super::*;
use crate::undo::RenameSource;
use std::fs;

#[test]
fn queued_and_running_cancellation_preserve_exactly_unfinished_items() {
    let root = tempfile::tempdir().unwrap();
    let file = |name: &str| root.path().join(name);
    let jobs = Jobs::default();
    let mut batch = Batch::default();
    for (from, to) in [("a", "b"), ("c", "d")] {
        fs::write(file(from), from).unwrap();
        batch
            .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
            .unwrap();
    }
    jobs.remember(batch);

    // Drive drain ourselves so cancellation cannot race a real worker.
    let submit = |batch: &Arc<Batch>| {
        let mut state = jobs.0.lock().unwrap();
        state.check_history(batch, batch.is_redo()).unwrap();
        state.worker_live = true;
        jobs.submit_history(&mut state, batch).unwrap()
    };
    let initial = jobs.latest_undo().unwrap();
    let queued = submit(&initial);
    jobs.cancel(queued);
    jobs.clone().drain();
    let retry = jobs.latest_undo().unwrap();
    assert_eq!(retry.len(), 2);
    assert!(jobs.snapshots()[0].cancelled);
    assert!(jobs.undo(&initial).is_err());
    assert!(jobs.forget_undo(&initial).is_err());
    assert!(file("b").exists() && file("d").exists());

    let running = submit(&retry);
    {
        let mut state = jobs.0.lock().unwrap();
        let mut work = state.pending.pop_front().unwrap();
        let mut next = work.next;
        let queue = jobs.clone();
        work.next = Box::new(move |cancel, progress, batch, journal| {
            let result = next(cancel, progress, batch, journal);
            queue.cancel(running);
            result
        });
        state.pending.push_back(work);
    }
    jobs.clone().drain();
    let pending = jobs.latest_undo().unwrap();
    assert_eq!(pending.len(), 1);
    assert!(pending.details().contains(file("a").to_str().unwrap()));
    assert!(file("b").exists() && file("c").exists());
    assert!(jobs.snapshots()[1].cancelled);
    assert_eq!(jobs.snapshots()[1].completed, 1);

    submit(&pending);
    jobs.clone().drain();
    assert!(jobs.latest_undo().is_none());
    assert_eq!(fs::read(file("a")).unwrap(), b"a");
    assert_eq!(fs::read(file("c")).unwrap(), b"c");
    assert_eq!(jobs.snapshots()[2].completed, 1);
}

#[test]
fn concurrent_rename_does_not_absorb_or_erase_an_in_progress_redo() {
    let root = tempfile::tempdir().unwrap();
    let file = |name: &str| root.path().join(name);
    let jobs = Jobs::default();
    let mut batch = Batch::default();
    for (from, to) in [("a", "b"), ("c", "d")] {
        fs::write(file(from), from).unwrap();
        batch
            .rename_checked(&RenameSource::read(file(from)).unwrap(), file(to))
            .unwrap();
    }
    jobs.remember(batch);
    let prepare = |batch: &Arc<Batch>| {
        let mut state = jobs.0.lock().unwrap();
        state.worker_live = true;
        jobs.submit_history(&mut state, batch).unwrap()
    };
    prepare(&jobs.latest_undo().unwrap());
    jobs.clone().drain();
    let redo = jobs.latest_redo().unwrap();
    let queued = prepare(&redo);
    jobs.cancel(queued);
    jobs.clone().drain();
    assert!(jobs.latest_undo().is_none());
    assert!(jobs.redo(&redo).is_err());
    prepare(&jobs.latest_redo().unwrap());
    {
        let mut state = jobs.0.lock().unwrap();
        let mut work = state.pending.pop_front().unwrap();
        let mut next = work.next;
        let queue = jobs.clone();
        let x = file("x");
        let y = file("y");
        fs::write(&x, "concurrent").unwrap();
        work.next = Box::new(move |cancel, progress, batch, journal| {
            let result = next(cancel, progress, batch, journal);
            if x.exists() {
                queue.remember(Batch::rename(x.clone(), y.clone()).unwrap());
            }
            result
        });
        state.pending.push_back(work);
    }
    jobs.clone().drain();
    assert!(jobs.latest_redo().is_none());
    let inverse = jobs.latest_undo().unwrap();
    assert_eq!(inverse.len(), 2);
    prepare(&inverse);
    jobs.clone().drain();
    assert_eq!(fs::read(file("a")).unwrap(), b"a");
    assert_eq!(fs::read(file("c")).unwrap(), b"c");
    assert_eq!(fs::read(file("y")).unwrap(), b"concurrent");
    assert_eq!(jobs.latest_undo().unwrap().len(), 1);
}
