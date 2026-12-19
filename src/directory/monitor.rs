//! GIO attaches a monitor to the thread-default context which creates it.
//! Keep setup, event dispatch and cancellation together, off GTK. A slow
//! filesystem must never hold up another folder's initial listing.
use super::*;
use futures_channel::mpsc;
use futures_util::StreamExt;
use std::{
    sync::{OnceLock, mpsc as sync},
    time::Instant,
};

pub(super) const SETUP_BUDGET: Duration = Duration::from_millis(100);
pub(super) type Setup = sync::Receiver<()>;

enum Event {
    Changed(gio::File, Option<gio::File>, gio::FileMonitorEvent),
    Reconcile,
    Unsupported,
}

// One sleeping main loop serves all native watches. GVfs has a separate
// lazy loop so a stalled backend cannot delay local monitor delivery.
fn context(native: bool) -> &'static glib::MainContext {
    static LOCAL: OnceLock<glib::MainContext> = OnceLock::new();
    static NETWORK: OnceLock<glib::MainContext> = OnceLock::new();
    let slot = if native { &LOCAL } else { &NETWORK };
    slot.get_or_init(|| {
        let context = glib::MainContext::new();
        let worker = context.clone();
        std::thread::Builder::new()
            .name("folder-watch".into())
            .spawn(move || {
                worker
                    .with_thread_default(|| glib::MainLoop::new(Some(&worker), false).run())
                    .unwrap()
            })
            .expect("could not start directory monitor");
        context
    })
}

pub(super) fn watch(directory: &Directory, folder: &gio::File) -> Setup {
    let cancel = gio::Cancellable::new();
    directory.imp().monitor.replace(Some(cancel.clone()));
    let (ready, setup) = sync::channel();
    let (mut send, mut receive) = mpsc::channel(128);
    let weak = directory.downgrade();
    let token = cancel.clone();
    glib::spawn_future_local(async move {
        while let Some(event) = receive.next().await {
            let Some(dir) = weak.upgrade() else { break };
            if token.is_cancelled() {
                break;
            }
            match event {
                Event::Changed(file, other, kind) => dir.changed(&file, other.as_ref(), kind),
                Event::Unsupported => {
                    dir.imp().monitor.take();
                    break;
                }
                Event::Reconcile => {
                    dir.mark_rescan();
                    dir.schedule_refresh();
                }
            }
        }
    });
    let folder = folder.clone();
    let deadline = Instant::now() + SETUP_BUDGET;
    let queued = cancel.clone();
    let install = context(folder.is_native()).spawn(async move {
        if cancel.is_cancelled() {
            return;
        }
        let Ok(monitor) =
            folder.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, Some(&cancel))
        else {
            let _ = send.try_send(Event::Unsupported);
            return;
        };
        // The scan may have proceeded during slow monitor setup. Reconcile
        // only after the watch is installed to close the missed-event gap.
        let _ = ready.send(());
        if Instant::now() >= deadline {
            let _ = send.try_send(Event::Reconcile);
        }
        // Each bounded sender reserves one slot. Even when a burst fills
        // the event queue, the second sender can request a full rescan.
        let rescan = RefCell::new(send.clone());
        let send = RefCell::new(send);
        monitor.connect_changed(move |_, file, other, event| {
            let update = Event::Changed(file.clone(), other.cloned(), event);
            if send.borrow_mut().try_send(update).is_err() {
                let _ = rescan.borrow_mut().try_send(Event::Reconcile);
            }
        });
        glib::spawn_future_local(async move {
            cancel.future().await;
            monitor.cancel();
        });
    });
    // If another mount is stuck in monitor_directory, remove abandoned
    // setup sources now. Waiting for the context to drain would retain a
    // folder, channel and UI receiver for every superseded visit.
    queued.connect_cancelled(move |_| install.abort());
    setup
}

