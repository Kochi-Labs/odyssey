use super::*;
use std::{fs, os::unix::fs::symlink, time::Instant};

fn wait_for(context: &glib::MainContext, mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for sorted rows");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn names(model: &Directory) -> Vec<PathBuf> {
    model
        .imp()
        .rows
        .borrow()
        .snapshot
        .entries
        .iter()
        .map(|e| e.name().to_owned())
        .collect()
}

#[test]
fn metadata_order_tracks_writes_aliases_and_navigation() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let path =
                glib::mkdtemp(std::env::temp_dir().join("odyssey-live-sort-XXXXXX")).unwrap();
            let root = gio::File::for_path(&path);
            fs::write(path.join("a"), b"0123456789").unwrap();
            fs::write(path.join("b"), b"12").unwrap();
            fs::hard_link(path.join("b"), path.join("hard")).unwrap();
            symlink("b", path.join("soft")).unwrap();
            let model = Directory::for_folder(&root);
            let wait_names = |expected: &[&str]| {
                let expected: Vec<PathBuf> = expected.iter().map(PathBuf::from).collect();
                wait_for(&context, || {
                    names(&model) == expected && model.imp().scan.borrow().is_none()
                });
            };
            wait_names(&["a", "b", "hard", "soft"]);
            model.sort_by(SortKey::Size);
            wait_names(&["a", "b", "hard", "soft"]);
            let held = model.item(0).unwrap();

            // The inotify write is reported only on b. All three aliases gain size.
            fs::write(path.join("b"), [0; 20]).unwrap();
            wait_names(&["b", "hard", "soft", "a"]);
            // Repeated key reverses without rescanning the same size metadata.
            model.sort_by(SortKey::Size);
            wait_names(&["a", "b", "hard", "soft"]);
            assert_eq!(model.item(0).unwrap(), held);
            model.sort_by(SortKey::Size);
            wait_names(&["b", "hard", "soft", "a"]);
            assert_eq!(model.item(3).unwrap(), held);

            // Neither the old background result nor its monitor may publish
            // after navigation. The new folder inherits the requested order.
            let next = path.join("next");
            fs::create_dir(&next).unwrap();
            fs::write(next.join("c"), [0; 4]).unwrap();
            fs::write(next.join("z"), [0; 30]).unwrap();
            model.sort_by(SortKey::Modified);
            model.open(&gio::File::for_path(&next));
            model.sort_by(SortKey::Size);
            wait_names(&["z", "c"]);
            assert_eq!(model.file_at(0).unwrap().path(), Some(next.join("z")));
            drop(model);
            fs::remove_dir_all(path).unwrap();
        })
        .unwrap();
}

// GTK's selection model must be exercised on the existing display test's thread.
pub(super) fn selected_rename_survives_a_cancelled_worker() {
    let context = glib::MainContext::ref_thread_default();
    let path = glib::mkdtemp(std::env::temp_dir().join("odyssey-sort-rename-XXXXXX")).unwrap();
    let root = gio::File::for_path(&path);
    fs::write(path.join("old"), b"original").unwrap();
    fs::write(path.join("other"), b"x").unwrap();
    let model = Directory::for_folder(&root);
    wait_for(&context, || model.imp().ready.get());
    let selection = model.selection_model();
    selection.select_item(0, true);
    // Drive the exact ordering of the notifications without relying on OS
    // delivery latency. A worker consumes the rename before the header toggles.
    model.imp().monitor.take().unwrap().cancel();
    fs::rename(path.join("old"), path.join("new")).unwrap();
    model.imp().changes.borrow_mut().record(
        &root,
        &root.child("old"),
        Some(&root.child("new")),
        gio::FileMonitorEvent::Renamed,
        SortKey::Name,
    );
    model.start_scan();
    model.sort_by(SortKey::Size);
    fs::write(path.join("old"), [0; 12]).unwrap();
    model.imp().changes.borrow_mut().record(
        &root,
        &root.child("old"),
        None,
        gio::FileMonitorEvent::Created,
        SortKey::Size,
    );
    wait_for(&context, || {
        model.imp().scan.borrow().is_none() && model.n_items() == 3
    });
    let paths: Vec<_> = model
        .selected_paths(&selection.selection())
        .unwrap()
        .collect();
    assert_eq!(paths, [path.join("new")]);
    assert_eq!(names(&model), ["old", "new", "other"].map(PathBuf::from));
    drop(selection);
    drop(model);
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn hard_link_sort_repairs_aliases_after_unlink_replace_or_move_out() {
    use gio::FileMonitorEvent::{Changed, Created, Deleted, MovedOut};
    use std::time::SystemTime;

    // Make the numeric sizes and timestamps produce identical expected orders.
    let write = |path: &Path, n: u8| {
        fs::write(path, vec![0; usize::from(n)]).unwrap();
        fs::File::open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(n)))
            .unwrap();
    };
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            for key in [SortKey::Size, SortKey::Modified] {
                for (event, replace) in [(Deleted, false), (Deleted, true), (MovedOut, false)] {
                    let fixture =
                        glib::mkdtemp(std::env::temp_dir().join("odyssey-sort-unlink-XXXXXX"))
                            .unwrap();
                    let path = fixture.join("folder");
                    fs::create_dir(&path).unwrap();
                    let folder = gio::File::for_path(&path);
                    write(&path.join("a"), 1);
                    fs::hard_link(path.join("a"), path.join("b")).unwrap();
                    write(&path.join("c"), 5);
                    let model = Directory::for_folder(&folder);
                    model.sort_by(key);
                    wait_for(&context, || model.imp().scan.borrow().is_none());
                    assert_eq!(names(&model), ["c", "a", "b"].map(PathBuf::from));
                    let old_b = model.item(2).unwrap();
                    // Place every event in one reconciliation, independent of OS delivery.
                    model.imp().monitor.take().unwrap().cancel();
                    let notify = |kind| {
                        model.imp().changes.borrow_mut().record(
                            &folder,
                            &folder.child("a"),
                            None,
                            kind,
                            key,
                        )
                    };
                    write(&path.join("a"), 10);
                    notify(Changed);
                    if event == MovedOut {
                        fs::rename(path.join("a"), fixture.join("outside")).unwrap();
                    } else {
                        fs::remove_file(path.join("a")).unwrap();
                    }
                    if replace {
                        write(&path.join("a"), 0);
                        // A worker may already see the replacement before the
                        // next journal delivers its unlink and creation events.
                        model.start_scan();
                    }
                    notify(event);
                    if replace {
                        notify(Created);
                    } else {
                        model.start_scan();
                    }
                    wait_for(&context, || {
                        model.imp().scan.borrow().is_none()
                            && model.imp().refresh.borrow().is_none()
                            && !model.imp().changes.borrow().pending()
                    });
                    let actual = names(&model);
                    assert_ne!(
                        model.item(0).unwrap(),
                        old_b,
                        "reload the alias's visible details"
                    );
                    let expected = if replace {
                        vec!["b", "c", "a"]
                    } else {
                        vec!["b", "c"]
                    };
                    drop(model);
                    fs::remove_dir_all(fixture).unwrap();
                    assert_eq!(
                        actual,
                        expected.into_iter().map(PathBuf::from).collect::<Vec<_>>()
                    );
                }
            }
        })
        .unwrap();
}
