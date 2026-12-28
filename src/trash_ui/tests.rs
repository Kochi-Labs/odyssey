use super::*;

#[test]
fn conflict_names_are_one_normal_component() {
    for invalid in ["", ".", "..", "/", "../x", "one/two", "one/", "a\0b"] {
        assert!(!valid_name(invalid));
    }
    for valid in [".restored", "a b", "another.part", "restored 🦀"] {
        assert!(valid_name(valid));
    }
}

#[test]
#[ignore = "requires a GTK display, D-Bus session and GVfs Trash backend"]
fn keyboard_trash_and_restore_round_trip() {
    crate::tests::in_private_trash_session(
        "trash_ui::tests::keyboard_trash_and_restore_round_trip",
        check_round_trip,
    );
}

pub(super) fn find<T: IsA<gtk::Widget>>(
    root: &gtk::Widget,
    predicate: &impl Fn(&T) -> bool,
) -> Option<T> {
    if let Some(widget) = root.downcast_ref::<T>().filter(|w| predicate(w)) {
        return Some(widget.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, predicate) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

#[track_caller]
pub(super) fn wait_for(mut ready: impl FnMut() -> bool) {
    use std::time::{Duration, Instant};
    let until = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for Trash UI");
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn check_round_trip(home: &Path) {
    use std::fs;

    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.TrashTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let source = home.join("work");
    fs::create_dir(&source).unwrap();
    // Other mounted volumes may have their own Trash. Select only our fixtures.
    let id = glib::uuid_string_random();
    let download = format!("{id}.part");
    let folder = format!("{id}-directory");
    fs::write(source.join(&download), b"original").unwrap();
    fs::create_dir(source.join(&folder)).unwrap();
    fs::write(source.join(&folder).join("child"), b"nested").unwrap();
    let directory = Directory::for_folder(&gio::File::for_path(&source));
    let jobs = Jobs::default();
    crate::show_browser(&app, directory.clone(), &jobs);
    let window = app.active_window().unwrap();
    let view = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let model = view.model().unwrap();
    let ops = find(window.upcast_ref(), &|w: &gtk::MenuButton| {
        w.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    let close_operations = || {
        ops.popdown();
        wait_for(|| !ops.popover().is_some_and(|p| p.is_mapped()));
    };
    let index = |name: &str| {
        (0..model.n_items()).find(|&pos| {
            model
                .item(pos)
                .and_downcast::<gio::FileInfo>()
                .is_some_and(|i| i.display_name() == name)
        })
    };
    let focus_row = |name: &str| {
        let row = || {
            find(view.upcast_ref(), &|l: &gtk::Label| {
                l.is_mapped() && l.text() == name
            })
        };
        wait_for(|| row().is_some());
        let mut w = row().unwrap().upcast::<gtk::Widget>();
        while let Some(parent) = w.parent() {
            if parent == view {
                break;
            }
            w = parent;
        }
        assert!(w.grab_focus());
    };
    let keys = view
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
        .find(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
        .unwrap();
    let press = |key: gtk::gdk::Key, mods: gtk::gdk::ModifierType| {
        keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &mods])
    };
    let select = |name: &str, exclusive| {
        model.select_item(index(name).unwrap(), exclusive);
    };
    wait_for(|| index(&download).is_some() && index(&folder).is_some());
    focus_row(&download);
    select(&download, true);
    select(&folder, false);
    // No permanent-deletion modifier is registered.
    assert!(!press(
        gtk::gdk::Key::Delete,
        gtk::gdk::ModifierType::SHIFT_MASK
    ));
    assert!(press(
        gtk::gdk::Key::Delete,
        gtk::gdk::ModifierType::empty()
    ));
    wait_for(|| jobs.is_idle() && index(&folder).is_none() && index(&download).is_none());
    assert!(!source.join(&download).exists());
    assert!(!source.join(&folder).exists());
    assert!(
        ops.popover().is_none(),
        "Delete should leave Operations closed"
    );

    let trash = find(window.upcast_ref(), &|b: &gtk::Button| {
        find(b.upcast_ref(), &|l: &gtk::Label| l.text() == "Trash").is_some()
    })
    .unwrap();
    wait_for(|| {
        find(trash.upcast_ref(), &|icon: &gtk::Image| {
            icon.icon_name().as_deref() == Some("user-trash-full-symbolic")
        })
        .is_some()
    });
    assert!(trash.grab_focus() && trash.activate());
    wait_for(|| directory.is_trash() && index(&download).is_some() && index(&folder).is_some());
    assert_eq!(
        crate::tests::summary(window.upcast_ref()),
        format!("{} items", directory.n_items())
    );
    let date = find(window.upcast_ref(), &|button: &gtk::Button| {
        button
            .child()
            .and_downcast::<gtk::Label>()
            .is_some_and(|l| l.text() == "Date Deleted")
    })
    .expect("Trash deletion date column");
    assert!(date.grab_focus());
    window.emit_by_name::<()>("activate-focus", &[]);
    wait_for(|| directory.sort_order().key == crate::scan::SortKey::Deleted);
    wait_for(|| {
        find(view.upcast_ref(), &|l: &gtk::Label| {
            l.is_mapped() && l.text() == glib::filename_display_name(&source)
        })
        .is_some()
    });
    focus_row(&download);
    select(&download, true);
    gtk::prelude::WidgetExt::activate_action(&window, "win.restore-trash-to", None).unwrap();
    let chooser = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::FileChooserDialog>().ok())
            .find(|d| d.is_visible() && d.title().is_some_and(|t| t.contains(&download)))
    };
    wait_for(|| chooser().is_some());
    chooser().unwrap().response(gtk::ResponseType::Cancel);
    wait_for(|| chooser().is_none());
    assert!(jobs.is_idle() && index(&download).is_some());
    for (action, title) in [
        ("win.discard-trash", "Delete from Trash"),
        ("win.empty-trash", "Empty Trash"),
    ] {
        gtk::prelude::WidgetExt::activate_action(&window, action, None).unwrap();
        let dialog = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                .find(|d| d.is_visible() && d.text().as_deref() == Some(title))
        };
        wait_for(|| dialog().is_some());
        let shown = dialog().unwrap();
        assert_ne!(
            shown.default_widget(),
            shown.widget_for_response(gtk::ResponseType::Accept)
        );
        shown.response(gtk::ResponseType::Cancel);
        wait_for(|| dialog().is_none());
        assert!(jobs.is_idle() && index(&download).is_some() && index(&folder).is_some());
    }
    fs::write(source.join(&download), b"occupied").unwrap();

    let restore = |both| {
        close_operations();
        focus_row(&download);
        select(&download, true);
        if both {
            select(&folder, false);
        }
        assert!(!press(
            gtk::gdk::Key::Delete,
            gtk::gdk::ModifierType::empty()
        ));
        assert!(press(
            gtk::gdk::Key::F10,
            gtk::gdk::ModifierType::SHIFT_MASK
        ));
        let menu = find(view.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
        let item = find(menu.upcast_ref(), &|w: &gtk::Widget| {
            w.property::<gtk::AccessibleRole>("accessible-role") == gtk::AccessibleRole::MenuItem
                && find(w, &|l: &gtk::Label| l.text() == "Restore").is_some()
        })
        .expect("Restore is in the keyboard menu after returning from a Trash confirmation");
        assert_eq!(model.selection().size(), if both { 2 } else { 1 });
        assert!(item.activate());
        wait_for(|| menu.parent().is_none());
    };
    let conflict = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.title().as_deref() == Some("Restore conflict") && d.is_mapped())
    };

    restore(true);
    wait_for(|| conflict().is_some() && index(&folder).is_none());
    assert!(index(&download).is_some());
    assert_eq!(fs::read(source.join(&download)).unwrap(), b"occupied");
    assert_eq!(
        fs::read(source.join(&folder).join("child")).unwrap(),
        b"nested"
    );
    let keep = conflict()
        .unwrap()
        .widget_for_response(gtk::ResponseType::Cancel)
        .unwrap();
    assert!(keep.activate());
    wait_for(|| conflict().is_none());
    assert!(index(&download).is_some());
    restore(false);
    wait_for(|| conflict().is_some());
    let dialog = conflict().unwrap();
    let accept = dialog
        .widget_for_response(gtk::ResponseType::Accept)
        .unwrap();
    let entry = find(dialog.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
    entry.set_text("../escape");
    assert!(!accept.is_sensitive());
    // The alternate name can also be taken before the worker publishes.
    fs::write(source.join("already-taken.part"), b"also occupied").unwrap();
    entry.set_text("already-taken.part");
    assert!(accept.is_sensitive() && accept.activate());
    wait_for(|| {
        conflict().is_some_and(|d| {
            find(d.upcast_ref(), &|l: &gtk::Label| {
                l.text().contains("already-taken.part")
            })
            .is_some()
        })
    });
    assert_eq!(
        fs::read(source.join("already-taken.part")).unwrap(),
        b"also occupied"
    );
    assert_eq!(fs::read(source.join(&download)).unwrap(), b"occupied");
    let retry = conflict().unwrap();
    find(retry.upcast_ref(), &|_: &gtk::Entry| true)
        .unwrap()
        .set_text("restored.part");
    assert!(
        retry
            .widget_for_response(gtk::ResponseType::Accept)
            .unwrap()
            .activate()
    );
    wait_for(|| conflict().is_none() && jobs.is_idle() && index(&download).is_none());
    assert_eq!(fs::read(source.join(&download)).unwrap(), b"occupied");
    assert_eq!(fs::read(source.join("restored.part")).unwrap(), b"original");
    assert_eq!(
        jobs.snapshots()
            .iter()
            .filter(|j| j.operation == Operation::Restore)
            .map(|j| j.completed)
            .sum::<usize>(),
        2
    );

    // Reusing a Trash key must not retarget an already-submitted restore.
    // Hold the FIFO worker until another client has restored the selected
    // item and trashed a different inode at exactly the same key.
    let original = source.join(&download);
    trash::move_to_trash(&original).unwrap();
    wait_for(|| index(&download).is_some());
    let item = directory.file_at(index(&download).unwrap()).unwrap();
    let (release, barrier) = std::sync::mpsc::channel();
    let blocker = jobs
        .enqueue_operation(
            Operation::Trash,
            [PathBuf::from("barrier")],
            move |_, _, _| {
                barrier
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .map_err(io::Error::other)
            },
        )
        .unwrap();
    wait_for(|| {
        jobs.snapshots()
            .iter()
            .any(|j| j.id == blocker && j.phase == crate::jobs::Phase::Running)
    });
    restore(false);
    let queued = jobs.snapshots().pop().unwrap();
    assert_eq!(queued.operation, Operation::Restore);
    assert_eq!(queued.phase, crate::jobs::Phase::Queued);
    item.move_(
        &gio::File::for_path(&original),
        gio::FileCopyFlags::NONE,
        gio::Cancellable::NONE,
        None,
    )
    .unwrap();
    fs::rename(&original, source.join("first-generation")).unwrap();
    fs::write(&original, b"replacement").unwrap();
    trash::move_to_trash(&original).unwrap();
    wait_for(|| item.query_exists(gio::Cancellable::NONE));
    release.send(()).unwrap();
    wait_for(|| jobs.is_idle());
    let finished = jobs
        .snapshots()
        .into_iter()
        .find(|j| j.id == queued.id)
        .unwrap();
    assert_eq!((finished.completed, finished.failed), (0, 1));
    assert!(jobs.errors(queued.id, 0, 1)[0].1.contains("has changed"));
    wait_for(|| index(&download).is_some());
    assert!(!original.exists());
    let (contents, _) = item.load_contents(gio::Cancellable::NONE).unwrap();
    assert_eq!(contents.as_ref(), b"replacement");
    assert_eq!(
        fs::read(source.join("first-generation")).unwrap(),
        b"occupied"
    );
    // The stale job deliberately reused this exact Trash key. Reopen the view
    // so the confirmed selection refers to the replacement's generation.
    close_operations();
    directory.open(&gio::File::for_path(&source));
    wait_for(|| index("first-generation").is_some());
    directory.open(&gio::File::for_uri("trash:///"));
    wait_for(|| index(&download).is_some());
    select(&download, true);
    WidgetExt::activate_action(&window, "win.discard-trash", None).unwrap();
    let delete_dialog = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
            .find(|d| d.is_visible() && d.text().as_deref() == Some("Delete from Trash"))
    };
    wait_for(|| delete_dialog().is_some());
    delete_dialog().unwrap().response(gtk::ResponseType::Accept);
    wait_for(|| jobs.is_idle() && index(&download).is_none());
    assert!(!item.query_exists(gio::Cancellable::NONE));
    assert!(
        jobs.snapshots()
            .iter()
            .any(|j| j.operation == Operation::DiscardTrash && (j.completed, j.failed) == (1, 0))
    );
    // Undo addresses the captured records, regardless of the current view.
    directory.open(&gio::File::for_path(&source));
    wait_for(|| index("restored.part").is_some());
    select("restored.part", true);
    WidgetExt::activate_action(&window, "win.move-to-trash", None).unwrap();
    wait_for(|| jobs.is_idle() && !source.join("restored.part").exists());
    close_operations();
    directory.open(&gio::File::for_path(home));
    ops.popup();
    let undo = || {
        find(
            ops.popover().unwrap().upcast_ref(),
            &|button: &gtk::Button| {
                button.label().as_deref() == Some("Undo Move to Trash") && button.is_sensitive()
            },
        )
    };
    wait_for(|| undo().is_some());
    undo().unwrap().emit_clicked();
    let review = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
        .find(|d| d.title().as_deref() == Some("Undo Move to Trash"))
        .unwrap();
    assert!(
        find(review.upcast_ref(), &|label: &gtk::Label| {
            label
                .text()
                .contains(source.join("restored.part").to_str().unwrap())
        })
        .is_some()
    );
    review.response(gtk::ResponseType::Accept);
    wait_for(|| jobs.is_idle() && source.join("restored.part").exists());
    assert_eq!(fs::read(source.join("restored.part")).unwrap(), b"original");
    assert_eq!(directory.file().unwrap().path().as_deref(), Some(home));
    window.close();
}

