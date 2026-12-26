use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn remote_results_copy_and_reveal_the_same_escaped_file() {
    let mut paths = Paths::default();
    for host in ["one.invalid", "two.invalid"] {
        let parent = format!("sftp://{host}/team");
        paths.push(
            Path::new(&parent),
            std::ffi::OsStr::new("a%20b%23%E6%97%A5"),
        );
    }
    let first = result_file(&paths.get(0).unwrap()).unwrap();
    let second = result_file(&paths.get(1).unwrap()).unwrap();
    assert!(!first.equal(&second));
    assert_eq!(result_uri(&paths.get(0).unwrap()), Some(first.uri()));
    let private = Path::new("sftp://user@one.invalid/file");
    assert!(result_file(private).is_some());
    assert!(result_uri(private).is_none());
    assert_eq!(first.basename().unwrap(), Path::new("a b#日"));
    assert_eq!(first.basename(), second.basename());
    assert!(result_file(Path::new("sftp://user:secret@one.invalid/file")).is_none());
    assert!(result_file(Path::new("davs://one.invalid/file?token=secret")).is_none());
}

#[test]
fn recursive_search_preserves_duplicate_names_and_skips_hidden_subtrees_and_links() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-search-XXXXXX")).unwrap();
    let deep = root.join("a/".repeat(96));
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir(root.join(".private")).unwrap();
    fs::create_dir(root.join("manifest")).unwrap();
    fs::write(root.join(".hidden"), "manifest\n").unwrap();
    fs::write(deep.join(".hidden"), "report3\n").unwrap();
    symlink(&root, deep.join("loop")).unwrap();
    symlink(&deep, root.join("alias")).unwrap();
    for parent in [&root, &deep, &root.join(".private"), &root.join("manifest")] {
        fs::write(parent.join("RePort"), b"").unwrap();
    }
    fs::write(deep.join("report3"), b"").unwrap();
    fs::write(deep.join(".report4"), b"").unwrap();
    let run = |hidden| {
        let mut hits = Vec::new();
        let skipped = walk(
            root.clone(),
            "port",
            hidden,
            &gio::Cancellable::new(),
            |paths| {
                hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
                true
            },
        );
        assert_eq!(skipped, 0);
        hits
    };
    assert_eq!(run(false), [root.join("RePort"), deep.join("RePort")]);
    assert_eq!(run(true).len(), 6);

    let cancel = gio::Cancellable::new();
    let mut count = 0;
    walk(root.clone(), "port", true, &cancel, |paths| {
        count += paths.len();
        cancel.cancel();
        true
    });
    assert_eq!(count, 1);

    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_err() {
        let mut count = 0;
        let skipped = walk(
            root.clone(),
            "port",
            false,
            &gio::Cancellable::new(),
            |paths| {
                count += paths.len();
                true
            },
        );
        assert_eq!((count, skipped), (2, 1));
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn search_wakes_on_sparse_hits_and_cancellation_releases_a_full_queue() {
    use std::sync::Arc;
    let matches = Arc::new(Matches::new());
    let (send, mut receive) = mpsc::unbounded();
    let packet = |name: &str| {
        let mut paths = Paths::default();
        paths.push(Path::new(""), name.as_ref());
        paths
    };
    assert!(matches.push(packet("one"), &send));
    assert!(matches.push(packet("two"), &send));
    receive.try_recv().unwrap();
    let paths = matches.take();
    assert_eq!(paths[0].get(0), Some("one".into()));
    assert_eq!(paths[1].get(0), Some("two".into()));
    assert!(receive.try_recv().is_err());

    for _ in 0..2 {
        let mut batch = Paths::default();
        for _ in 0..PACKET_SIZE {
            batch.push(Path::new(""), "batch".as_ref());
        }
        assert!(matches.push(batch, &send));
    }
    let worker = {
        let matches = matches.clone();
        std::thread::spawn(move || matches.push(packet("pending"), &send))
    };
    matches.close();
    assert!(!worker.join().unwrap());
    assert!(matches.take().is_empty());
}

#[test]
fn search_streams_first_hit_then_bounded_packets_and_a_partial_tail() {
    let root = tempfile::tempdir().unwrap();
    for i in 0..1030 {
        fs::write(root.path().join(format!("hit-{i}")), []).unwrap();
    }
    let mut sizes = Vec::new();
    let mut hits = std::collections::HashSet::new();
    let skipped = walk(
        root.path().to_owned(),
        "hit",
        false,
        &gio::Cancellable::new(),
        |paths| {
            sizes.push(paths.len());
            for i in 0..paths.len() {
                assert!(hits.insert(paths.get(i).unwrap()));
            }
            true
        },
    );
    assert_eq!(skipped, 0);
    assert_eq!(hits.len(), 1030);
    assert_eq!(sizes[0], 1);
    assert!(sizes.iter().all(|&size| (1..=PACKET_SIZE).contains(&size)));
}

#[test]
fn remote_result_text_hides_private_fields_and_decodes_the_name_only() {
    let path =
        Path::new("sftp://alice:secret@example.invalid/folder/Report%20%231.txt?token=private#abc");
    let (title, tip) = result_labels(path);
    assert_eq!(title, "Report #1.txt\nsftp://example.invalid/folder");
    assert_eq!(
        tip.as_str(),
        "sftp://example.invalid/folder/Report%20%231.txt"
    );
    let (title, _) = result_labels(Path::new("sftp://alice@example.invalid/f/%FF"));
    assert_eq!(title, "%FF\nsftp://example.invalid/f");
}

#[test]
fn both_walkers_traverse_nonmatching_folders_and_classify_links_separately() {
    use crate::directory::{ItemKind, NameMode};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/Report.PDF"), []).unwrap();
    fs::write(root.join("sub/.secret.pdf"), []).unwrap();
    symlink("sub", root.join("shortcut")).unwrap();
    symlink("missing", root.join("broken")).unwrap();
    for (kind, mode, text, expected) in [
        (
            ItemKind::Files,
            NameMode::Extension,
            "doc, pdf",
            vec!["sub/Report.PDF"],
        ),
        (
            ItemKind::Files,
            NameMode::Pattern,
            "R*.???",
            vec!["sub/Report.PDF"],
        ),
        (
            ItemKind::Files,
            NameMode::Fuzzy,
            "rpt",
            vec!["sub/Report.PDF"],
        ),
        (
            ItemKind::Files,
            NameMode::Regex,
            r"^re.+\.pdf$",
            vec!["sub/Report.PDF"],
        ),
        (ItemKind::Folders, NameMode::Exact, "SUB", vec!["sub"]),
        (
            ItemKind::Links,
            NameMode::Contains,
            "",
            vec!["broken", "shortcut"],
        ),
    ] {
        let query = SearchQuery::new(
            text,
            SearchOptions {
                mode,
                kind,
                case_sensitive: false,
            },
        );
        for remote in [false, true] {
            let mut hits = Vec::new();
            let emit = |paths: Paths| {
                for i in 0..paths.len() {
                    let raw = paths.get(i).unwrap();
                    let path = if remote {
                        gio::File::for_uri(raw.to_str().unwrap()).path().unwrap()
                    } else {
                        raw
                    };
                    hits.push(path.strip_prefix(root).unwrap().to_owned());
                }
                true
            };
            let cancel = gio::Cancellable::new();
            let skipped = if remote {
                walk::remote_query(gio::File::for_path(root), &query, false, &cancel, emit)
            } else {
                walk::local(root.to_owned(), &query, None, false, &cancel, emit)
            };
            assert_eq!(skipped, 0);
            hits.sort();
            assert_eq!(hits, expected.iter().map(PathBuf::from).collect::<Vec<_>>());
        }
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn options_follow_scope_hide_links_preserve_tabs_and_clear_on_reveal() {
    crate::tests::in_private_trash_session(
        "search::tests::options_follow_scope_hide_links_preserve_tabs_and_clear_on_reveal",
        |home| {
            use crate::{
                directory::{ItemKind, NameMode},
                tests::{find, wait_for},
            };
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.SearchOptionsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let root = home.join("fixture");
            fs::create_dir_all(root.join("sub")).unwrap();
            fs::write(root.join("report.pdf"), []).unwrap();
            fs::write(root.join("sub/Report.PDF"), []).unwrap();
            fs::write(root.join("sub/.private.pdf"), []).unwrap();
            symlink("sub", root.join("alias")).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(&root));
            let tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let run = |name| gtk::prelude::WidgetExt::activate_action(&window, name, None).unwrap();
            let page = tabs.initial_page();
            let bar = &page.search;
            wait_for(|| directory.is_ready() && bar.toggle.is_mapped());
            assert!(bar.fields.get().is_none());
            bar.reset();
            assert!(!bar.has_query());
            assert!(bar.fields.get().is_none());
            bar.toggle.emit_clicked();
            assert!(bar.fields().entry.is_mapped());
            assert!(crate::accessibility::has_direct_label(
                bar.fields().entry.upcast_ref()
            ));
            assert!(bar.fields().options.popover().is_none());
            bar.fields().options.popup();
            let panel = bar.fields().options.popover().unwrap();
            let field = |id: &str| {
                find(panel.upcast_ref(), &|d: &gtk::DropDown| {
                    d.widget_name() == id
                })
                .unwrap()
            };
            let mode = field("odyssey-search-mode");
            let kind = field("odyssey-search-kind");
            let case = find(panel.upcast_ref(), &|b: &gtk::CheckButton| {
                b.label().as_deref() == Some("Match case")
            })
            .unwrap();
            let reset = find(panel.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Reset options")
            })
            .unwrap();
            kind.set_selected(2);
            assert_eq!(directory.n_items(), 1);
            assert_eq!(directory.filter_options().kind, ItemKind::Folders);
            assert!(bar.fields().options.has_css_class("suggested-action"));
            assert!(
                directory
                    .file_at(0)
                    .unwrap()
                    .equal(&gio::File::for_path(root.join("sub")))
            );
            bar.fields().options.popdown();
            bar.fields().entry.emit_stop_search();
            assert_eq!(directory.n_items(), 3);
            assert_eq!(kind.selected(), 0);

            mode.set_selected(7);
            bar.fields().entry.set_text("[");
            assert!(bar.fields().entry.has_css_class("error"));
            assert!(bar.fields().error.is_visible());
            assert_eq!(bar.fields().error.text(), INVALID_REGEX);
            assert!(directory.invalid_filter());
            assert_eq!(directory.n_items(), 0);
            bar.fields().entry.set_text(r"^report\.pdf$");
            assert!(!bar.fields().entry.has_css_class("error"));
            assert!(!bar.fields().error.is_visible());
            assert_eq!(directory.n_items(), 1);
            let filter_button = |id: &str| {
                find(panel.upcast_ref(), &|b: &gtk::Button| b.widget_name() == id).unwrap()
            };
            let saved = field("odyssey-saved-filters");
            let save = filter_button("odyssey-save-filter");
            kind.set_selected(1);
            save.emit_clicked();
            save.emit_clicked();
            assert_eq!(saved.model().unwrap().n_items(), 1);
            mode.set_selected(6);
            bar.fields().entry.set_text("rpt");
            assert_eq!(directory.n_items(), 1);
            save.emit_clicked();
            assert_eq!(saved.model().unwrap().n_items(), 2);
            reset.emit_clicked();
            assert_eq!(directory.n_items(), 0);
            saved.set_selected(0);
            filter_button("odyssey-apply-filter").emit_clicked();
            assert_eq!(directory.filter_options().mode, NameMode::Regex);
            assert_eq!(directory.filter_options().kind, ItemKind::Files);
            assert_eq!(directory.n_items(), 1);
            assert_eq!(bar.fields().entry.text(), r"^report\.pdf$");
            filter_button("odyssey-remove-filter").emit_clicked();
            assert_eq!(saved.model().unwrap().n_items(), 1);
            mode.set_selected(5);
            kind.set_selected(1);
            bar.fields().entry.set_text("pdf, txt");
            assert_eq!(directory.n_items(), 1);
            assert_eq!(directory.filter_options().mode, NameMode::Extension);
            run("win.search-subfolders");
            let done = |n| {
                wait_for(|| {
                    bar.panel
                        .borrow()
                        .as_ref()
                        .is_some_and(|p| p.active.borrow().is_none() && p.results.n_items() == n)
                })
            };
            done(2);
            mode.set_selected(7);
            bar.fields().entry.set_text("(");
            done(0);
            assert_eq!(
                bar.panel.borrow().as_ref().unwrap().status.text(),
                INVALID_REGEX
            );
            mode.set_selected(5);
            bar.fields().entry.set_text("pdf, txt");
            done(2);
            assert_eq!(crate::tests::summary(window.upcast_ref()), "2 items");
            assert_eq!(directory.n_items(), 3);
            case.set_active(true);
            done(1);
            assert_eq!(crate::tests::summary(window.upcast_ref()), "1 item");
            run("win.show-hidden");
            done(2);
            run("win.filter");
            assert_eq!(directory.n_items(), 1);
            assert!(directory.filter_options().case_sensitive);
            reset.emit_clicked();
            assert_eq!(bar.fields().entry.text(), "pdf, txt");
            assert_eq!(directory.n_items(), 0);
            assert_eq!(bar.settings(), SearchOptions::default());
            assert!(!bar.fields().options.has_css_class("suggested-action"));

            mode.set_selected(3);
            bar.fields().entry.set_text("Report.PDF");
            case.set_active(true);
            assert_eq!(directory.n_items(), 0);
            run("win.new-tab");
            run("win.previous-tab");
            run("win.close-tab");
            run("win.reopen-tab");
            let restored = tabs.initial_page();
            wait_for(|| {
                restored.directory.is_ready()
                    && restored
                        .search
                        .fields
                        .get()
                        .is_some_and(|fields| fields.entry.is_mapped())
            });
            assert_eq!(restored.search.settings(), bar.settings());
            assert_eq!(restored.search.fields().entry.text(), "Report.PDF");
            assert_eq!(restored.directory.n_items(), 0);
            run("win.search-subfolders");
            wait_for(|| {
                restored
                    .search
                    .panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| p.active.borrow().is_none() && p.results.n_items() == 1)
            });
            restored.search.fields().entry.emit_activate();
            wait_for(|| {
                restored
                    .directory
                    .file()
                    .is_some_and(|f| f.path().as_deref() == Some(root.join("sub").as_path()))
                    && restored.directory.is_ready()
            });
            assert!(!restored.search.has_query());
            assert_eq!(restored.search.settings(), SearchOptions::default());
            wait_for(|| restored.directory.selection_model().selection().size() == 1);

            // An empty query can still carry an active type filter. Restoring
            // it must open the controls even before the first search action.
            restored.search.filter_kind(ItemKind::Folders);
            assert_eq!(restored.directory.n_items(), 0);
            run("win.close-tab");
            run("win.reopen-tab");
            let filtered = tabs.initial_page();
            wait_for(|| filtered.directory.is_ready() && filtered.search.toggle.is_mapped());
            assert!(filtered.search.toggle.is_active());
            assert!(filtered.search.fields().entry.text().is_empty());
            assert_eq!(filtered.search.settings().kind, ItemKind::Folders);
            assert_eq!(filtered.directory.n_items(), 0);
            filtered.search.reset();
            assert!(filtered.directory.n_items() > 0);
            window.close();
        },
    );
}

