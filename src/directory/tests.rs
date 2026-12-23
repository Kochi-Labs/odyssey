use super::*;
use crate::scan::scan;
use std::rc::Rc;

#[test]
fn library_navigation_cancels_folder_work_and_skips_filesystem_reads() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            let folder = gio::File::for_path(local.path());
            let directory = Directory::for_folder(&folder);
            let (scan, monitor) = directory.pending_read();
            for uri in ["odyssey-library:///starred", "odyssey-library:///recent"] {
                let place = gio::File::for_uri(uri);
                directory.open(&place);
                assert!(scan.is_cancelled() && monitor.is_cancelled());
                assert_eq!(directory.file().as_ref(), Some(&place));
                assert!(directory.is_ready() && !directory.has_error());
                assert_eq!(directory.n_items(), 0);
                directory.refresh();
                directory.refresh_if_unmonitored();
                directory.group_by(GroupBy::Month);
                directory.sort_by(SortKey::Modified);
                let state = directory.imp();
                assert!(state.monitor.borrow().is_none());
                assert!(state.warmup.borrow().is_none());
                assert!(state.scan.borrow().is_none());
                assert!(state.refresh.borrow().is_none());
                assert!(!state.sort_requested.get());
            }
            directory.open(&folder);
            let (scan, monitor) = directory.pending_read();
            assert!(!scan.is_cancelled() && !monitor.is_cancelled());
        })
        .unwrap();
}

#[test]
fn space_refresh_is_independent_of_visible_rows() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            let folder = gio::File::for_path(local.path());
            let directory = Directory::for_folder(&folder);
            wait_for_scan(&context, &directory);
            assert_eq!(directory.n_items(), 0);
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            directory.connect_space_refresh(move |_| observed.set(observed.get() + 1));
            directory.set_filter_text("missing");
            directory.show_hidden(true);
            assert_eq!(calls.get(), 0);
            directory.refresh_on_return();
            assert_eq!(calls.get(), 1);
            directory.changed(
                &folder.child("unbound"),
                None,
                gio::FileMonitorEvent::Changed,
            );
            assert_eq!(calls.get(), 2);
            directory.refresh();
            assert_eq!(calls.get(), 3);
            directory.open(&gio::File::for_uri("odyssey-library:///recent"));
            directory.refresh();
            directory.refresh_on_return();
            assert_eq!(calls.get(), 3);
        })
        .unwrap();
}

#[test]
fn remote_monitor_fallback_preserves_errors_and_stays_idle() {
    let model: Directory = glib::Object::new();
    model.imp().ready.set(true);
    model.update_count();
    assert_eq!(model.status(), "Empty folder");
    assert_eq!(model.status_message(), "Empty folder");
    model.imp().remote.set(true);
    model.monitor_unsupported();
    assert!(model.status().contains("F5"));
    assert!(model.imp().refresh.borrow().is_none());
    model.set_status_text("Connection interrupted");
    model.monitor_unsupported();
    assert_eq!(model.status(), "Connection interrupted");
    assert_eq!(model.status_message(), "Connection interrupted");
    model.update_count();
    assert!(model.status().contains("F5"));
    let info = gio::FileInfo::new();
    info.set_name("visible");
    let snapshot = Snapshot::names(vec![Entry::from_info(&info)]);
    model.publish(model.rows_for(snapshot), &HashSet::new());
    model.update_count();
    assert_eq!(model.status_message(), NO_MONITOR);
}

#[test]
fn remote_sort_only_rebinds_changed_or_visible_details() {
    let snapshot = Snapshot {
        order: SortOrder::default().activate(SortKey::Size),
        values: SortValues::Sizes(vec![42]),
        entries: Vec::new(),
        groups: None,
    };
    let row = gio::FileInfo::new();
    row.set_file_type(gio::FileType::Regular);
    row.set_attribute_boolean(REMOTE_DETAILS, false);
    assert!(!snapshot.needs_rebind(&row, 0));
    assert_eq!(row.size(), 42);
    row.set_attribute_boolean(REMOTE_DETAILS, true);
    assert!(!snapshot.needs_rebind(&row, 0));
    row.set_size(41);
    assert!(snapshot.needs_rebind(&row, 0));
    row.remove_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE);
    assert!(snapshot.needs_rebind(&row, 0));
}

