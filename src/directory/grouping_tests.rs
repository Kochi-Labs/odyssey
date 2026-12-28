// Exercise the user-facing actions with an isolated settings directory.
use super::*;
use crate::tests::{find, in_private_trash_session, wait_for};
use std::{fs, time::Instant};

fn app() -> gtk::Application {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.GroupTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    app
}

fn heading(list: &impl IsA<gtk::Widget>, text: &str) -> bool {
    find(list.upcast_ref(), &|label: &gtk::Label| {
        label.is_mapped()
            && label.property::<gtk::AccessibleRole>("accessible-role")
                == gtk::AccessibleRole::Heading
            && label.text() == text
    })
    .is_some()
}

// Drag preparation and folder drop resolution share the same row lookup.
fn check_heading_hits(list: &gtk::Widget, model: &gtk::SelectionModel) {
    assert!(list.property::<bool>("enable-rubberband"));
    let drag = list
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .find_map(|c| c.downcast::<gtk::DragSource>().ok())
        .unwrap();
    let click = list
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
        .find(|c| c.button() == gtk::gdk::BUTTON_SECONDARY)
        .unwrap();
    for (text, file) in [("Folders", false), ("folder.jpg", true)] {
        let label = find(list, &|l: &gtk::Label| l.is_mapped() && l.text() == text).unwrap();
        wait_for(|| label.width() > 0 && label.height() > 0);
        let (left, top) = label.layout_offsets();
        let (width, height) = label.layout().pixel_size();
        let point = |x: i32| {
            label
                .compute_point(
                    list,
                    &gtk::graphene::Point::new(x as f32, (top + height / 2) as f32),
                )
                .unwrap()
        };
        if file && label.width() > left + width + 12 {
            // Empty space in a full-width name column must remain available
            // for marquee selection without changing the previous selection.
            let blank = point(left + width + 8);
            let before = model.selection();
            let offer = drag.emit_by_name::<Option<gtk::gdk::ContentProvider>>(
                "prepare",
                &[&f64::from(blank.x()), &f64::from(blank.y())],
            );
            assert!(offer.is_none());
            assert!(before.equals(&model.selection()));
        }
        let center = point(left + width / 2);
        let x = f64::from(center.x());
        let y = f64::from(center.y());
        let offer = || drag.emit_by_name::<Option<gtk::gdk::ContentProvider>>("prepare", &[&x, &y]);
        let before = model.selection();
        assert!(offer().is_none(), "{text} must not drag another selection");
        assert!(before.equals(&model.selection()));
        if file {
            // Starting on a selected filename transfers the whole group.
            model.select_range(0, 2, true);
            assert!(offer().is_some());
            assert_eq!(model.selection().size(), 2);
            model.select_item(0, true);
        }
        click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
        assert_eq!(model.is_selected(0), file);
        let popup = find(list, &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
        assert_eq!(
            find(popup.upcast_ref(), &|l: &gtk::Label| l.text() == "Rename…").is_some(),
            file
        );
        popup.popdown();
        wait_for(|| popup.parent().is_none());
    }
}

fn names(model: &Directory) -> Vec<PathBuf> {
    (0..model.n_items())
        .map(|i| model.file_at(i).unwrap().basename().unwrap())
        .collect()
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn grouping_preserves_file_actions_and_folder_choices() {
    in_private_trash_session(
        "directory::grouping_tests::grouping_preserves_file_actions_and_folder_choices",
        |home| {
            let app = app();
            let folder = home.join("current");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(folder.join("folder.jpg")).unwrap();
            for name in [
                ".env",
                "cover.png",
                "cover.JPG",
                "notes",
                "other.jpg",
                "a.tar.png",
            ] {
                fs::write(folder.join(name), []).unwrap();
            }
            let current = gio::File::for_path(&folder);
            let directory = Directory::for_folder(&current);
            let page = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default())
                .initial_page();
            let list = &page.list;
            let model = list.model().unwrap();
            let group = |mode: &str| {
                list.activate_action("win.group-by", Some(&mode.to_variant()))
                    .unwrap()
            };
            wait_for(|| model.n_items() == 6 && list.is_mapped());
            model.select_item(1, true);
            group("extension");
            wait_for(|| heading(list, "JPG") && heading(list, "PNG"));
            assert_eq!(
                names(&directory),
                [
                    "folder.jpg",
                    "cover.JPG",
                    "other.jpg",
                    "a.tar.png",
                    "cover.png",
                    "notes"
                ]
                .map(PathBuf::from)
            );
            assert!(model.is_selected(3));
            assert_eq!(
                directory.find_child(Path::new("a.tar.png")),
                Some((false, Some(3)))
            );
            assert!(heading(list, "Folders") && heading(list, "No extension"));
            check_heading_hits(list.upcast_ref(), &model);
            // Down crosses the JPG/PNG heading in a single keyboard step.
            let mut row = find(list.upcast_ref(), &|l: &gtk::Label| {
                l.is_mapped() && l.text() == "other.jpg"
            })
            .unwrap()
            .upcast::<gtk::Widget>();
            while row.parent().as_ref() != Some(list.upcast_ref()) {
                row = row.parent().unwrap();
            }
            assert!(row.grab_focus());
            assert!(list.child_focus(gtk::DirectionType::Down));
            assert!(
                find(&list.focus_child().unwrap(), &|l: &gtk::Label| l.text()
                    == "a.tar.png")
                .is_some()
            );
            model.select_range(2, 2, true);
            assert!(
                list.observe_controllers()
                    .iter::<glib::Object>()
                    .flatten()
                    .filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok())
                    .filter(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
                    .any(|keys| keys.emit_by_name::<bool>(
                        "key-pressed",
                        &[
                            &gtk::gdk::Key::Menu,
                            &0u32,
                            &gtk::gdk::ModifierType::empty()
                        ]
                    ))
            );
            let menu = find(list.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
            let item = find(menu.upcast_ref(), &|w: &gtk::Widget| {
                w.property::<gtk::AccessibleRole>("accessible-role")
                    == gtk::AccessibleRole::MenuItem
                    && find(w, &|l: &gtk::Label| l.text() == "Copy Paths").is_some()
            })
            .unwrap();
            assert!(item.activate());
            wait_for(|| menu.parent().is_none());
            let copied = glib::MainContext::default()
                .block_on(list.clipboard().read_text_future())
                .unwrap()
                .unwrap();
            assert_eq!(
                copied,
                format!(
                    "{}/other.jpg\n{}/a.tar.png",
                    folder.display(),
                    folder.display()
                )
            );

            let files: Vec<_> = directory
                .selected_paths(&model.selection())
                .unwrap()
                .collect();
            assert_eq!(files, [folder.join("other.jpg"), folder.join("a.tar.png")]);
            list.activate_action("win.view", Some(&"icons".to_variant()))
                .unwrap();
            wait_for(|| heading(&page.content, "PNG") && !list.is_mapped());
            check_heading_hits(page.file_widget(), &model);
            list.activate_action("win.view", Some(&"details".to_variant()))
                .unwrap();
            wait_for(|| heading(list, "PNG"));
            list.activate_action("list.select-all", None).unwrap();
            assert_eq!(model.selection().size(), 6);
            directory.show_hidden(true);
            assert_eq!(names(&directory)[5], Path::new(".env"));
            directory.set_filter(
                "jpg",
                crate::directory::SearchOptions {
                    mode: crate::directory::NameMode::Extension,
                    kind: crate::directory::ItemKind::Files,
                    ..Default::default()
                },
            );
            assert_eq!(
                names(&directory),
                [Path::new("cover.JPG"), Path::new("other.jpg")]
            );
            assert_eq!(model.selection().size(), 2);
            wait_for(|| heading(list, "JPG") && !heading(list, "PNG"));
            directory.set_filter_text("cover");
            assert_eq!(model.n_items(), 2);
            wait_for(|| heading(list, "JPG") && heading(list, "PNG"));
            directory.set_filter_text("");
            directory.show_hidden(false);
            directory.sort_by(SortKey::Name);
            wait_for(|| names(&directory)[1] == Path::new("other.jpg"));
            group("related");
            wait_for(|| heading(list, "cover") && heading(list, "Other files"));
            assert_eq!(
                names(&directory),
                [
                    "folder.jpg",
                    "cover.png",
                    "cover.JPG",
                    "other.jpg",
                    "notes",
                    "a.tar.png"
                ]
                .map(PathBuf::from)
            );
            group("kind");
            wait_for(|| heading(list, "Images") && heading(list, "Unknown"));
            directory.open(&gio::File::for_path(home));
            wait_for(|| directory.n_items() == 1);
            group("extension");
            directory.open(&current);
            wait_for(|| heading(list, "Images") && !heading(list, "JPG"));
            group("none");
            wait_for(|| !heading(list, "Images") && names(&directory)[1] == Path::new("other.jpg"));
            directory.open(&gio::File::for_path(home));
            wait_for(|| heading(list, "Folders"));
            directory.open(&current);
            wait_for(|| directory.n_items() == 6 && !heading(list, "Folders"));
            assert_eq!(
                names(&directory),
                [
                    "folder.jpg",
                    "other.jpg",
                    "notes",
                    "cover.png",
                    "cover.JPG",
                    "a.tar.png"
                ]
                .map(PathBuf::from)
            );
        },
    );
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn grouping_local_month_boundaries_and_external_edits() {
    in_private_trash_session(
        "directory::grouping_tests::grouping_local_month_boundaries_and_external_edits",
        |home| {
            let app = app();
            let set_date = |name: &str, year, month, day, hour| {
                let date = glib::DateTime::from_local(year, month, day, hour, 0, 0.).unwrap();
                let file = fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(home.join(name))
                    .unwrap();
                file.set_modified(
                    std::time::UNIX_EPOCH + Duration::from_secs(date.to_unix() as u64),
                )
                .unwrap();
            };
            set_date("a", 2025, 12, 31, 23);
            set_date("c", 2026, 1, 1, 0);
            set_date("b", 2026, 12, 31, 23);
            let directory = Directory::for_folder(&gio::File::for_path(home));
            let page = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default())
                .initial_page();
            let list = &page.list;
            wait_for(|| directory.n_items() == 3);
            list.model().unwrap().select_item(0, true);
            list.activate_action("win.group-by", Some(&"month".to_variant()))
                .unwrap();
            wait_for(|| {
                heading(list, "December 2026")
                    && heading(list, "January 2026")
                    && heading(list, "December 2025")
            });
            assert_eq!(names(&directory), ["b", "c", "a"].map(PathBuf::from));
            assert!(list.model().unwrap().is_selected(2));
            set_date("a", 2026, 12, 1, 0);
            wait_for(|| !heading(list, "December 2025") && names(&directory)[0] == Path::new("a"));
            assert!(list.model().unwrap().is_selected(0));
            list.activate_action("win.group-by", Some(&"date".to_variant()))
                .unwrap();
            wait_for(|| heading(list, "31 December 2026"));
            assert_eq!(names(&directory), ["b", "a", "c"].map(PathBuf::from));
        },
    );
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn grouping_100000_rows() {
    in_private_trash_session("directory::grouping_tests::grouping_100000_rows", |home| {
        let app = app();
        // None of these paths exists. Filename-based choices must use the
        // current snapshot. Date grouping must handle unavailable metadata.
        let directory: Directory = glib::Object::new();
        directory
            .imp()
            .file
            .replace(Some(gio::File::for_path(home)));
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        let entries = (0..100_000)
            .map(|i| {
                let name = format!("file-{i:05}.{}", if i % 2 == 0 { "png" } else { "jpg" });
                info.set_name(&name);
                info.set_display_name(&name);
                Entry::from_info(&info)
            })
            .collect();
        directory.publish(
            directory.rows_for(Snapshot::names(entries)),
            &HashSet::new(),
        );
        directory.imp().ready.set(true);
        let page = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default())
            .initial_page();
        let list = &page.list;
        let model = list.model().unwrap();
        wait_for(|| model.n_items() == 100_000 && list.is_mapped());
        model.select_item(0, true);
        let switch = |choice: &str| {
            let now = Instant::now();
            list.activate_action("win.group-by", Some(&choice.to_variant()))
                .unwrap();
            wait_for(|| directory.imp().scan.borrow().is_none());
            eprintln!("100,000 rows to {choice} in {:?}", now.elapsed());
            assert_eq!(model.n_items(), 100_000);
        };
        switch("extension");
        assert!(model.is_selected(50_000));
        assert_eq!(
            directory.file_at(0).unwrap().basename().unwrap(),
            Path::new("file-00001.jpg")
        );
        switch("none");
        assert!(model.is_selected(0));
        model.select_all();
        switch("extension");
        assert_eq!(model.selection().size(), 100_000);
        model.unselect_all();
        switch("month");
        wait_for(|| heading(list, "Unknown"));
        assert!(directory.imp().objects.borrow().len() < 1000);
    });
}

#[test]
fn grouping_filename_choices_skip_timestamp_reads() {
    use crate::scan::SORT_QUERIES;
    let root = tempfile::tempdir().unwrap();
    let folder = gio::File::for_path(root.path());
    for file in ["cover.jpg", "cover.PNG", "notes"] {
        fs::write(root.path().join(file), []).unwrap();
    }
    let cancel = gio::Cancellable::new();
    let order = SortOrder::default();
    SORT_QUERIES.set(0);
    let (entries, values) = scan_sorted(&folder, order, &cancel).unwrap();
    let group =
        |choice| Groups::build(choice, &folder, &entries, order, &values, None, &cancel).unwrap();
    assert!(group(GroupBy::None).is_none());
    for mode in [GroupBy::Kind, GroupBy::Extension, GroupBy::Related] {
        assert!(group(mode).is_some());
    }
    assert_eq!(SORT_QUERIES.get(), 0);
    let groups = group(GroupBy::Month);
    assert_eq!(SORT_QUERIES.get(), 3);

    // An ordinary edit should require only the modified file's timestamp.
    let previous = Snapshot {
        entries,
        order,
        values,
        groups,
    };
    fs::File::open(root.path().join("notes"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let mut changes = Changes::default();
    changes.record(
        &folder,
        &folder.child("notes"),
        None,
        gio::FileMonitorEvent::AttributeChanged,
        SortKey::Modified,
    );
    let (entries, values) = reconcile(
        &folder,
        Some(root.path()),
        &previous,
        &changes.names,
        &changes,
        &cancel,
    )
    .unwrap()
    .unwrap();
    SORT_QUERIES.set(0);
    let groups = Groups::build(
        GroupBy::Month,
        &folder,
        &entries,
        order,
        &values,
        Some((&previous, &changes.names)),
        &cancel,
    )
    .unwrap()
    .unwrap();
    assert_eq!(SORT_QUERIES.get(), 1);
    let visible = groups.visible(3, |_| true);
    assert!(visible.heading(0).is_some());
    assert!(visible.heading(1).is_none());
    let heading = visible.heading(2).unwrap();
    assert!(heading.ends_with("1970") || heading.ends_with("1969"));

    let modified = order.activate(SortKey::Modified);
    let (entries, values) = scan_sorted(&folder, modified, &cancel).unwrap();
    SORT_QUERIES.set(0);
    Groups::build(
        GroupBy::Date,
        &folder,
        &entries,
        modified,
        &values,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(SORT_QUERIES.get(), 0);
}

#[test]
fn grouping_casefold_and_trash_display_names() {
    let folder = gio::File::for_uri("trash:///");
    let cancel = gio::Cancellable::new();
    for trash in [false, true] {
        let entries: Vec<_> = ["a.É", "a.é", "b.é", "c.jpg", "c.png"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let info = gio::FileInfo::new();
                info.set_name(if trash {
                    format!("opaque-{i}")
                } else {
                    name.into()
                });
                info.set_display_name(name);
                info.set_file_type(gio::FileType::Regular);
                if trash {
                    info.set_is_hidden(false);
                    info.set_is_symlink(false);
                    Entry::from_trash_info(&info)
                } else {
                    Entry::from_info(&info)
                }
            })
            .collect();
        let headings = |choice| {
            let groups = Groups::build(
                choice,
                &folder,
                &entries,
                SortOrder::default(),
                &SortValues::Names,
                None,
                &cancel,
            )
            .unwrap()
            .unwrap();
            let visible = groups.visible(entries.len(), |_| true);
            (0..visible.len())
                .filter_map(|i| visible.heading(i).map(|h| (i, h.to_owned())))
                .collect::<Vec<_>>()
        };
        let ext = headings(GroupBy::Extension);
        assert_eq!(ext.len(), 3);
        assert_eq!(ext[2], (2, "É".to_owned()));
        assert_eq!(
            headings(GroupBy::Related),
            [(0, "c".to_owned()), (2, "Other files".to_owned())]
        );
        assert_eq!(headings(GroupBy::Kind)[0], (0, "Images".to_owned()));
        if trash {
            assert_eq!(entries[0].name(), Path::new("opaque-0"));
        }
    }
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn remote_actions_follow_the_active_folder() {
    in_private_trash_session(
        "directory::grouping_tests::remote_actions_follow_the_active_folder",
        |home| {
            let app = app();
            let local = gio::File::for_path(home);
            let directory = Directory::for_folder(&local);
            let jobs = crate::jobs::Jobs::default();
            let tabs = crate::show_browser(&app, directory.clone(), &jobs);
            let page = tabs.initial_page();
            let list = &page.list;
            let remote = gio::Vfs::local().file_for_uri("sftp://sam@example.invalid/share");
            let share = tempfile::tempdir().unwrap();
            fs::write(share.path().join("report.txt"), b"test").unwrap();
            let listing = glib::MainContext::default()
                .block_on(RemoteListing::read(
                    &gio::File::for_path(share.path()),
                    SortKey::Name,
                ))
                .unwrap();
            directory.open_with_listing(&remote, Some(listing));
            let bounds = || {
                find(list.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.width() > 0 && l.text() == "report.txt"
                })
                .and_then(|label| label.compute_bounds(list))
            };
            wait_for(|| bounds().is_some());
            let b = bounds().unwrap();
            let x = f64::from(b.x() + b.width() / 2.);
            let y = f64::from(b.y() + b.height() / 2.);
            let click = list
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
                .find(|c| c.button() == gtk::gdk::BUTTON_SECONDARY)
                .unwrap();
            click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            let popup = find(list.upcast_ref(), &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
            let offers =
                |name: &str| find(popup.upcast_ref(), &|l: &gtk::Label| l.text() == name).is_some();
            assert!(offers("Copy Location (URI)") && offers("Properties") && offers("Open"));
            assert!(!offers("Move to Trash"));
            assert!(offers("Preview") && offers("Copy"));
            let star = offers("Star File");
            popup.popdown();
            for name in ["new-folder", "rename", "copy-files-to"] {
                assert!(page.actions.is_action_enabled(name), "{name}");
            }
            for name in ["move-to-trash", "compress", "extract", "discard-trash"] {
                assert!(!page.actions.is_action_enabled(name), "{name}");
            }
            let drop = list
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .find_map(|c| c.downcast::<gtk::DropTargetAsync>().ok())
                .unwrap();
            assert!(drop.actions().contains(gtk::gdk::DragAction::COPY));
            for keys in list
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok())
                .filter(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
            {
                assert!(!keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gtk::gdk::Key::Delete,
                        &0u32,
                        &gtk::gdk::ModifierType::empty()
                    ]
                ));
            }
            page.actions.activate_action("move-to-trash", None);
            assert!(jobs.snapshots().is_empty());
            let row = |name: &str, read: Option<bool>| {
                let info = gio::FileInfo::new();
                info.set_name(name);
                info.set_file_type(gio::FileType::Regular);
                if let Some(read) = read {
                    info.set_attribute_boolean("access::can-read", read);
                }
                Entry::from_info(&info)
            };
            directory.publish(
                directory.rows_for(Snapshot::names(vec![
                    row("report.txt", Some(true)),
                    row("restricted.txt", Some(false)),
                    row("unknown.txt", None),
                ])),
                &HashSet::new(),
            );
            let model = directory.selection_model();
            model.select_all();
            let documents =
                || crate::open_with::multiple::Documents::selected(&directory, &model.selection());
            assert!(!matches!(
                documents(),
                Some(crate::open_with::multiple::Documents::Files(_))
            ));
            model.unselect_item(1);
            assert!(matches!(
                documents(),
                Some(crate::open_with::multiple::Documents::Files(_))
            ));
            page.actions
                .activate_action("view", Some(&"icons".to_variant()));
            assert_eq!(
                (star, page.actions.is_action_enabled("thumbnails")),
                (false, false)
            );
            directory.open(&local);
            assert!(page.actions.is_action_enabled("new-folder"));
            assert!(drop.actions().contains(gtk::gdk::DragAction::COPY));
            app.active_window().unwrap().close();
        },
    );
}