#[test]
fn content_walk_combines_filename_filters_skips_links_binary_oversized_and_hidden_files() {
    use crate::directory::NameMode;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/report.TXT"), "key phrase").unwrap();
    fs::write(root.join("other.md"), "key phrase").unwrap();
    fs::write(root.join(".hidden"), "private.txt\n").unwrap();
    fs::write(root.join("private.txt"), "key phrase").unwrap();
    fs::write(root.join("binary.txt"), b"key phrase\0").unwrap();
    fs::File::create(root.join("large.txt"))
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    symlink("nested/report.TXT", root.join("alias.txt")).unwrap();
    symlink("nested", root.join("alias")).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        root.join("pipe.txt"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    let query = SearchQuery::new(
        "txt",
        SearchOptions {
            mode: NameMode::Extension,
            ..Default::default()
        },
    );
    let mut filter = content::Filter::new(root, "Key PHRASE", false).unwrap();
    let mut hits = Vec::new();
    let skipped = walk::local(
        root.to_owned(),
        &query,
        Some(&mut filter),
        false,
        &gio::Cancellable::new(),
        |paths| {
            hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
            true
        },
    );
    assert_eq!(skipped, 2);
    assert_eq!(hits, [root.join("nested/report.TXT")]);
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn content_search_debounces_respects_case_and_clears_on_scope_change() {
    crate::tests::in_private_trash_session(
        "search::tests::content_search_debounces_respects_case_and_clears_on_scope_change",
        |home| {
            use crate::tests::wait_for;
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ContentSearchTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let root = home.join("fixture");
            fs::create_dir_all(root.join("sub")).unwrap();
            fs::write(root.join("a.txt"), "UNIQUE").unwrap();
            fs::write(root.join("sub/b.txt"), "unique").unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(&root));
            let tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let page = tabs.initial_page();
            let bar = &page.search;
            wait_for(|| directory.is_ready() && bar.toggle.is_mapped());
            bar.focus(true);
            let panel = bar.panel.borrow().as_ref().unwrap().clone();
            let text = panel.content.as_ref().unwrap();
            text.set_text("absent");
            text.set_text("unique");
            let done =
                |n| wait_for(|| panel.active.borrow().is_none() && panel.results.n_items() == n);
            done(2);
            let notes = panel.notes.as_ref().unwrap();
            notes.tag.set_text("Invoices");
            done(0);
            notes.tag.set_text("");
            done(2);
            notes.rating.set_selected(4);
            done(0);
            notes.rating.set_selected(0);
            done(2);
            bar.set_settings(SearchOptions {
                case_sensitive: true,
                ..Default::default()
            });
            done(1);
            bar.fields().entry.set_text("a.txt");
            done(0);
            bar.fields().entry.set_text("");
            panel.cancel.emit_clicked();
            assert!(!panel.cancel.is_sensitive());
            assert!(panel.status.text().contains("cancelled"));
            bar.focus(false);
            assert!(bar.result_list().is_none());
            bar.focus(true);
            let text = bar
                .panel
                .borrow()
                .as_ref()
                .unwrap()
                .content
                .clone()
                .unwrap();
            assert!(text.text().is_empty());
            text.set_text("unique");
            wait_for(|| {
                bar.panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| p.active.borrow().is_none() && p.results.n_items() == 1)
            });
            text.emit_activate();
            wait_for(|| {
                directory.local_path().as_deref() == Some(root.join("sub").as_path())
                    && directory.is_ready()
            });
            assert!(!bar.has_query());
            app.active_window().unwrap().close();
        },
    );
}

