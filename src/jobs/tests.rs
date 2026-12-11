use super::*;
use std::sync::mpsc::{Receiver, Sender, channel};

const DEADLINE: Duration = Duration::from_secs(5);

fn wait_idle(jobs: &Jobs) {
    let mut updates = jobs.subscribe();
    gtk::glib::MainContext::new().block_on(async {
        gtk::glib::future_with_timeout(DEADLINE, async {
            while !jobs.is_idle() {
                updates.next().await.unwrap();
            }
        })
        .await
        .expect("queue did not drain");
    });
}

fn gate() -> (Sender<()>, Receiver<()>) {
    channel()
}

#[test]
fn cancellation_while_resolving_a_path_skips_its_operation() {
    let jobs = Jobs::default();
    let (resolving, ready) = gate();
    let (resume, paused) = gate();
    let items = [PathBuf::from("next")].into_iter().inspect(move |_| {
        resolving.send(()).unwrap();
        paused.recv_timeout(DEADLINE).unwrap();
    });
    let (started, calls) = gate();
    let id = jobs
        .enqueue_operation(Operation::Trash, items, move |_, _, _| {
            started.send(()).unwrap();
            Ok(())
        })
        .unwrap();
    ready.recv_timeout(DEADLINE).unwrap();
    jobs.cancel(id);
    resume.send(()).unwrap();
    wait_idle(&jobs);
    assert_eq!(calls.try_iter().count(), 0);
    let snapshot = &jobs.snapshots()[0];
    assert!(snapshot.cancelled);
    assert_eq!(snapshot.completed, 0);
}

#[test]
fn cancel_before_and_during_work_preserves_outcomes_and_queue_order() {
    let jobs = Jobs::default();
    let (reached, at_gate) = gate();
    let (release, barrier) = gate();
    let (started, starts) = channel();
    let paths = ["ok", "denied", "wait", "unstarted"].map(PathBuf::from);
    let running = jobs
        .enqueue_operation(
            Operation::CopyTo(Path::new("/out").into()),
            paths,
            move |path, cancel, _| {
                started.send(path.to_owned()).unwrap();
                if path == Path::new("denied") {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if path == Path::new("wait") {
                    reached.send(()).unwrap();
                    barrier.recv_timeout(DEADLINE).unwrap();
                    assert!(cancel.load(Ordering::Relaxed));
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
        )
        .unwrap();
    at_gate.recv_timeout(DEADLINE).unwrap();
    // Reattaching an observer (e.g. another view) never re-submits the request.
    let view = jobs.clone();
    let _listener = view.subscribe();
    assert_eq!(view.snapshots()[0].phase, Phase::Running);
    let queued = jobs
        .enqueue_operation(
            Operation::CopyTo(Path::new("/other").into()),
            [PathBuf::from("never")],
            |_, _, _| panic!("cancelled queued item was executed"),
        )
        .unwrap();
    let (next_reached, at_next) = gate();
    let (next_release, next_barrier) = gate();
    let last = jobs
        .enqueue_operation(
            Operation::CopyTo(Path::new("/last").into()),
            [PathBuf::from("last")],
            move |_, cancel, _| {
                next_reached.send(()).unwrap();
                next_barrier.recv_timeout(DEADLINE).unwrap();
                assert!(!cancel.load(Ordering::Relaxed));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(jobs.snapshots()[1].phase, Phase::Queued);
    view.cancel(queued);
    jobs.cancel(running);
    view.cancel(running);
    jobs.dismiss(running);
    assert_eq!(view.snapshots()[0].phase, Phase::Cancelling);
    assert_eq!(view.snapshots()[1].phase, Phase::Finished);
    release.send(()).unwrap();
    at_next.recv_timeout(DEADLINE).unwrap();
    jobs.cancel(running);
    jobs.cancel(queued);
    assert_eq!(view.snapshots()[2].phase, Phase::Running);
    next_release.send(()).unwrap();
    wait_idle(&jobs);
    let snapshot = view.snapshots();
    assert!(snapshot[0].cancelled);
    assert_eq!(
        (snapshot[0].total, snapshot[0].completed, snapshot[0].failed),
        (4, 1, 1)
    );
    assert!(snapshot[1].cancelled);
    assert_eq!(snapshot[1].completed, 0);
    assert!(!snapshot[2].cancelled);
    assert_eq!((snapshot[2].id, snapshot[2].completed), (last, 1));
    assert_eq!(
        snapshot[2].operation,
        Operation::CopyTo(Path::new("/last").into())
    );
    assert_eq!(view.errors(running, 0, 5)[0].0, Path::new("denied"));
    assert_eq!(
        starts.try_iter().collect::<Vec<_>>(),
        ["ok", "denied", "wait"].map(PathBuf::from)
    );
    jobs.dismiss(running);
    assert!(jobs.errors(running, 0, 10).is_empty());
    assert_eq!(jobs.snapshots().len(), 2);
}

#[test]
fn final_publication_wins_a_cancel_race_and_byte_updates_are_coalesced() {
    let jobs = Jobs::default();
    let mut slow_observer = jobs.subscribe();
    let (reached, at_gate) = gate();
    let (release, barrier) = gate();
    let id = jobs
        .enqueue_operation(
            Operation::CopyTo(Path::new("/out").into()),
            [PathBuf::from("large")],
            move |_, _, report| {
                for n in 1..=100_000 {
                    report(n, 100_000);
                }
                reached.send(()).unwrap();
                barrier.recv_timeout(DEADLINE).unwrap();
                // Publication succeeded immediately before cancellation was observed.
                Ok(())
            },
        )
        .unwrap();
    at_gate.recv_timeout(DEADLINE).unwrap();
    let snapshot = jobs.snapshots();
    let (bytes, size) = snapshot[0].current_bytes.unwrap();
    assert!((1..=100_000).contains(&bytes));
    assert_eq!(size, 100_000);
    jobs.cancel(id);
    release.send(()).unwrap();
    wait_idle(&jobs);
    let snapshot = jobs.snapshots();
    assert_eq!(snapshot[0].phase, Phase::Finished);
    assert_eq!(snapshot[0].completed, 1);
    assert!(!snapshot[0].cancelled);
    assert_eq!(snapshot[0].current_bytes, None);
    assert_eq!(slow_observer.0.try_recv(), Ok(()));
    assert_eq!(slow_observer.0.try_recv(), Err(mpsc::TryRecvError::Empty));
}

#[test]
fn errors_are_paged_in_submission_order_and_new_batches_restart_worker() {
    let jobs = Jobs::default();
    for _ in 0..2 {
        let id = jobs
            .enqueue_operation(
                Operation::CopyTo(Path::new("/out").into()),
                (0..8).map(|n| PathBuf::from(n.to_string())),
                |p, _, _| {
                    if p == Path::new("4") {
                        Ok(())
                    } else {
                        Err(io::ErrorKind::AlreadyExists.into())
                    }
                },
            )
            .unwrap();
        wait_idle(&jobs);
        let snapshot = jobs.snapshots();
        assert_eq!((snapshot[0].completed, snapshot[0].failed), (1, 7));
        assert_eq!(
            jobs.errors(id, 3, 2)
                .into_iter()
                .map(|(p, _)| p)
                .collect::<Vec<_>>(),
            ["3", "5"].map(PathBuf::from)
        );
        assert!(jobs.errors(id, usize::MAX, 10).is_empty());
        jobs.dismiss(id);
    }
}