#[test]
fn remote_month_group_checks_non_heading_dates_even_when_sorted_by_name() {
    let folder = tempfile::tempdir().unwrap();
    let mut snapshot = Snapshot::default();
    for name in ["a", "b"] {
        std::fs::write(folder.path().join(name), []).unwrap();
        let info = gio::FileInfo::new();
        info.set_name(name);
        info.set_file_type(gio::FileType::Regular);
        snapshot.entries.push(Entry::from_info(&info));
    }
    snapshot.groups = Groups::build(
        GroupBy::Month,
        &gio::File::for_path(folder.path()),
        &snapshot.entries,
        snapshot.order,
        &snapshot.values,
        None,
        &gio::Cancellable::new(),
    )
    .unwrap();
    let row = gio::FileInfo::new();
    row.set_file_type(gio::FileType::Regular);
    row.set_attribute_boolean(REMOTE_DETAILS, true);
    row.set_attribute_uint64("time::modified", 1);
    assert!(snapshot.needs_rebind(&row, 1));
    snapshot.fill_remote_fields(&row, 1);
    assert!(row.attribute_uint64("time::modified") > 1);
    assert!(!snapshot.needs_rebind(&row, 1));
}

#[test]
fn remote_reveal_waits_for_replacement_listing_and_sort() {
    let model: Directory = glib::Object::new();
    model.imp().remote.set(true);
    model.imp().ready.set(true);
    assert!(model.ready_for_reveal());
    model.imp().scan.replace(Some(gio::Cancellable::new()));
    assert!(model.is_ready());
    assert!(!model.ready_for_reveal());
    model.imp().scan.take();
    model.imp().sort_requested.set(true);
    assert!(!model.ready_for_reveal());
    model.imp().sort_requested.set(false);
    assert!(model.ready_for_reveal());
}

#[test]
fn remote_sorted_rows_reuse_keys_until_refresh() {
    let model: Directory = glib::Object::new();
    model
        .imp()
        .file
        .replace(Some(gio::File::for_uri("dav://example.test/")));
    model.imp().remote.set(true);
    let info = gio::FileInfo::new();
    info.set_name("file");
    info.set_file_type(gio::FileType::Regular);
    let publish = |size| {
        let snapshot = Snapshot {
            entries: vec![Entry::from_info(&info)],
            order: SortOrder::default().activate(SortKey::Size),
            values: SortValues::Sizes(vec![size]),
            groups: None,
        };
        let changed = model.imp().changes.take();
        model.publish(model.rows_for(Arc::new(snapshot)), &changed.names);
        model.item(0).and_downcast::<gio::FileInfo>().unwrap()
    };
    let old = publish(10);
    assert!(old.has_attribute(REMOTE_DETAILS));
    assert_eq!(old.size(), 10);
    model.mark_rescan();
    let new = publish(20);
    assert_ne!(old, new);
    assert_eq!(new.size(), 20);
    model.publish(Rows::default(), &HashSet::new());
    assert_eq!(publish(30).size(), 30);
}

