use super::*;
use crate::trash_ui::tests::{find, wait_for};

#[test]
fn arc_starts_at_source_and_ends_at_target_even_after_dropped_frames() {
    let a = Point::new(700., 480.);
    let b = Point::new(30., 280.);
    let (from, scale, opacity) = pose(a, b, -STAGGER_US);
    assert_eq!((from.x(), from.y(), scale, opacity), (700., 480., 1., 1.));
    let (mid, _, _) = pose(a, b, FLIGHT_US / 2);
    assert_eq!((mid.x(), mid.y()), (365., 300.));
    let (to, scale, opacity) = pose(a, b, FLIGHT_US * 10);
    assert_eq!((to.x(), to.y(), opacity), (30., 280., 0.));
    assert!((scale - 0.15).abs() < 0.001);
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn scrolled_selection_skips_partial_and_stale_jobs() {
    crate::tests::in_private_trash_session(
        "trash_ui::motion::tests::scrolled_selection_skips_partial_and_stale_jobs",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.MotionResults")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("sample");
            std::fs::create_dir(&folder).unwrap();
            for i in 0..500 {
                std::fs::write(folder.join(format!("{i:04}.txt")), []).unwrap();
            }
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            let jobs = Jobs::default();
            let page = crate::show_browser(&app, dir.clone(), &jobs).initial_page();
            let window = app.active_window().unwrap();
            let overlay = window.child().and_downcast::<gtk::Overlay>().unwrap();
            window.settings().set_gtk_enable_animations(true);
            wait_for(|| {
                dir.n_items() == 500
                    && page.toolbar.is_mapped()
                    && app.action_state("animate-trash") == Some(true.to_variant())
            });
            let target = find(window.upcast_ref(), &|icon: &gtk::Image| {
                icon.is_mapped()
                    && icon
                        .icon_name()
                        .is_some_and(|n| n.starts_with("user-trash"))
            })
            .unwrap();
            let source = Source::new(
                &page.view,
                &page.rows,
                &page.toolbar,
                target.upcast_ref::<gtk::Widget>().downgrade(),
            );
            let capture = || {
                source
                    .capture(&page.list, &dir, &page.list.model().unwrap().selection())
                    .unwrap()
            };
            for mode in ["icons", "details"] {
                page.actions
                    .activate_action("view", Some(&mode.to_variant()));
                let view = page.file_widget();
                let scroll = view
                    .ancestor(gtk::ScrolledWindow::static_type())
                    .and_downcast::<gtk::ScrolledWindow>()
                    .unwrap();
                let adj = scroll.vadjustment();
                wait_for(|| view.is_mapped() && view.width() > 0 && adj.upper() > adj.page_size());
                adj.set_value(adj.upper() * 0.6);
                let positions = || {
                    let mut visible = Vec::new();
                    let rows = page.view.file_rows(&page.rows);
                    // Sample a visible column after the scroll has been allocated.
                    for y in (20..view.height()).step_by(18) {
                        if let Some(hit) = view.pick(70., f64::from(y), gtk::PickFlags::DEFAULT)
                            && let Some((pos, _)) = rows.row_at(&hit)
                            && pos > 100
                            && visible.last() != Some(&pos)
                        {
                            visible.push(pos);
                        }
                    }
                    visible
                };
                wait_for(|| positions().len() >= 3);
                let visible = positions();
                for pos in &visible[1..visible.len() - 1] {
                    page.list.model().unwrap().select_item(*pos, true);
                    assert_eq!(capture().icons.len(), 1);
                }
            }
            let id = jobs
                .enqueue_operation(
                    crate::jobs::Operation::Trash,
                    [folder.join("a"), folder.join("b")],
                    |path, _, _| {
                        if path.ends_with("a") {
                            Ok(())
                        } else {
                            Err(std::io::ErrorKind::PermissionDenied.into())
                        }
                    },
                )
                .unwrap();
            let assert_skipped = |id| {
                capture().observe(&jobs, id);
                let pending = overlay.last_child().and_downcast::<Layer>().unwrap();
                let shown = Rc::new(Cell::new(false));
                let flag = shown.clone();
                pending.connect_map(move |_| flag.set(true));
                wait_for(|| pending.parent().is_none());
                assert!(!shown.get());
            };
            assert_skipped(id);
            assert_skipped(JobId::MAX);

            // A queued cancellation must ignore the eventual success of the
            // preceding job, even when the notifications are coalesced.
            let (release, gate) = std::sync::mpsc::channel();
            let prior = jobs
                .enqueue_operation(
                    crate::jobs::Operation::Trash,
                    [folder.join("prior")],
                    move |_, _, _| {
                        gate.recv_timeout(Duration::from_secs(5)).unwrap();
                        Ok(())
                    },
                )
                .unwrap();
            let cancelled = jobs
                .enqueue_operation(
                    crate::jobs::Operation::Trash,
                    [folder.join("cancelled")],
                    |_, _, _| panic!("cancelled item ran"),
                )
                .unwrap();
            jobs.cancel(cancelled);
            release.send(()).unwrap();
            assert_skipped(cancelled);
            wait_for(|| jobs.is_idle());
            jobs.dismiss(prior);
            assert_skipped(prior);
            let id = jobs
                .enqueue_operation(
                    crate::jobs::Operation::Trash,
                    [folder.join("c")],
                    |_, _, _| Ok(()),
                )
                .unwrap();
            capture().observe(&jobs, id);
            let superseded = overlay.last_child().and_downcast::<Layer>().unwrap();
            capture().observe(&jobs, id);
            assert!(superseded.parent().is_none());
            let pending = overlay.last_child().and_downcast::<Layer>().unwrap();
            dir.open(&gio::File::for_path(home));
            assert!(pending.parent().is_none() && pending.imp().wait.take().is_none());
            wait_for(|| jobs.is_idle());
            window.close();
        },
    );
}

