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
    let mut cursor = CompletionCursor::default();
    assert!(view.completions(&mut cursor).is_none());
    release.send(()).unwrap();
    at_next.recv_timeout(DEADLINE).unwrap();
    jobs.cancel(running);
    jobs.cancel(queued);
    assert_eq!(view.snapshots()[2].phase, Phase::Running);
    assert!(view.completions(&mut cursor).unwrap().is_empty());
    assert!(view.completions(&mut cursor).is_none());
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
    let completions = view.completions(&mut cursor).unwrap();
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].id, last);
    assert!(view.completions(&mut cursor).is_none());
    jobs.dismiss(last);
    let mut late = CompletionCursor::default();
    assert!(view.completions(&mut late).unwrap().is_empty());
    assert!(view.completions(&mut late).is_none());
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

#[test]
fn cancelling_queued_links_skips_every_item_and_keeps_conflicts_intact() {
    use crate::transfer::siblings::{Kind, Plan};
    use std::{
        ffi::OsStr,
        fs,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let raw = OsStr::from_bytes(b"broken-\xff");
    symlink("missing", root.join(raw)).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    let paths = [root.join(raw), root.join("folder")];
    let plan = || Plan::prepare(root, paths.iter().cloned(), Kind::Link).unwrap();
    let jobs = Jobs::default();
    let (resume, gate) = gate();
    jobs.enqueue_operation(
        Operation::CopyTo(root.into()),
        [root.join("placeholder")],
        move |_, _, _| {
            gate.recv_timeout(DEADLINE).unwrap();
            Ok(())
        },
    )
    .unwrap();
    let id = plan().submit(&jobs).unwrap();
    jobs.cancel(id);
    resume.send(()).unwrap();
    wait_idle(&jobs);
    assert!(jobs.snapshots()[1].cancelled);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);

    let request = plan();
    let taken = root.join("Link to folder");
    fs::write(&taken, b"occupied").unwrap();
    request.submit(&jobs).unwrap();
    wait_idle(&jobs);
    let result = &jobs.snapshots()[2];
    assert_eq!((result.completed, result.failed), (1, 1));
    assert_eq!(fs::read(taken).unwrap(), b"occupied");
    assert_eq!(
        fs::read_link(root.join(OsStr::from_bytes(b"Link to broken-\xff"))).unwrap(),
        Path::new(raw)
    );
}

#[test]
fn retry_copy_keeps_completed_outputs_and_previous_failures() {
    use std::{fs, os::unix::fs::MetadataExt};
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    fs::create_dir(&out).unwrap();
    let paths = ["ok", "collision", "replaced", "gone"].map(|name| root.path().join(name));
    for path in &paths {
        fs::write(path, b"original").unwrap();
    }
    for path in &paths[1..] {
        fs::write(out.join(path.file_name().unwrap()), b"busy").unwrap();
    }
    let jobs = Jobs::default();
    let first = jobs
        .enqueue_transfer(paths.clone(), out.clone(), crate::transfer::Action::Copy)
        .unwrap();
    wait_idle(&jobs);
    let snapshot = |id| jobs.snapshots().into_iter().find(|j| j.id == id).unwrap();
    assert_eq!((snapshot(first).completed, snapshot(first).failed), (1, 3));
    let original_errors = jobs.errors(first, 0, 10);
    let saved = out.join("ok");
    let metadata = fs::metadata(&saved).unwrap();
    for path in &paths[1..] {
        fs::remove_file(out.join(path.file_name().unwrap())).unwrap();
    }
    fs::rename(&paths[2], root.path().join("previous inode")).unwrap();
    fs::write(&paths[2], b"new file").unwrap();
    fs::remove_file(&paths[3]).unwrap();
    let second = jobs.retry_copy(first).unwrap();
    wait_idle(&jobs);
    let retry = snapshot(second);
    assert_eq!((retry.total, retry.completed, retry.failed), (3, 1, 2));
    assert_eq!(fs::read(out.join("collision")).unwrap(), b"original");
    assert!(!out.join("replaced").exists() && !out.join("gone").exists());
    assert_eq!(fs::metadata(&saved).unwrap().ino(), metadata.ino());
    assert_eq!(
        fs::metadata(&saved).unwrap().modified().unwrap(),
        metadata.modified().unwrap()
    );
    assert_eq!(jobs.errors(first, 0, 10), original_errors);
    assert_eq!(jobs.errors(second, 0, 10)[0].0, paths[2]);
    let third = jobs.retry_copy(second).unwrap();
    wait_idle(&jobs);
    assert_eq!((snapshot(third).total, snapshot(third).failed), (2, 2));
    assert!(!out.join("replaced").exists());
}