#[test]
fn filename_filter_matches_literal_display_text_and_reuses_the_snapshot() {
    let model: Directory = glib::Object::new();
    let info = gio::FileInfo::new();
    info.set_file_type(gio::FileType::Regular);
    info.set_is_symlink(false);
    let entries = [
        ("a", "Final Report [1].PDF", false),
        ("b", "Straße.txt", false),
        ("report", "notes.txt", false),
        ("c", "Hidden Report", true),
    ]
    .map(|(name, display, hidden)| {
        info.set_name(name);
        info.set_display_name(display);
        info.set_is_hidden(hidden);
        Entry::from_info(&info)
    });
    let snapshot = Snapshot::names(entries.into());
    model.imp().ready.set(true);
    model.publish(model.rows_for(snapshot.clone()), &HashSet::new());
    for (query, expected) in [
        ("report", "a"),
        (" [1].p", "a"),
        ("STRASSE", "b"),
        ("notes", "report"),
    ] {
        model.set_filter_text(query);
        assert_eq!(model.n_items(), 1);
        assert_eq!(
            model.imp().rows.borrow().at(0).unwrap().name(),
            Path::new(expected)
        );
    }
    // Refinements operate on previous hits. A deletion, a replacement, or a
    // hidden-file toggle must consult the whole snapshot again.
    model.set_filter_text("r");
    model.set_filter_text("REP");
    assert_eq!(model.n_items(), 1);
    model.show_hidden(true);
    assert_eq!(model.n_items(), 2);
    model.set_filter_text("hidden report");
    assert_eq!(model.n_items(), 1);
    model.set_filter_text("r");
    assert_eq!(model.n_items(), 3);
    model.show_hidden(false);
    model.set_filter_text("*.txt");
    assert_eq!(model.status(), "No matches");
    assert_eq!(model.status_message(), "No matches");
    model.set_filter_text("REPORT");
    model.show_hidden(true);
    assert_eq!(model.n_items(), 2);
    model.set_filter_text("");
    assert_eq!(model.n_items(), 4);
    assert_eq!(model.status_message(), "");
    assert!(Arc::ptr_eq(&snapshot, &model.imp().rows.borrow().snapshot));
    assert!(model.imp().scan.borrow().is_none());
    assert!(model.imp().objects.borrow().is_empty());
}