#[test]
#[ignore = "requires GTK, private D-Bus and GVfs Trash"]
fn flight_tracks_real_selection_and_respects_motion_settings() {
    crate::tests::in_private_trash_session(
        "trash_ui::motion::tests::flight_tracks_real_selection_and_respects_motion_settings",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.MotionTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let source = home.join("samples");
            std::fs::create_dir(&source).unwrap();
            for i in 0..10 {
                std::fs::write(source.join(format!("{i}.txt")), b"test").unwrap();
            }
            let dir = Directory::for_folder(&gio::File::for_path(&source));
            let jobs = Jobs::default();
            let page = crate::show_browser(&app, dir.clone(), &jobs).initial_page();
            let window = app.active_window().unwrap();
            let overlay = window.child().and_downcast::<gtk::Overlay>().unwrap();
            let layer = || overlay.last_child().and_downcast::<Layer>();
            let settings = window.settings();
            settings.set_gtk_enable_animations(true);
            wait_for(|| {
                page.toolbar.is_mapped()
                    && dir.is_ready()
                    && dir.n_items() == 10
                    && app.action_state("animate-trash") == Some(true.to_variant())
            });
            let model = page.list.model().unwrap();
            let set_view = |mode: &str| {
                page.actions
                    .activate_action("view", Some(&mode.to_variant()));
                wait_for(|| {
                    page.file_widget().is::<gtk::GridView>() == (mode == "icons")
                        && find(page.file_widget(), &|icon: &gtk::Image| {
                            icon.is_mapped()
                                && icon.width() > 0
                                && icon.has_css_class("odyssey-file-icon")
                        })
                        .is_some()
                });
            };
            let toggle = || app.activate_action("animate-trash", None);
            let submit = || page.actions.activate_action("move-to-trash", None);
            let close_ops = || {
                let button = find(window.upcast_ref(), &|w: &gtk::MenuButton| {
                    w.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
                })
                .unwrap();
                button.popdown();
            };
            set_view("icons");
            model.select_all();
            submit();
            // Even small batches verify file identities asynchronously before enqueue.
            wait_for(|| layer().is_some());
            let batch = layer().expect("visible selected icons");
            assert!(!batch.is_visible());
            assert_eq!(batch.imp().icons.get().unwrap().len(), LIMIT);
            assert!(!batch.can_target() && !batch.is_focusable());
            wait_for(|| batch.is_mapped() && batch.imp().elapsed.get() > 0);
            assert!(jobs.is_idle());
            let snapshot = gtk::Snapshot::new();
            batch.imp().snapshot(&snapshot);
            assert!(
                snapshot.to_node().is_some(),
                "the copies must draw after recycling"
            );
            toggle();
            assert!(layer().is_none());
            close_ops();
            wait_for(|| dir.n_items() == 0);
            for i in 0..5 {
                std::fs::write(source.join(format!("next{i}.txt")), b"new").unwrap();
            }
            wait_for(|| dir.n_items() == 5);
            set_view("details");
            for left in (1..=4).rev() {
                if left == 3 {
                    toggle();
                    settings.set_gtk_enable_animations(false);
                }
                if left == 2 {
                    settings.set_gtk_enable_animations(true);
                    page.places.set_active(false);
                }
                if left == 1 {
                    page.places.set_active(true);
                    wait_for(|| {
                        find(window.upcast_ref(), &|icon: &gtk::Image| {
                            icon.is_mapped()
                                && icon
                                    .icon_name()
                                    .is_some_and(|n| n.starts_with("user-trash"))
                                && icon.width() > 0
                        })
                        .is_some()
                    });
                }
                model.select_item(0, true);
                submit();
                if left == 1 {
                    wait_for(|| layer().is_some());
                    let one = layer().expect("list view source");
                    wait_for(|| one.is_mapped());
                    assert_eq!(one.imp().icons.get().unwrap().len(), 1);
                } else {
                    assert!(layer().is_none());
                }
                wait_for(|| jobs.is_idle() && dir.n_items() == left && layer().is_none());
                close_ops();
            }
            window.close();
        },
    );
}