#[test]
fn drop_review_checks_each_parent_and_stays_in_order_after_a_replacement() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("other");
    fs::create_dir(&folder).unwrap();
    let first = root.path().join("one");
    let second = folder.join("two");
    let third = root.path().join("three");
    let files = [first, second, third];
    for file in &files {
        fs::write(file, "original").unwrap();
    }
    let mut review = trash::review::Review::capture_drop(&files, &AtomicBool::new(false)).unwrap();
    // Keep the original file identity, but put it under a new parent.
    let old = root.path().join("old");
    fs::rename(&folder, &old).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::rename(old.join("two"), &files[1]).unwrap();
    review.verify_next(&files[0]).unwrap();
    assert!(review.verify_next(&files[1]).is_err());
    review.verify_next(&files[2]).unwrap();
}

#[test]
fn dropped_batches_must_be_entirely_local() {
    let local = gio::File::for_path("/tmp/one");
    let share = gio::File::for_uri("sftp://sam@example.invalid/two");
    assert!(local_drop(vec![]).is_err());
    assert!(local_drop(vec![local.clone(), share]).is_err());
    assert!(local_drop(vec![gio::File::for_path("/")]).is_err());
    assert!(local_drop(vec![local.clone(), local]).is_err());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus session"]
fn dropped_files_require_confirmation_before_trashing() {
    crate::tests::in_private_trash_session(
        "trash_ui::tests::dropped_files_require_confirmation_before_trashing",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let window = gtk::ApplicationWindow::new(&app);
            window.present();
            let jobs = Jobs::default();
            let actions = Actions {
                window: window.downgrade(),
                jobs: jobs.clone(),
                holding: Rc::default(),
                prompts: OnceCell::new(),
            };
            let many = (0..=crate::undo::MAX_ITEMS)
                .map(|i| home.join(format!("batch-{i}")))
                .collect::<Vec<_>>();
            for file in &many {
                std::fs::write(file, "keep").unwrap();
            }
            glib::MainContext::default().block_on(async {
                let cancel = async {
                    let started = std::time::Instant::now();
                    loop {
                        glib::timeout_future(std::time::Duration::from_millis(5)).await;
                        assert!(
                            started.elapsed().as_secs() < 8,
                            "missing oversized drop confirmation"
                        );
                        if let Some(prompt) = gtk::Window::list_toplevels()
                            .into_iter()
                            .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                            .find(|d| {
                                d.is_visible()
                                    && d.widget_for_response(gtk::ResponseType::Accept).is_some()
                            })
                        {
                            assert!(
                                prompt
                                    .secondary_text()
                                    .unwrap()
                                    .contains(&format!("last {}", crate::undo::MAX_ITEMS))
                            );
                            prompt.response(gtk::ResponseType::Cancel);
                            break;
                        }
                    }
                };
                futures_util::future::join(confirm_drop(&window, &actions, many), cancel).await;
            });
            assert!(jobs.snapshots().is_empty());
            let path = home.join("test #1");
            std::fs::write(&path, "drop").unwrap();
            for response in [gtk::ResponseType::Cancel, gtk::ResponseType::Accept] {
                let files = local_drop(vec![gio::File::for_path(&path)]).unwrap();
                glib::timeout_add_local(std::time::Duration::from_millis(5), move || {
                    let Some(dialog) = gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                        .find(|d| {
                            d.is_visible()
                                && d.widget_for_response(gtk::ResponseType::Accept).is_some()
                        })
                    else {
                        return glib::ControlFlow::Continue;
                    };
                    assert_eq!(dialog.text().as_deref(), Some("Move 1 item to Trash?"));
                    dialog.response(response);
                    glib::ControlFlow::Break
                });
                glib::MainContext::default().block_on(confirm_drop(&window, &actions, files));
                wait_for(|| jobs.is_idle());
                if response == gtk::ResponseType::Cancel {
                    assert!(jobs.snapshots().is_empty());
                    assert!(path.exists());
                } else {
                    let submitted = jobs.snapshots();
                    assert_eq!(submitted.len(), 1);
                    assert_eq!(submitted[0].operation, Operation::Trash);
                    assert_eq!(submitted[0].completed, 1);
                    assert!(!path.exists());
                }
            }
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn large_trash_selection_requires_current_confirmation() {
    crate::tests::in_private_trash_session(
        "trash_ui::tests::large_trash_selection_requires_current_confirmation",
        |home| {
            use std::fs;
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.LargeTrashTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let source = home.join("selection");
            fs::create_dir(&source).unwrap();
            let count = crate::undo::MAX_ITEMS + 2;
            for n in 0..count {
                fs::write(source.join(format!("entry-{n}")), b"keep").unwrap();
            }
            let directory = Directory::for_folder(&gio::File::for_path(&source));
            let jobs = Jobs::default();
            crate::show_browser(&app, directory.clone(), &jobs);
            let window = app.active_window().unwrap();
            let view = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
            let model = view.model().unwrap();
            wait_for(|| directory.is_ready() && model.n_items() == count as u32);
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                    .find(|d| d.is_visible())
            };
            for change in [false, true] {
                model.select_all();
                WidgetExt::activate_action(&window, "win.move-to-trash", None).unwrap();
                wait_for(|| dialog().is_some());
                let prompt = dialog().unwrap();
                assert!(
                    prompt
                        .secondary_text()
                        .unwrap()
                        .contains(&format!("last {}", crate::undo::MAX_ITEMS))
                );
                assert!(jobs.snapshots().is_empty());
                if change {
                    wait_for(|| {
                        prompt
                            .widget_for_response(gtk::ResponseType::Accept)
                            .is_some()
                    });
                    model.unselect_item(0);
                    prompt.response(gtk::ResponseType::Accept);
                    wait_for(|| dialog().is_some_and(|d| d != prompt));
                    dialog().unwrap().response(gtk::ResponseType::Close);
                } else {
                    prompt.response(gtk::ResponseType::Cancel);
                }
                wait_for(|| dialog().is_none());
                assert!(jobs.snapshots().is_empty());
                assert_eq!(fs::read_dir(&source).unwrap().count(), count);
            }

            model.select_all();
            WidgetExt::activate_action(&window, "win.move-to-trash", None).unwrap();
            wait_for(|| {
                dialog().is_some_and(|prompt| {
                    prompt
                        .widget_for_response(gtk::ResponseType::Accept)
                        .is_some()
                })
            });
            // A new inode at the same name is not part of the confirmed selection.
            let replacement = home.join("replacement");
            fs::write(&replacement, b"replacement").unwrap();
            fs::rename(replacement, source.join("entry-0")).unwrap();
            dialog().unwrap().response(gtk::ResponseType::Accept);
            wait_for(|| !jobs.snapshots().is_empty() && jobs.is_idle());
            let report = jobs.snapshots().pop().unwrap();
            assert_eq!(
                (report.completed, report.failed, report.undo_omitted),
                (count - 1, 1, 1)
            );
            assert_eq!(jobs.latest_undo().unwrap().len(), crate::undo::MAX_ITEMS);
            assert_eq!(fs::read_dir(&source).unwrap().count(), 1);
            assert_eq!(fs::read(source.join("entry-0")).unwrap(), b"replacement");
            window.close();
        },
    );
}
