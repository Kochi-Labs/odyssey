use super::*;
use std::{
    io,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

fn find<T: IsA<gtk::Widget>>(root: &gtk::Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
    if let Some(widget) = root.downcast_ref::<T>().filter(|widget| matches(widget)) {
        return Some(widget.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}
#[track_caller]
fn wait_for(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < end,
            "timed out waiting for operations panel"
        );
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) fn verify_panel(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    jobs: &Jobs,
    directory: &Directory,
) {
    let button: gtk::MenuButton = find(window.upcast_ref(), &|button: &gtk::MenuButton| {
        button.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    let initial = directory.file().unwrap();
    let destination = initial.path().unwrap();
    let (gate, wait) = mpsc::channel();
    let files: Vec<_> = ["copied", "fails", "blocked"].map(PathBuf::from).into();
    let id = jobs
        .enqueue_operation(
            Operation::CopyTo(destination.clone().into()),
            files,
            move |item, cancel, progress| match item.to_str().unwrap() {
                "copied" => Ok(()),
                "fails" => Err(io::Error::other("controlled failure")),
                _ => {
                    loop {
                        progress(50, 100);
                        match wait.recv_timeout(Duration::from_millis(20)) {
                            Ok(()) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(_) => return Err(io::ErrorKind::Interrupted.into()),
                        }
                    }
                    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
                    Err(io::ErrorKind::Interrupted.into())
                }
            },
        )
        .unwrap();
    wait_for(|| {
        jobs.snapshots()
            .iter()
            .any(|s| s.id == id && s.current_bytes == Some((50, 100)))
    });
    assert!(
        app.actions_for_accel("<Control>j")
            .iter()
            .any(|a| a == "win.operations")
    );
    gtk::prelude::WidgetExt::activate_action(window, "win.operations", None).unwrap();
    let popup = button.popover().unwrap();
    let matches_label = |text: &str| {
        find(popup.upcast_ref(), &|l: &gtk::Label| {
            l.text().contains(text)
        })
        .is_some()
    };
    wait_for(|| matches_label("1 of 3 copied") && matches_label("Current file"));
    let meter = find(popup.upcast_ref(), &|bar: &gtk::ProgressBar| {
        bar.is_mapped()
    })
    .unwrap();
    // Two paths were processed (one failed), the third is half copied.
    assert_eq!(meter.fraction(), 2.0 / 3.0);
    assert!(matches_label("In progress"));
    assert!(matches_label(&format!(
        "Copy to {}",
        glib::filename_display_name(&destination)
    )));
    button.popdown();
    wait_for(|| !popup.is_mapped());
    let other = initial.parent().unwrap_or_else(|| initial.child("other"));
    directory.open(&other);
    directory.open(&initial);
    gtk::prelude::WidgetExt::activate_action(window, "win.operations", None).unwrap();
    let action = |label: &str| {
        find(popup.upcast_ref(), &|b: &gtk::Button| {
            b.label().as_deref() == Some(label)
        })
    };
    wait_for(|| action("Cancel").is_some());
    let cancel = action("Cancel").unwrap();
    let title = find(popup.upcast_ref(), &|l: &gtk::Label| {
        l.text().starts_with("Copy to ")
    })
    .unwrap();
    let progress = find(popup.upcast_ref(), &|l: &gtk::Label| {
        l.text().contains("1 of 3 copied")
    })
    .unwrap();
    crate::accessibility::assert_action_context(&cancel, &title, &progress);
    for _ in 0..5 {
        if cancel.has_focus() {
            break;
        }
        popup.child_focus(gtk::DirectionType::TabForward);
    }
    assert!(
        cancel.has_focus(),
        "Tab must reach Cancel from the initial popover focus"
    );
    assert!(popup.child_focus(gtk::DirectionType::TabForward));
    assert!(action("View Errors").unwrap().has_focus());
    assert!(popup.child_focus(gtk::DirectionType::TabBackward));
    assert!(cancel.has_focus());
    assert!(cancel.activate());
    wait_for(|| {
        jobs.snapshots()
            .iter()
            .any(|s| s.id == id && s.phase == Phase::Cancelling)
    });
    gate.send(()).unwrap();
    wait_for(|| matches_label("Cancelled") && matches_label("1 failed"));
    assert_eq!(jobs.snapshots().len(), 1);
    assert_eq!(
        jobs.errors(id, 0, 10),
        vec![(PathBuf::from("fails"), "controlled failure".into())]
    );
    let errors = action("View Errors").unwrap();
    assert!(progress.text().contains("Cancelled"));
    assert!(matches_label("Needs attention"));
    assert!(action("View Errors").unwrap().is_mapped());
    crate::accessibility::assert_action_context(&errors, &title, &progress);
    crate::accessibility::assert_action_context(&action("Dismiss").unwrap(), &title, &progress);
    assert!(errors.activate());
    let error_dialog = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.title().as_deref() == Some("File operation errors"))
    };
    wait_for(|| error_dialog().is_some());
    let dialog = error_dialog().unwrap();
    assert!(
        find(dialog.upcast_ref(), &|l: &gtk::Label| l
            .text()
            .contains("fails — controlled failure"))
        .is_some()
    );
    dialog.close();
    if !popup.is_mapped() {
        button.popup();
    }
    wait_for(|| action("Dismiss").is_some());
    action("Dismiss").unwrap().emit_clicked();
    wait_for(|| jobs.snapshots().is_empty() && action("Dismiss").is_none());

    let (finish, wait) = mpsc::channel();
    jobs.enqueue_operation(
        Operation::Duplicate,
        [PathBuf::from("success")],
        move |_, _, progress| {
            progress(3, 4);
            wait.recv().map_err(io::Error::other)
        },
    )
    .unwrap();
    wait_for(|| action("Cancel").is_some() && matches_label("Current file"));
    let meter = find(popup.upcast_ref(), &|bar: &gtk::ProgressBar| {
        bar.is_mapped()
    })
    .unwrap();
    assert_eq!(meter.fraction(), 0.75);
    assert!(action("Cancel").unwrap().grab_focus());
    finish.send(()).unwrap();
    let completed = || {
        find(popup.upcast_ref(), &|e: &gtk::Expander| {
            e.label().as_deref() == Some("Completed (1)") && e.is_mapped()
        })
    };
    wait_for(|| completed().is_some());
    let completed = completed().unwrap();
    assert!(!completed.is_expanded());
    assert!(!meter.is_visible());
    assert!(
        completed.has_focus()
            || completed
                .root()
                .unwrap()
                .focus()
                .is_some_and(|f| f.is_ancestor(&completed))
    );
    completed.set_expanded(true);
    wait_for(|| action("Dismiss").is_some_and(|b| b.is_mapped()));
    assert!(matches_label("1 of 1 duplicated"));
    action("Dismiss").unwrap().emit_clicked();
    wait_for(|| jobs.snapshots().is_empty() && !completed.is_mapped());
    button.popdown();
    wait_for(|| !popup.is_mapped());
    verify_chooser(window, jobs, directory);
    verify_paste(window, jobs, directory);
}

/// Exercise GtkFileChooserNative's in-process GTK fallback on the test display.
fn verify_chooser(window: &gtk::ApplicationWindow, jobs: &Jobs, directory: &Directory) {
    use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt};

    let settings = gtk::Settings::default().unwrap();
    let recent = settings.is_gtk_recent_files_enabled();
    settings.set_gtk_recent_files_enabled(false);
    let folder = directory.file().unwrap().path().unwrap();
    let raw = OsStr::from_bytes(b"copy-\xff");
    let source = folder.join(raw);
    let target = folder.join("destination");
    fs::write(&source, b"chooser dispatch").unwrap();
    fs::create_dir(&target).unwrap();
    let view = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let model = view.model().unwrap();
    let find_row = || {
        let info = (0..model.n_items()).find_map(|p| {
            (directory.file_at(p)?.path()?.as_path() == source.as_path())
                .then(|| model.item(p)?.downcast::<gio::FileInfo>().ok())
                .flatten()
        })?;
        let label = find(view.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.text() == info.display_name()
        })?;
        label.compute_bounds(&view).filter(|r| r.width() > 0.)
    };
    let gesture = view
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|object| object.downcast::<gtk::GestureClick>().ok())
        .find(|click| click.button() == gtk::gdk::BUTTON_SECONDARY)
        .unwrap();
    let chooser = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::FileChooserDialog>().ok())
            .find(|d| d.is_mapped() && d.title().as_deref() == Some("Copy files to a folder"))
    };

    for accept in [false, true] {
        wait_for(|| find_row().is_some());
        let rect = find_row().unwrap();
        let x = f64::from(rect.x() + rect.width() / 2.);
        let y = f64::from(rect.y() + rect.height() / 2.);
        gesture.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
        let menu = find(view.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
        let item = find(menu.upcast_ref(), &|widget: &gtk::Widget| {
            widget.property::<gtk::AccessibleRole>("accessible-role")
                == gtk::AccessibleRole::MenuItem
                && find(widget, &|label: &gtk::Label| {
                    label.text() == "Copy Files To…"
                })
                .is_some()
        })
        .expect("file menu has Copy Files To…");
        assert!(item.activate());
        wait_for(|| chooser().is_some());
        let dialog = chooser().unwrap();
        // Insensitive regular files with raw Unix names should never reach
        // the native folder picker's accessibility cache.
        assert!(dialog.filter().is_some());
        wait_for(|| menu.parent().is_none());
        wait_for(|| {
            dialog
                .current_folder()
                .is_some_and(|f| f.equal(&gio::File::for_path(&folder)))
        });
        if accept {
            let destination = gio::File::for_path(&target);
            dialog.set_file(&destination).unwrap();
            wait_for(|| dialog.file().is_some_and(|f| f.equal(&destination)));
            // Changing the source selection after opening the chooser must not
            // alter the frozen input sent to the worker on submission.
            model.unselect_all();
            dialog.response(gtk::ResponseType::Accept);
        } else {
            dialog.response(gtk::ResponseType::Cancel);
        }
        wait_for(|| !dialog.is_mapped());
        if !accept {
            assert!(jobs.snapshots().is_empty());
            assert!(!target.join(raw).exists());
        }
    }
    wait_for(|| {
        jobs.snapshots()
            .first()
            .is_some_and(|s| s.phase == Phase::Finished)
    });
    let snapshots = jobs.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].completed, 1);
    assert_eq!(snapshots[0].failed, 0);
    assert_eq!(fs::read(target.join(raw)).unwrap(), b"chooser dispatch");
    jobs.dismiss(snapshots[0].id);
    let collision = jobs
        .enqueue_transfer(
            [source.clone()],
            target.clone(),
            crate::transfer::Action::Copy,
        )
        .unwrap();
    wait_for(|| {
        jobs.is_idle()
            && jobs
                .snapshots()
                .iter()
                .any(|j| j.id == collision && j.failed == 1)
    });
    gtk::prelude::WidgetExt::activate_action(window, "win.operations", None).unwrap();
    let retry = || {
        find(window.upcast_ref(), &|b: &gtk::Button| {
            b.is_mapped() && b.label().as_deref() == Some("Retry Failed")
        })
    };
    wait_for(|| retry().is_some());
    fs::remove_file(target.join(raw)).unwrap();
    retry().unwrap().emit_clicked();
    wait_for(|| jobs.is_idle() && jobs.snapshots().len() == 2);
    let attempts = jobs.snapshots();
    assert_eq!((attempts[0].failed, attempts[1].completed), (1, 1));
    assert_eq!(fs::read(target.join(raw)).unwrap(), b"chooser dispatch");
    for job in attempts {
        jobs.dismiss(job.id);
    }
    let operations = find(window.upcast_ref(), &|b: &gtk::MenuButton| {
        b.tooltip_text()
            .is_some_and(|title| title.starts_with("File Operations (Ctrl+J)"))
    })
    .unwrap();
    operations.popdown();
    wait_for(|| !operations.popover().unwrap().is_mapped());
    fs::remove_file(source).unwrap();
    fs::remove_file(target.join(raw)).unwrap();
    fs::remove_dir(target).unwrap();
    settings.set_gtk_recent_files_enabled(recent);
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn move_folder_chooser_keeps_original_sources() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::move_folder_chooser_keeps_original_sources",
        |home| {
            use std::fs;
            glib::set_application_name("Odyssey");
            gtk::init().unwrap();
            gtk::Settings::default()
                .unwrap()
                .set_gtk_recent_files_enabled(false);
            let app = gtk::Application::builder()
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let source = home.join("source");
            let destination = home.join("destination");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&destination).unwrap();
            fs::write(source.join("note"), b"original").unwrap();
            let jobs = Jobs::default();
            let directory = Directory::for_folder(&gio::File::for_path(home));
            let tabs = crate::show_browser(&app, directory.clone(), &jobs);
            let page = tabs.initial_page();
            let selection = directory.selection_model();
            wait_for(|| directory.is_ready() && page.list.is_mapped());
            let position = |name: &str| {
                directory
                    .find_child(std::path::Path::new(name))
                    .unwrap()
                    .1
                    .unwrap()
            };
            let chooser = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::FileChooserDialog>().ok())
                    .find(|d| {
                        d.is_mapped() && d.title().as_deref() == Some("Move files to a folder")
                    })
            };
            selection.select_item(position("source"), true);
            directory.set_read_only(true);
            assert!(!page.actions.is_action_enabled("move-files-to"));
            assert!(page.actions.is_action_enabled("copy-files-to"));
            directory.set_read_only(false);
            for accept in [false, true] {
                selection.select_item(position("source"), true);
                assert!(page.actions.is_action_enabled("move-files-to"));
                page.list
                    .activate_action("win.move-files-to", None)
                    .unwrap();
                wait_for(|| chooser().is_some());
                let dialog = chooser().unwrap();
                // Mapping precedes the initial asynchronous folder load. Wait
                // for it before cancel or set_file so it cannot reset the choice.
                wait_for(|| {
                    dialog
                        .current_folder()
                        .is_some_and(|f| f.equal(&gio::File::for_path(home)))
                });
                if accept {
                    let folder = gio::File::for_path(&destination);
                    dialog.set_file(&folder).unwrap();
                    wait_for(|| dialog.file().is_some_and(|f| f.equal(&folder)));
                    selection.select_item(position("destination"), true);
                    dialog.response(gtk::ResponseType::Accept);
                } else {
                    dialog.response(gtk::ResponseType::Cancel);
                }
                wait_for(|| !dialog.is_mapped());
                if !accept {
                    assert!(source.is_dir());
                    assert!(jobs.snapshots().is_empty());
                }
            }
            wait_for(|| jobs.is_idle() && jobs.snapshots().len() == 1);
            let job = jobs.snapshots().pop().unwrap();
            assert!(matches!(job.operation, Operation::MoveTo(_)));
            assert_eq!((job.completed, job.failed), (1, 0));
            assert!(!source.exists());
            assert_eq!(
                fs::read(destination.join("source/note")).unwrap(),
                b"original"
            );
            app.active_window().unwrap().close();
        },
    );
}