#[test]
#[ignore = "requires GTK, private D-Bus and GVfs Trash"]
fn ctrl_z_returns_only_restored_icons_to_their_live_rows() {
    crate::tests::in_private_trash_session(
        "trash_ui::motion::tests::ctrl_z_returns_only_restored_icons_to_their_live_rows",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ReturnFlight")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("files");
            std::fs::create_dir(&folder).unwrap();
            for name in ["a", "b", "c", "d", "e"] {
                std::fs::write(folder.join(name), name).unwrap();
            }
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            let jobs = Jobs::default();
            let page = crate::show_browser(&app, dir.clone(), &jobs).initial_page();
            let window = app.active_window().unwrap();
            let overlay = window.child().and_downcast::<gtk::Overlay>().unwrap();
            let layer = || overlay.last_child().and_downcast::<Layer>();
            window.settings().set_gtk_enable_animations(true);
            wait_for(|| page.toolbar.is_mapped() && dir.n_items() == 5);
            let keys = window
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
                .find(|k| k.name().as_deref() == Some("odyssey-history"))
                .unwrap();
            let close_ops = || {
                find(window.upcast_ref(), &|w: &gtk::MenuButton| {
                    w.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
                })
                .unwrap()
                .popdown();
                page.focus_files();
            };
            let undo = || {
                close_ops();
                assert!(keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&gdk::Key::z, &0u32, &gdk::ModifierType::CONTROL_MASK]
                ));
                let dialog = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.widget_name() == "odyssey-history-review")
                    .unwrap();
                assert!(layer().is_none());
                dialog.response(gtk::ResponseType::Accept);
            };
            let model = page.list.model().unwrap();
            for mode in ["details", "icons"] {
                page.actions
                    .activate_action("view", Some(&mode.to_variant()));
                wait_for(|| page.file_widget().is_mapped() && page.file_widget().width() > 0);
                model.select_item(1, true);
                model.select_item(3, false);
                page.actions.activate_action("move-to-trash", None);
                wait_for(|| dir.n_items() == 3 && jobs.is_idle());
                assert!(!folder.join("b").exists() && !folder.join("d").exists());
                model.select_item(0, true);
                undo();
                let flight = layer().expect("observe accepted Trash undo");
                assert!(flight.imp().reverse.get());
                assert!(!flight.is_visible());
                wait_for(|| flight.imp().elapsed.get() > 0 || flight.parent().is_none());
                assert!(flight.is_mapped() && jobs.is_idle());
                assert_eq!(dir.n_items(), 5);
                let icons = flight.imp().icons.get().unwrap();
                assert_eq!(icons.len(), 2);
                let mut matched = 0;
                page.view.file_rows(&page.rows).matching_icons(
                    |item| matches!(item.position(), 1 | 3),
                    |pos, icon| {
                        let actual = center(icon.upcast_ref(), &overlay).unwrap();
                        let expected = icons[(pos / 2) as usize].center;
                        assert_eq!((actual.x(), actual.y()), (expected.x(), expected.y()));
                        matched += 1;
                    },
                );
                assert_eq!(matched, 2);
                if mode == "details" {
                    dir.set_filter_text("a");
                    assert!(layer().is_none());
                    assert!(folder.join("b").exists());
                    dir.set_filter_text("");
                    wait_for(|| dir.n_items() == 5);
                }
                wait_for(|| layer().is_none());
                close_ops();
            }
            model.select_item(1, true);
            page.actions.activate_action("move-to-trash", None);
            wait_for(|| dir.n_items() == 4 && jobs.is_idle());
            let b = folder.join("b");
            std::fs::write(&b, "replacement").unwrap();
            wait_for(|| dir.n_items() == 5);
            undo();
            let failed = layer().unwrap();
            wait_for(|| layer().is_none() && jobs.is_idle());
            assert!(failed.imp().icons.get().is_none());
            assert_eq!(std::fs::read(&b).unwrap(), b"replacement");
            std::fs::rename(&b, folder.join("other")).unwrap();
            app.activate_action("animate-trash", None);
            undo();
            assert!(layer().is_none());
            wait_for(|| jobs.is_idle() && dir.n_items() == 6);
            assert_eq!(std::fs::read(b).unwrap(), b"b");
            window.close();
        },
    );
}