#[test]
#[ignore = "requires a private D-Bus session and the GVfs Trash backend"]
fn trash_monitor_preserves_duplicate_hidden_names() {
    use std::{fs, time::Instant};
    crate::tests::in_private_trash_session(
        "directory::tests::trash_monitor_preserves_duplicate_hidden_names",
        |home| {
            let context = glib::MainContext::default();
            let trash = gio::File::for_uri("trash:///");
            let model = Directory::for_folder(&trash);
            model.sort_by(SortKey::Size); // Change preference during backend warmup.
            // Leave before the asynchronous Trash setup returns. Only
            // this local folder's scan may publish into the replacement view.
            let local = home.join("navigate-during-load");
            fs::create_dir(&local).unwrap();
            fs::write(local.join("local-marker"), b"").unwrap();
            model.open(&gio::File::for_path(&local));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !model.imp().ready.get() {
                assert!(Instant::now() < deadline, "{}", model.status());
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(!model.is_trash());
            assert_eq!(model.n_items(), 1);
            assert_eq!(
                model.file_at(0).unwrap().basename().unwrap(),
                Path::new("local-marker")
            );
            model.open(&trash);
            let name = format!(
                ".duplicate-{}",
                home.parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
            );
            let fixture_rows = || {
                let rows = model.imp().rows.borrow();
                (0..rows.visible.len())
                    .filter_map(|i| rows.at(i))
                    .filter(|row| row.display_name() == name)
                    .map(|row| (row.name().to_owned(), row.generation().unwrap()))
                    .collect::<Vec<_>>()
            };
            let wait_for_count = |expected| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !model.imp().ready.get() || fixture_rows().len() != expected {
                    assert!(Instant::now() < deadline, "{}", model.status());
                    context.iteration(false);
                    std::thread::sleep(Duration::from_millis(2));
                }
            };
            wait_for_count(0);
            let other = home.join("other");
            fs::create_dir(&other).unwrap();
            let paths = [home.join(&name), other.join(&name)];
            for path in &paths {
                fs::write(path, b"trash fixture").unwrap();
                gio::File::for_path(path)
                    .trash(gio::Cancellable::NONE)
                    .unwrap();
            }
            wait_for_count(2);
            let fixture = fixture_rows();
            assert_ne!(fixture[0].0, fixture[1].0);
            let mut originals = HashSet::new();
            for (key, _) in &fixture {
                let info = model
                    .file()
                    .unwrap()
                    .child(key)
                    .query_info(
                        gio::FILE_ATTRIBUTE_TRASH_ORIG_PATH,
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                originals.insert(crate::trash::original_path(&info).unwrap());
            }
            assert_eq!(originals, HashSet::from(paths));
            for (key, generation) in fixture {
                crate::trash::restore_selected(&key, generation).unwrap();
            }
            wait_for_count(0);
        },
    );
}

#[test]
fn filter_positions_use_snapshot_indices_even_in_group_order() {
    let info = gio::FileInfo::new();
    info.set_file_type(gio::FileType::Regular);
    info.set_is_symlink(false);
    info.set_is_hidden(false);
    let snapshot = Snapshot::names(
        (0..6)
            .map(|i| {
                info.set_name(i.to_string());
                info.set_display_name("same label");
                Entry::from_info(&info)
            })
            .collect(),
    );
    let sections = [
        (Arc::from("A"), vec![5]),
        (Arc::from("B"), vec![2, 3]),
        (Arc::from("C"), vec![1, 4]),
        (Arc::from("D"), vec![0]),
    ];
    let grouped = Rows {
        snapshot: snapshot.clone(),
        visible: VisibleRows::grouped(6, &sections, |_| true),
    };
    let filtered = Rows {
        snapshot,
        visible: VisibleRows::grouped(6, &sections, |i| !matches!(i, 1 | 2)),
    };
    assert_eq!(grouped.position_in(1, &filtered), None);
    assert_eq!(grouped.position_in(2, &filtered), Some(1));
    assert_eq!(filtered.position_in(2, &grouped), Some(4));
    assert_eq!(filtered.position_in(3, &grouped), Some(5));
}

#[test]
fn monitor_burst_matches_a_fresh_scan() {
    use std::{
        ffi::OsStr,
        fs,
        os::unix::{ffi::OsStrExt, fs::symlink},
        time::Instant,
    };

    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let path = glib::mkdtemp(std::env::temp_dir().join("odyssey-monitor-XXXXXX")).unwrap();
            let file = gio::File::for_path(&path);
            for i in 0..192 {
                fs::write(path.join(format!("old-{i}")), b"").unwrap();
            }
            fs::write(path.join(".hidden"), b"hidden-by-manifest").unwrap();
            let model = Directory::for_folder(&file);
            let verify = || {
                let expected = scan(&file, &gio::Cancellable::new()).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while model.imp().rows.borrow().snapshot.entries.as_slice() != expected {
                    assert!(
                        Instant::now() < until,
                        "live snapshot differs from a full scan"
                    );
                    context.iteration(false);
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(
                    model.n_items() as usize,
                    expected.iter().filter(|entry| !entry.hidden()).count()
                );
            };
            verify();
            for i in 0..24 {
                fs::rename(path.join(format!("old-{i}")), path.join(format!("new-{i}"))).unwrap();
                fs::remove_file(path.join(format!("old-{}", i + 24))).unwrap();
            }
            fs::create_dir(path.join("sort-first")).unwrap();
            fs::write(path.join("hidden-by-manifest"), b"").unwrap();
            fs::write(path.join(OsStr::from_bytes(b"invalid-\xff")), b"").unwrap();
            verify();

            symlink("sort-first", path.join("link")).unwrap();
            verify();
            let link_info = || {
                model
                    .iter::<gio::FileInfo>()
                    .map(Result::unwrap)
                    .find(|row| row.name() == Path::new("link"))
                    .unwrap()
            };
            let held_link = link_info();
            fs::write(path.join("unrelated-file"), b"").unwrap();
            verify();
            assert_eq!(link_info(), held_link);
            fs::remove_dir(path.join("sort-first")).unwrap();
            fs::write(path.join("sort-first"), b"").unwrap();
            verify();
            fs::write(path.join(".hidden"), b"new-2").unwrap();
            verify();

            fs::remove_file(path.join(".hidden")).unwrap();
            fs::write(path.join("manifest-target"), b"new-2").unwrap();
            symlink("manifest-target", path.join(".hidden")).unwrap();
            verify();
            fs::write(path.join("manifest-target"), b"new-3").unwrap();
            verify();

            fs::remove_file(path.join(".hidden")).unwrap();
            fs::hard_link(path.join("manifest-target"), path.join(".hidden")).unwrap();
            verify();
            fs::write(path.join("manifest-target"), b"new-4").unwrap();
            verify();
            drop(model);
            fs::remove_dir_all(path).unwrap();
        })
        .unwrap();
}