fn verify_paste(window: &gtk::ApplicationWindow, jobs: &Jobs, directory: &Directory) {
    use std::fs;
    let list = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let model = list.model().unwrap();
    let folder = directory.file().unwrap();
    let root = folder.path().unwrap();
    let dest = root.join("paste here");
    let source = root.join("copy me");
    let moved = dest.join("move me");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"copy").unwrap();
    fs::write(&moved, b"move").unwrap();
    let row = |path: &std::path::Path| {
        (0..model.n_items())
            .find(|&pos| directory.file_at(pos).and_then(|f| f.path()).as_deref() == Some(path))
    };
    let button = find(window.upcast_ref(), &|b: &gtk::MenuButton| {
        b.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    for (action, from, to) in [
        ("transfer.copy", &source, &dest),
        ("transfer.cut", &moved, &root),
    ] {
        wait_for(|| row(from).is_some());
        model.select_item(row(from).unwrap(), true);
        list.activate_action(action, None).unwrap();
        directory.open(&gio::File::for_path(to));
        list.activate_action("transfer.paste", None).unwrap();
        let result = to.join(from.file_name().unwrap());
        wait_for(|| jobs.is_idle() && row(&result).is_some());
        assert!(!button.popover().is_some_and(|p| p.is_mapped()));
        assert_eq!(from.exists(), action == "transfer.copy");
        assert_eq!(
            fs::read(&result).unwrap(),
            if action == "transfer.copy" {
                b"copy"
            } else {
                b"move"
            }
        );
        let snapshots = jobs.snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].completed, 1);
        jobs.dismiss(snapshots[0].id);
        fs::remove_file(result).unwrap();
    }
    fs::remove_file(source).unwrap();
    fs::remove_dir(dest).unwrap();
    wait_for(|| model.n_items() == 0);
}