#[test]
fn content_skips_directories_with_unsafe_manifests_and_never_reads_outside_the_root() {
    use rustix::fs::inotify;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("search");
    let outside = tmp.path().join("outside");
    fs::write(&outside, "names\n").unwrap();
    let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&reads, &outside, inotify::WatchFlags::ACCESS).unwrap();
    for sub in ["linked", "large", "special", "ok"] {
        let dir = root.join(sub);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hit.txt"), "match").unwrap();
    }
    symlink(&outside, root.join("linked/.hidden")).unwrap();
    fs::File::create(root.join("large/.hidden"))
        .unwrap()
        .set_len(1_048_577)
        .unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        root.join("special/.hidden"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    fs::write(root.join("ok/.hidden"), b"secret.txt\0\nhit.txt\n").unwrap();
    fs::write(root.join("ok/secret.txt"), "match").unwrap();
    let query = SearchQuery::new("txt", SearchOptions::default());
    let mut filter = content::Filter::new(&root, "match", false).unwrap();
    let mut hits = Vec::new();
    let skipped = walk::local(
        root.clone(),
        &query,
        Some(&mut filter),
        false,
        &gio::Cancellable::new(),
        |paths| {
            hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
            true
        },
    );
    assert_eq!(skipped, 3);
    assert_eq!(hits, [root.join("ok/hit.txt")]);
    assert_eq!(
        rustix::io::read(&reads, &mut [0; 128]),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
}