#[test]
fn long_scroll_keeps_held_items_and_refreshes_the_visible_position() {
    use std::fs;

    let folder = glib::mkdtemp(std::env::temp_dir().join("odyssey-rows-XXXXXX")).unwrap();
    for i in 0..1200 {
        fs::File::create(folder.join(format!("row-{i:04}"))).unwrap();
    }
    fs::write(folder.join(".hidden"), b"row-0003\n").unwrap();
    let file = gio::File::for_path(&folder);
    let entries = scan(&file, &gio::Cancellable::new()).unwrap();
    let model: Directory = glib::Object::new();
    model.imp().file.replace(Some(file));
    model.imp().ready.set(true);
    model.publish(model.rows_for(Snapshot::names(entries)), &HashSet::new());

    let first = model.item(0).unwrap();
    for position in 1..model.n_items() {
        assert!(model.item(position).is_some());
    }
    assert!(model.imp().objects.borrow().len() < 512);
    assert_eq!(model.item(0).unwrap(), first);

    let after_gap = model.item(3).and_downcast::<gio::FileInfo>().unwrap();
    assert_eq!(after_gap.name(), Path::new("row-0004"));
    let event = Rc::new(Cell::new(None));
    model.connect_items_changed(glib::clone!(
        #[strong]
        event,
        move |_, pos, removed, added| {
            event.set(Some((pos, removed, added)));
        }
    ));
    model.refresh_details(Path::new("row-0004"));
    assert_eq!(event.take(), Some((3, 1, 1)));
    model.show_hidden(true);
    assert_eq!(model.n_items(), 1201);
    assert_eq!(model.item(1).unwrap(), first);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn cancelled_scan_replays_captured_and_queued_edits() {
    replay_cancelled_scan(false);
    replay_cancelled_scan(true);
}

fn replay_cancelled_scan(reject_submission: bool) {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            let folder = gio::File::for_path(local.path());
            // Use a ready, empty snapshot without a watch so only these two
            // events can populate the replacement scan's journal.
            let directory: Directory = glib::Object::new();
            let state = directory.imp();
            state.file.replace(Some(folder.clone()));
            state.ready.set(true);
            let create = |name: &str| {
                std::fs::write(local.path().join(name), []).unwrap();
                state.changes.borrow_mut().record(
                    &folder,
                    &folder.child(name),
                    None,
                    gio::FileMonitorEvent::Created,
                    SortKey::Name,
                );
            };
            create("before");
            if reject_submission {
                crate::scan::fail_next_worker();
            }
            directory.start_scan();
            create("during");
            // Cancel before polling the main context, even if the worker
            // already completed. Keep the order so the retry is incremental.
            directory.reorder();
            assert!(state.scan.borrow().as_ref().unwrap().is_cancelled());
            wait_for_scan(&context, &directory);
            assert_eq!(directory.n_items(), 2);
            assert!(directory.file_at(0).unwrap().equal(&folder.child("before")));
            assert!(directory.file_at(1).unwrap().equal(&folder.child("during")));
            assert!(!state.changes.borrow().pending());
        })
        .unwrap();
}