#[test]
fn stalled_setup_allows_navigation_and_reconciles_the_unwatched_interval() {
    let ui = glib::MainContext::new();
    ui.with_thread_default(|| {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(first.path().join("old"), []).unwrap();
        let (resume, blocked) = sync::channel();
        let (started, wait) = sync::channel();
        // Hold the monitor context exactly where a blocking mount would
        // hold it, without mounting anything or pausing the GTK context.
        context(true).spawn(async move {
            started.send(()).unwrap();
            let _ = blocked.recv_timeout(Duration::from_secs(3));
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        let directory = Directory::for_folder(&gio::File::for_path(first.path()));
        let (scan, monitor) = directory.pending_read();
        directory.open(&gio::File::for_path(second.path()));
        assert!(scan.is_cancelled() && monitor.is_cancelled());
        let abandoned = monitor.downgrade();
        drop(monitor);
        ui.block_on(async {
            glib::future_with_timeout(Duration::from_secs(2), async {
                let mut beats = 0;
                while !directory.is_ready() {
                    glib::timeout_future(Duration::from_millis(5)).await;
                    beats += 1;
                }
                assert!(beats > 1);
                assert!(abandoned.upgrade().is_none(), "queued watch still retained");
                assert_eq!(directory.n_items(), 0);
                std::fs::write(second.path().join("new"), []).unwrap();
                resume.send(()).unwrap();
                while directory.n_items() == 0 {
                    glib::timeout_future(Duration::from_millis(5)).await;
                }
                assert_eq!(
                    directory.file_at(0).unwrap().path(),
                    Some(second.path().join("new"))
                );
            })
            .await
            .unwrap();
        });
    })
    .unwrap();
}

#[test]
fn blocked_enumeration_leaves_workers_for_other_paths() {
    let ui = glib::MainContext::new();
    ui.with_thread_default(|| {
        let share = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        std::fs::write(share.path().join("old"), []).unwrap();
        std::fs::write(local.path().join("local"), []).unwrap();
        let remote = gio::File::for_path(share.path());
        let fast = gio::File::for_path(local.path());
        let (started, wait) = sync::channel();
        let (resume, blocked) = sync::channel();
        // Hold a directory iterator between reads as if getdents had
        // stalled. The worker cannot observe cancellation until released.
        let token = gio::Cancellable::new();
        let path = share.path().to_owned();
        let stalled = crate::scan::folder_worker(remote.clone(), token.clone(), move || {
            let mut entries = std::fs::read_dir(path).unwrap();
            let first = entries.next().unwrap().unwrap().file_name();
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            first
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        token.cancel();
        let start = Instant::now();
        ui.block_on(async {
            glib::future_with_timeout(Duration::from_secs(3), async {
                let mut panes = Vec::new();
                for _ in 0..8 {
                    panes.push(Directory::for_folder(&remote));
                }
                let active = panes.pop().unwrap();
                // Exercise queued cancellation and the late old completion.
                let mut beats = 0;
                for _ in 0..4 {
                    glib::timeout_future(Duration::from_millis(5)).await;
                    beats += 1;
                }
                let (scan, monitor) = active.pending_read();
                active.open(&fast);
                assert!(scan.is_cancelled() && monitor.is_cancelled());
                let other = Directory::for_folder(&fast);
                while !active.is_ready() || !other.is_ready() {
                    glib::timeout_future(Duration::from_millis(5)).await;
                    beats += 1;
                }
                assert!(panes.iter().all(|pane| !pane.is_ready()));
                eprintln!(
                    "local panes ready after {:?}, {beats} heartbeats during stall",
                    start.elapsed()
                );
                std::fs::rename(share.path().join("old"), share.path().join("new")).unwrap();
                resume.send(()).unwrap();
                assert_eq!(stalled.await.unwrap(), "old");
                while panes.iter().any(|pane| !pane.is_ready()) {
                    glib::timeout_future(Duration::from_millis(5)).await;
                }
                for pane in panes {
                    assert_eq!(
                        pane.file_at(0).unwrap().basename().unwrap(),
                        Path::new("new")
                    );
                }
                assert_eq!(
                    active.file_at(0).unwrap().basename().unwrap(),
                    Path::new("local")
                );
            })
            .await
            .unwrap();
        });
    })
    .unwrap();
}