#[test]
fn retry_after_cancellation_copies_only_failed_and_identified_interrupted_items() {
    use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    let raw_name = OsStr::from_bytes(b"interrupted-\xff");
    let paths = [
        root.join("published"),
        root.join("conflict"),
        root.join(raw_name),
        root.join("unvisited"),
    ];
    for (i, p) in paths.iter().enumerate() {
        fs::write(p, vec![b'a'; i + 1]).unwrap();
    }
    fs::write(out.join("conflict"), b"busy").unwrap();

    let jobs = Jobs::default();
    let (proceed, pause) = gate();
    // Hold the worker so the copy can be instrumented at its real byte-progress callback.
    jobs.enqueue_operation(Operation::Duplicate, [root.join("gate")], move |_, _, _| {
        pause.recv_timeout(DEADLINE).unwrap();
        Ok(())
    })
    .unwrap();
    let id = jobs
        .enqueue_transfer(paths.clone(), out.clone(), crate::transfer::Action::Copy)
        .unwrap();
    let (reached, waiting) = gate();
    let (resume, paused) = gate();
    {
        let mut state = jobs.0.lock().unwrap();
        let work = state.pending.iter_mut().find(|work| work.id == id).unwrap();
        let mut next = std::mem::replace(&mut work.next, Box::new(|_, _, _, _| unreachable!()));
        work.next = Box::new(move |cancel, progress, batch, journal| {
            next(
                cancel,
                &mut |bytes, size| {
                    progress(bytes, size);
                    if bytes == 0 && size == 3 {
                        reached.send(()).unwrap();
                        paused.recv_timeout(DEADLINE).unwrap();
                    }
                },
                batch,
                journal,
            )
        });
    }
    proceed.send(()).unwrap();
    waiting.recv_timeout(DEADLINE).unwrap();
    jobs.cancel(id);
    resume.send(()).unwrap();
    wait_idle(&jobs);
    let original = &jobs.snapshots()[1];
    assert!(original.cancelled && original.interrupted_copy);
    assert_eq!(
        (original.completed, original.failed, original.total),
        (1, 1, 4)
    );
    assert_eq!(jobs.errors(id, 0, 10)[0].0, paths[1]);
    assert!(!out.join(raw_name).exists());
    // Removing a published output makes an erroneous replay observable.
    fs::remove_file(out.join("published")).unwrap();
    fs::remove_file(out.join("conflict")).unwrap();

    jobs.retry_copy(id).unwrap();
    wait_idle(&jobs);
    let retry = &jobs.snapshots()[2];
    assert_eq!((retry.completed, retry.failed, retry.total), (2, 0, 2));
    assert_eq!(fs::read(out.join(raw_name)).unwrap(), b"aaa");
    assert!(!out.join("published").exists());
    assert!(!out.join("unvisited").exists());

    // A later retry must still reject a replacement at the interrupted path.
    fs::remove_file(out.join(raw_name)).unwrap();
    fs::rename(&paths[2], root.join("original inode")).unwrap();
    fs::write(&paths[2], b"replacement").unwrap();
    let replaced = jobs.retry_copy(id).unwrap();
    wait_idle(&jobs);
    assert!(
        jobs.errors(replaced, 0, 10)
            .iter()
            .any(|(path, message)| path == &paths[2] && message.contains("Source changed"))
    );
    assert!(!out.join(raw_name).exists());
}

#[test]
fn retry_rejects_in_place_source_edits_even_after_another_failure() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    let target = out.join("file");
    let source = root.path().join("file");
    fs::create_dir(&out).unwrap();
    fs::write(&source, b"original").unwrap();
    fs::write(&target, b"occupied").unwrap();
    let jobs = Jobs::default();
    let first = jobs
        .enqueue_transfer([source.clone()], out, crate::transfer::Action::Copy)
        .unwrap();
    wait_idle(&jobs);
    assert_eq!(jobs.snapshots()[0].failed, 1);
    fs::remove_file(&target).unwrap();
    fs::write(&source, b"new content").unwrap();
    let mut previous = first;
    for _ in 0..2 {
        previous = jobs.retry_copy(previous).unwrap();
        wait_idle(&jobs);
        assert!(
            !target.exists(),
            "retry published a different source version"
        );
        assert!(jobs.errors(previous, 0, 1)[0].1.contains("Source changed"));
    }
}