fn wait_for_scan(context: &glib::MainContext, directory: &Directory) {
    context.block_on(async {
        glib::future_with_timeout(Duration::from_secs(5), async {
            while directory.imp().scan.borrow().is_some() {
                glib::timeout_future(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    });
}

#[test]
fn rejected_scan_stops_until_refresh_and_late_failure_cannot_replace_a_new_folder() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            let folder = gio::File::for_path(local.path());
            std::fs::write(local.path().join("keep"), []).unwrap();
            crate::scan::fail_next_worker();
            let directory = Directory::for_folder(&folder);
            wait_for_scan(&context, &directory);
            assert!(directory.has_error() && !directory.is_ready());
            assert!(directory.status().contains("F5"));
            assert!(directory.imp().refresh.borrow().is_none());
            assert!(directory.imp().monitor.borrow().is_none());
            directory.sort_by(SortKey::Size);
            wait_for_scan(&context, &directory);
            assert!(directory.has_error() && !directory.is_reordering());
            directory.refresh();
            wait_for_scan(&context, &directory);
            assert!(directory.is_ready() && !directory.has_error());
            assert_eq!(directory.sort_order().key, SortKey::Size);
            assert!(directory.imp().monitor.borrow().is_some());
            assert!(directory.file_at(0).unwrap().equal(&folder.child("keep")));

            let other = tempfile::tempdir().unwrap();
            crate::scan::fail_next_worker();
            directory.open(&gio::File::for_path(other.path()));
            directory.open(&folder);
            wait_for_scan(&context, &directory);
            assert!(directory.is_ready() && !directory.has_error());
            assert!(directory.file_at(0).unwrap().equal(&folder.child("keep")));
        })
        .unwrap();
}

#[test]
fn failed_remote_sort_retains_rows_with_a_stale_warning() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            std::fs::write(local.path().join("retained"), []).unwrap();
            let folder = gio::File::for_path(local.path());
            let directory = Directory::for_folder(&folder);
            wait_for_scan(&context, &directory);
            directory.stop();
            let state = directory.imp();
            state.remote.set(true);
            state
                .file
                .replace(Some(gio::File::for_uri("sftp://private.invalid/folder")));
            crate::scan::fail_next_worker();
            directory.sort_by(SortKey::Modified);
            wait_for_scan(&context, &directory);
            assert!(directory.has_error() && !directory.is_reordering());
            assert_eq!(directory.n_items(), 1);
            assert!(directory.status().contains("stale"));
            assert!(!directory.status().contains("private.invalid"));
            assert!(state.refresh.borrow().is_none());
        })
        .unwrap();
}

#[test]
fn changes_to_search_options_reuse_the_snapshot_and_can_broaden_results() {
    let model: Directory = glib::Object::new();
    let entries = [
        ("a", gio::FileType::Regular, false),
        ("archive.zip", gio::FileType::Regular, false),
        ("A.jpg", gio::FileType::Regular, false),
        ("ab", gio::FileType::Directory, false),
        ("alias", gio::FileType::Directory, true),
    ]
    .map(|(name, kind, link)| {
        let info = gio::FileInfo::new();
        info.set_file_type(kind);
        info.set_is_symlink(link);
        info.set_is_hidden(false);
        info.set_name(name);
        info.set_display_name(name);
        Entry::from_info(&info)
    });
    let snapshot = Snapshot::names(entries.into());
    model.imp().ready.set(true);
    model.publish(model.rows_for(snapshot.clone()), &HashSet::new());
    let pattern = SearchOptions {
        mode: NameMode::Pattern,
        ..Default::default()
    };
    model.set_filter("a", pattern);
    assert_eq!(model.n_items(), 1);
    model.set_filter("a*", pattern);
    assert_eq!(model.n_items(), 5);
    model.set_filter(
        "a*",
        SearchOptions {
            case_sensitive: true,
            ..pattern
        },
    );
    assert_eq!(model.n_items(), 4);
    model.set_filter(
        "a*",
        SearchOptions {
            kind: ItemKind::Files,
            ..pattern
        },
    );
    assert_eq!(model.n_items(), 3);
    for (kind, expected) in [(ItemKind::Folders, "ab"), (ItemKind::Links, "alias")] {
        model.set_filter(
            "",
            SearchOptions {
                kind,
                ..Default::default()
            },
        );
        assert!(model.is_filtered());
        assert_eq!(model.n_items(), 1);
        assert_eq!(
            model.imp().rows.borrow().at(0).unwrap().display_name(),
            expected
        );
    }
    let extensions = SearchOptions {
        mode: NameMode::Extension,
        ..Default::default()
    };
    model.set_filter("zip", extensions);
    assert_eq!(model.n_items(), 1);
    model.set_filter("zip, jpg", extensions);
    assert_eq!(model.n_items(), 2);
    model.set_filter_text("");
    assert!(!model.is_filtered());
    assert_eq!(model.n_items(), 5);
    assert!(Arc::ptr_eq(&snapshot, &model.imp().rows.borrow().snapshot));
    assert!(model.imp().scan.borrow().is_none());
    assert!(model.imp().objects.borrow().is_empty());
}