#[test]
#[ignore = "requires a display and a private session bus"]
fn interrupted_local_record_is_reviewed_without_touching_either_path() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::interrupted_local_record_is_reviewed_without_touching_either_path",
        |home| {
            use crate::local_recovery::{Action, Journal, available};
            gtk::init().unwrap();
            let source = home.join("source");
            let target = home.join("target");
            std::fs::write(&source, b"first").unwrap();
            std::fs::write(&target, b"second").unwrap();
            let mut journal = Journal::new(true, 1);
            journal.begin(Action::Copy, &source, Some(&target));
            journal.outcome(true);
            assert!(!available());
            drop(journal);
            assert!(available());

            let button = recovery::button();
            let jobs = Jobs::default();
            let popover = panel(&jobs, &Rc::new(Cell::new(false)));
            button.set_popover(Some(&popover));
            let window = gtk::Window::builder()
                .child(&button)
                .default_width(540)
                .build();
            window.present();
            wait_for(|| {
                button
                    .tooltip_text()
                    .is_some_and(|s| s.contains("Review interrupted operations"))
            });
            button.popup();
            let settings = find(popover.upcast_ref(), &|button: &gtk::ToggleButton| {
                button.tooltip_text().as_deref() == Some("Operation settings")
            })
            .unwrap();
            assert!(!settings.is_active());
            settings.set_active(true);
            let toggle = find(popover.upcast_ref(), &|button: &gtk::CheckButton| {
                button.label().as_deref() == Some("Keep interruption records")
            })
            .unwrap();
            wait_for(|| toggle.is_sensitive());
            assert!(!toggle.is_active());
            toggle.set_active(true);
            wait_for(|| toggle.is_sensitive() && crate::local_recovery::enabled());
            let row = || {
                find(popover.upcast_ref(), &|e: &gtk::Expander| {
                    e.label_widget().is_some() && e.is_visible()
                })
            };
            wait_for(|| row().is_some());
            assert!(!available());
            button.popdown();
            wait_for(available);
            button.popup();
            settings.set_active(true);
            wait_for(|| row().is_some());
            let entry = row().unwrap();
            entry.set_expanded(true);
            assert!(
                find(entry.upcast_ref(), &|label: &gtk::Label| {
                    label.text().contains("Current item completed")
                        && label.text().contains("Remaining after this item  0")
                })
                .is_some()
            );
            let dismiss = find(entry.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Dismiss record")
            })
            .unwrap();
            wait_for(|| toggle.is_sensitive() && toggle.is_active());
            toggle.set_active(false);
            wait_for(|| toggle.is_sensitive() && !crate::local_recovery::enabled());
            dismiss.emit_clicked();
            wait_for(|| {
                button.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
                    && row().is_none()
            });
            button.popdown();
            window.close();
            assert!(!available());
            assert_eq!(std::fs::read(source).unwrap(), b"first");
            assert_eq!(std::fs::read(target).unwrap(), b"second");
        },
    );
}