#[test]
fn retry_cannot_be_redirected_to_another_destination() {
    use std::{fs, os::unix::fs::symlink};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file");
    let original = root.path().join("original");
    let replacement = root.path().join("replacement");
    let out = root.path().join("out");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&replacement).unwrap();
    fs::write(&source, b"private").unwrap();
    fs::write(original.join("file"), b"occupied").unwrap();
    symlink(&original, &out).unwrap();
    let jobs = Jobs::default();
    let mut previous = jobs
        .enqueue_transfer([source], out.clone(), crate::transfer::Action::Copy)
        .unwrap();
    wait_idle(&jobs);
    fs::remove_file(&out).unwrap();
    symlink(&replacement, &out).unwrap();
    for _ in 0..2 {
        previous = jobs.retry_copy(previous).unwrap();
        wait_idle(&jobs);
        assert_eq!(fs::read_dir(&replacement).unwrap().count(), 0);
        assert!(
            jobs.errors(previous, 0, 1)[0]
                .1
                .contains("Destination folder changed")
        );
    }
    fs::remove_file(original.join("file")).unwrap();
    fs::remove_file(&out).unwrap();
    symlink(&original, &out).unwrap();
    jobs.retry_copy(previous).unwrap();
    wait_idle(&jobs);
    assert_eq!(fs::read(original.join("file")).unwrap(), b"private");
}

#[test]
fn unverified_destination_requires_reselection() {
    use std::{fs, os::unix::fs::symlink};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file");
    let other = root.path().join("other");
    let out = root.path().join("out");
    fs::create_dir(&other).unwrap();
    fs::write(&source, b"private").unwrap();
    symlink(root.path().join("missing"), &out).unwrap();
    let jobs = Jobs::default();
    let first = jobs
        .enqueue_transfer([source], out.clone(), crate::transfer::Action::Copy)
        .unwrap();
    wait_idle(&jobs);
    fs::remove_file(&out).unwrap();
    symlink(&other, &out).unwrap();
    let retry = jobs.retry_copy(first);
    wait_idle(&jobs);
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    assert!(retry.unwrap_err().to_string().contains("destination"));
}

#[test]
fn mapped_panels_refresh_only_the_running_job_until_a_structural_change() {
    let jobs = Jobs::default();
    let (ready, reached) = gate();
    let (resume, paused) = gate();
    let id = jobs
        .enqueue_operation(
            Operation::Trash,
            [PathBuf::from("active")],
            move |_, _, _| {
                ready.send(()).unwrap();
                paused.recv_timeout(DEADLINE).unwrap();
                Ok(())
            },
        )
        .unwrap();
    reached.recv_timeout(DEADLINE).unwrap();
    let mut panel = PanelCursor::default();
    let mut other = PanelCursor::default();
    assert!(matches!(panel.read(&jobs), PanelUpdate::All(rows) if rows.len() == 1));
    let tick = || {
        jobs.progress(
            id,
            &mut 0,
            &mut vec![],
            Publication::Progress(Some((5, 10))),
            None,
        )
    };
    tick();
    assert!(
        matches!(panel.read(&jobs), PanelUpdate::Progress(job) if job.id == id && job.current_bytes == Some((5,10)))
    );
    assert!(matches!(other.read(&jobs), PanelUpdate::All(rows) if rows.len() == 1));
    let queued = jobs
        .enqueue_operation(
            Operation::Trash,
            [PathBuf::from("later")],
            |_, _, _| unreachable!(),
        )
        .unwrap();
    // A subsequent progress tick must not hide a coalesced insertion.
    tick();
    assert!(matches!(panel.read(&jobs), PanelUpdate::All(rows) if rows.len() == 2));
    tick();
    assert!(matches!(panel.read(&jobs), PanelUpdate::Progress(job) if job.id == id));
    jobs.cancel(queued);
    tick();
    assert!(matches!(other.read(&jobs), PanelUpdate::All(rows) if rows[1].cancelled));
    jobs.dismiss(queued);
    tick();
    assert!(matches!(panel.read(&jobs), PanelUpdate::All(rows) if rows.len() == 1));
    resume.send(()).unwrap();
    wait_idle(&jobs);
    assert!(matches!(panel.read(&jobs), PanelUpdate::All(rows) if rows[0].complete()));
}