#[test]
fn extension_and_wildcard_ignore_encoding_annotations_on_raw_filenames() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let local = tempfile::tempdir().unwrap();
            let path = local.path().join(OsStr::from_bytes(b"bad-\xff.PDF"));
            std::fs::write(&path, []).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(local.path()));
            wait_for_scan(&context, &directory);
            for (mode, text) in [(NameMode::Extension, "pdf"), (NameMode::Pattern, "*.pdf")] {
                directory.set_filter(
                    text,
                    SearchOptions {
                        mode,
                        ..Default::default()
                    },
                );
                assert_eq!(directory.n_items(), 1);
                assert_eq!(directory.file_at(0).unwrap().path().as_ref(), Some(&path));
            }
        })
        .unwrap();
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn stale_share_exits_recursive_search_and_drops_selected_hits() {
    crate::tests::in_private_trash_session(
        "directory::tests::stale_share_exits_recursive_search_and_drops_selected_hits",
        |home| {
            use crate::tests::wait_for;
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.StaleSearchTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            std::fs::write(home.join("report.pdf"), []).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(home));
            let tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let page = tabs.initial_page();
            wait_for(|| directory.is_ready() && page.search.toggle.is_mapped());
            page.search.focus(true);
            page.search.fields().entry.set_text("report.pdf");
            wait_for(|| {
                page.search
                    .result_list()
                    .is_some_and(|l| l.model().unwrap().n_items() == 1)
            });
            directory.stop();
            directory.imp().remote.set(true);
            let remote = gio::File::for_uri("sftp://private.invalid/folder");
            directory.imp().file.replace(Some(remote.clone()));
            directory.mark_stale();
            assert!(page.search.result_list().is_none());
            assert!(!page.search.fields().scope.is_active());
            assert!(!page.search.fields().scope.is_sensitive());
            page.search.fields().entry.emit_activate();
            assert!(directory.file().unwrap().equal(&remote));
            assert!(directory.status().contains("stale"));
            window.close();
        },
    );
}