#[test]
#[ignore = "requires a display and a private session bus"]
fn restart_button_queues_one_copy_only_on_explicit_click() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::restart_button_queues_one_copy_only_on_explicit_click",
        |_| {
            use crate::local_recovery::{Action, Journal, available};
            use std::fs::{self, File};
            gtk::init().unwrap();
            let fixture = tempfile::tempdir_in("/dev/shm").unwrap();
            let source = fixture.path().join("sample");
            let folder = fixture.path().join("dest");
            let target = folder.join("sample");
            fs::create_dir(&folder).unwrap();
            fs::write(&source, b"entire original").unwrap();
            let file = File::open(&source).unwrap();
            let mut journal = Journal::new(true, 1);
            journal.begin(Action::Copy, &source, Some(&target));
            let meta = file.metadata().unwrap();
            journal.allow_restart(&file, &meta, &File::open(&folder).unwrap());
            drop(journal);
            assert!(available());
            let jobs = Jobs::default();
            let button = recovery::button();
            let popover = panel(&jobs, &Rc::new(Cell::new(false)));
            button.set_popover(Some(&popover));
            let window = gtk::Window::builder()
                .child(&button)
                .default_width(540)
                .build();
            window.present();
            button.popup();
            let row = || {
                find(popover.upcast_ref(), &|e: &gtk::Expander| {
                    e.label_widget().is_some() && e.is_visible()
                })
            };
            wait_for(|| row().is_some());
            let entry = row().unwrap();
            entry.set_expanded(true);
            let restart = find(entry.upcast_ref(), &|button: &gtk::Button| {
                button.label().as_deref() == Some("Restart copy from beginning")
            });
            assert!(jobs.snapshots().is_empty());
            assert!(!target.exists());
            if meta.created().is_ok() {
                let restart = restart.unwrap();
                restart.emit_clicked();
                wait_for(|| jobs.is_idle() && jobs.snapshots().len() == 1);
                assert!(!restart.is_sensitive());
                assert_eq!(fs::read(&target).unwrap(), b"entire original");
            } else {
                assert!(restart.is_none());
            }
            button.popdown();
            wait_for(available);
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a display and a private session bus"]
fn cross_drive_review_defers_then_keeps_both() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::cross_drive_review_defers_then_keeps_both",
        |home| {
            use crate::local_recovery::{Action, Journal, available};
            use std::fs::{self, File};
            gtk::init().unwrap();
            let source = home.join("item");
            let folder = home.join("dest");
            let target = folder.join("item");
            fs::create_dir(&folder).unwrap();
            fs::write(&source, b"original").unwrap();
            fs::write(&target, b"copy").unwrap();
            let mut journal = Journal::new(true, 1);
            journal.begin(Action::Move, &source, Some(&target));
            let pending = journal
                .ready_to_publish(
                    &glib::uuid_string_random(),
                    &File::open(home).unwrap(),
                    &source.metadata().unwrap(),
                    &File::open(&folder).unwrap(),
                    &File::open(&target).unwrap(),
                )
                .unwrap()
                .unwrap();
            drop(pending);
            assert!(available());

            let button = recovery::button();
            let jobs = Jobs::default();
            let popup = panel(&jobs, &Rc::new(Cell::new(false)));
            button.set_popover(Some(&popup));
            let window = gtk::Window::builder()
                .child(&button)
                .default_width(540)
                .build();
            window.present();
            let action = |name: &str| {
                find(popup.upcast_ref(), &|b: &gtk::Button| {
                    b.label().as_deref() == Some(name)
                })
            };
            let row = || {
                find(popup.upcast_ref(), &|e: &gtk::Expander| {
                    e.label_widget().is_some() && e.is_visible()
                })
            };
            for later in [true, false] {
                button.popup();
                wait_for(|| row().is_some());
                row().unwrap().set_expanded(true);
                assert!(action("Finish Move").is_none());
                assert!(!action("Keep Both").unwrap().is_visible());
                if later {
                    action("Decide Later").unwrap().emit_clicked();
                    wait_for(|| !popup.is_mapped());
                    assert!(available());
                } else {
                    action("Check locations").unwrap().emit_clicked();
                    wait_for(|| action("Keep Both").is_some_and(|b| b.is_visible()));
                    let explanation = find(popup.upcast_ref(), &|l: &gtk::Label| {
                        l.text()
                            .starts_with("Publication may have been interrupted")
                    })
                    .unwrap();
                    let status = find(popup.upcast_ref(), &|l: &gtk::Label| {
                        l.text().starts_with("Both locations match")
                    })
                    .unwrap();
                    assert_eq!(
                        status.property::<gtk::AccessibleRole>("accessible-role"),
                        gtk::AccessibleRole::Status
                    );
                    for name in ["Check locations", "Keep Both"] {
                        crate::accessibility::assert_action_context(
                            &action(name).unwrap(),
                            &explanation,
                            &status,
                        );
                    }
                    action("Keep Both").unwrap().emit_clicked();
                    wait_for(|| !available() && row().is_none());
                }
            }
            assert!(jobs.snapshots().is_empty());
            assert_eq!(fs::read(source).unwrap(), b"original");
            assert_eq!(fs::read(target).unwrap(), b"copy");
            button.popdown();
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn history_lists_operations_and_only_persists_the_limit() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::history_lists_operations_and_only_persists_the_limit",
        |home| {
            gtk::init().unwrap();
            let jobs = Jobs::with_user_preferences();
            let window = gtk::Window::new();
            let holding = Rc::new(Cell::new(false));
            let button = gtk::MenuButton::new();
            let popup = panel(&jobs, &holding);
            button.set_popover(Some(&popup));
            window.set_child(Some(&button));
            window.present();
            for i in 0..3 {
                let source = home.join(format!("before-{i}"));
                std::fs::write(&source, []).unwrap();
                jobs.remember(
                    crate::undo::Batch::rename(source, home.join(format!("after-{i}"))).unwrap(),
                );
            }
            button.popup();
            wait_for(|| popup.is_mapped());
            find(popup.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("History…")
            })
            .unwrap()
            .emit_clicked();
            let review = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| {
                        d.is_visible() && d.title().as_deref() == Some("Undo and Redo History")
                    })
            };
            wait_for(|| review().is_some());
            let dialog = review().unwrap();
            let text = find(dialog.upcast_ref(), &|label: &gtk::Label| {
                label.text().contains("Undo · 3 available")
            })
            .unwrap()
            .text();
            assert!(text.contains("after-0") && text.contains("Redo · 0 available"));
            let spin = find(dialog.upcast_ref(), &|_: &gtk::SpinButton| true).unwrap();
            assert_eq!(spin.value_as_int(), 16);
            spin.set_value(2.);
            dialog.response(gtk::ResponseType::Apply);
            wait_for(|| jobs.history_review().limit == 2);
            assert!(!jobs.history_review().details.contains("after-0"));
            assert!(home.join("after-0").is_file());
            let reopened = Jobs::with_user_preferences().history_review();
            assert_eq!(reopened.limit, 2);
            assert!(reopened.details.contains("Undo · 0 available"));
            assert_eq!(
                std::fs::read(glib::user_config_dir().join("odyssey/undo-limit")).unwrap(),
                b"2"
            );
            window.close();
        },
    );
}