#[test]
fn preview_candidates_exclude_linked_and_denied_regular_rows() {
    let dir: Directory = glib::Object::new();
    dir.imp()
        .file
        .replace(Some(gio::File::for_uri("sftp://private.invalid/album")));
    let entries = [("link.png", true), ("private.jpg", false)].map(|(name, link)| {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_is_symlink(link);
        info.set_attribute_boolean("access::can-read", link);
        info.set_name(name);
        Entry::from_info(&info)
    });
    dir.publish(
        dir.rows_for(Snapshot::names(entries.into())),
        &HashSet::new(),
    );
    for i in 0..2 {
        let info = dir.item(i).and_downcast::<gio::FileInfo>().unwrap();
        assert!(!crate::inspect::thumbnail_candidate(&info));
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn large_text_scrolls_and_stale_shares_release_previews() {
    crate::tests::in_private_trash_session(
        "directory::tests::large_text_scrolls_and_stale_shares_release_previews",
        |home| {
            use crate::tests::{find, wait_for};
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.PreviewTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("folder");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("notes.txt"), "12345678\n".repeat(8192)).unwrap();
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            let page = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default())
                .initial_page();
            let win = app.active_window().unwrap();
            let widget = win.upcast_ref::<gtk::Widget>();
            wait_for(|| dir.is_ready() && page.list.is_mapped());
            dir.selection_model().select_item(0, true);
            let toggle = || page.list.activate_action("inspect.preview", None).unwrap();
            toggle();
            let text = || find(widget, &|t: &gtk::TextView| t.is_mapped());
            wait_for(|| {
                text().is_some_and(|t| {
                    t.height() > 0 && t.vadjustment().is_some_and(|a| a.upper() > a.page_size())
                })
            });
            assert!(
                find(widget, &|l: &gtk::Label| l
                    .text()
                    .contains("Partial preview"))
                .is_some()
            );
            dir.stop();
            dir.imp().remote.set(true);
            dir.imp()
                .file
                .replace(Some(gio::File::for_uri("sftp://private.invalid/folder")));
            dir.update_count();
            widget
                .activate_action("win.view", Some(&"icons".to_variant()))
                .unwrap();
            let action = win
                .clone()
                .downcast::<gtk::ApplicationWindow>()
                .unwrap()
                .lookup_action("remote-thumbnails")
                .unwrap();
            assert!(action.is_enabled());
            action.activate(None);
            assert_eq!(action.state(), Some(true.to_variant()));
            dir.mark_stale();
            assert!(!action.is_enabled());
            assert_eq!(action.state(), Some(false.to_variant()));
            assert!(text().is_none());
            let close = || {
                find(widget, &|b: &gtk::Button| {
                    b.label().as_deref() == Some("Close Preview")
                })
            };
            assert!(close().unwrap().is_sensitive());
            toggle();
            assert!(close().is_none());
            let _ = page.list.activate_action("inspect.preview", None);
            assert!(close().is_none());
            win.close();
        },
    );
}

#[test]
fn large_listing_remains_intact_until_the_last_reader_finishes() {
    let info = gio::FileInfo::new();
    info.set_name("visible");
    info.set_display_name("visible");
    let count = (8 * 1024 * 1024) / std::mem::size_of::<Entry>() + 1;
    let mut entries = vec![Entry::from_info(&info); count];
    // Also exercise non-inline entries whose destructors own allocations.
    info.set_name("long-file-name-owned-by-a-snapshot");
    info.set_display_name("long-file-name-owned-by-a-snapshot");
    entries[count / 2] = Entry::from_info(&info);
    let listing = Snapshot::names(entries);
    let reader = listing.clone();
    drop(listing);
    assert_eq!(reader.entries.len(), count);
    assert_eq!(reader.entries[0].display_name(), "visible");
    assert_eq!(
        reader.entries[count / 2].display_name(),
        "long-file-name-owned-by-a-snapshot"
    );
    assert_eq!(reader.entries[count - 1].display_name(), "visible");
    drop(reader);
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn discarded_spare_storage_never_touches_live_bytes() {
    // An unaligned beginning and a live prefix crossing multiple pages.
    let mut bytes = Vec::with_capacity(1024 * 1024 + 123);
    bytes.resize(128 * 1024 + 17, 0x5a_u8);
    discard_pages(bytes.spare_capacity_mut());
    assert!(bytes.iter().all(|b| *b == 0x5a));
    discard_pages(&mut bytes.spare_capacity_mut()[..1]);
    bytes.resize(bytes.capacity(), 0x7c);
    assert_eq!(bytes.last(), Some(&0x7c));
}