#[test]
fn operation_sections_keep_partial_work_visible() {
    let mut job = JobSnapshot {
        item_name: None,
        id: 1,
        operation: Operation::Trash,
        phase: Phase::Queued,
        cancelled: false,
        total: 2,
        completed: 0,
        failed: 0,
        skipped: 0,
        interrupted_copy: false,
        undo_omitted: 0,
        recovery_unavailable: false,
        current_bytes: None,
        archive_progress: None,
        retry_archive: false,
    };
    assert_eq!(Group::of(&job), Group::Waiting);
    assert_eq!(meter_fraction(&job), None);
    job.phase = Phase::Running;
    job.completed = 1;
    assert_eq!(Group::of(&job), Group::Active);
    assert_eq!(meter_fraction(&job), Some(0.5));
    job.current_bytes = Some((12, 16));
    assert_eq!(meter_fraction(&job), Some(0.5));
    job.current_bytes = Some((16, 16));
    assert_eq!(meter_fraction(&job), Some(0.5));
    job.current_bytes = Some((12, 0));
    assert_eq!(meter_fraction(&job), Some(0.5));
    job.phase = Phase::Finished;
    assert_eq!(meter_fraction(&job), None);
    assert_eq!(Group::of(&job), Group::Attention);
    job.completed = 2;
    assert_eq!(Group::of(&job), Group::Completed);
    job.undo_omitted = 1;
    assert_eq!(Group::of(&job), Group::Attention);
    job.undo_omitted = 0;
    job.recovery_unavailable = true;
    assert_eq!(Group::of(&job), Group::Attention);
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn history_shortcuts_follow_focus_into_operations() {
    crate::tests::in_private_trash_session(
        "job_ui::tests::history_shortcuts_follow_focus_into_operations",
        |home| {
            use gtk::gdk;
            gtk::init().unwrap();
            let jobs = Jobs::default();
            let popup = panel(&jobs, &Rc::new(Cell::new(false)));
            let button = gtk::MenuButton::new();
            button.set_popover(Some(&popup));
            let window = gtk::Window::builder().child(&button).build();
            window.present();
            let keys = popup
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
                .find(|k| k.name().as_deref() == Some("odyssey-history"))
                .unwrap();
            let before = home.join("original");
            let after = home.join("renamed");
            std::fs::write(&before, b"original data").unwrap();
            let source = crate::undo::RenameSource::read(before.clone()).unwrap();
            jobs.enqueue_renames(std::iter::once((source, after.clone())))
                .unwrap();
            wait_for(|| jobs.is_idle());
            for redo in [false, true] {
                button.popup();
                wait_for(|| {
                    // Successful rows start collapsed in the Completed section.
                    // The shortcut must work with focus inside the panel.
                    gtk::prelude::RootExt::focus(&window)
                        .is_some_and(|focus| focus.is_mapped() && focus.is_ancestor(&popup))
                });
                let (key, modifiers, title) = if redo {
                    (
                        gdk::Key::Z,
                        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
                        "Redo Rename",
                    )
                } else {
                    (gdk::Key::z, gdk::ModifierType::CONTROL_MASK, "Undo Rename")
                };
                assert!(keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers]));
                wait_for(|| !popup.is_mapped());
                let review = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some(title))
                    .unwrap();
                // The keyboard shortcut only requests a review.
                assert_eq!(before.exists(), redo);
                assert_eq!(after.exists(), !redo);
                review.response(gtk::ResponseType::Accept);
                wait_for(|| jobs.is_idle());
                assert_eq!(before.exists(), !redo);
                assert_eq!(after.exists(), redo);
            }
            assert_eq!(std::fs::read(after).unwrap(), b"original data");
            window.close();
        },
    );
}
