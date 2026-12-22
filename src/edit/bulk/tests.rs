use super::{
    Pattern, Preview, RenameSource,
    pattern::{Number, Position},
};
use crate::{
    Directory,
    jobs::Jobs,
    tests::{find, wait_for},
};
use gtk::{gdk, gio, prelude::*};
use std::{fs, os::unix::fs::symlink, path::Path};

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn bulk_preview_cancels_rejects_stale_sources_and_applies_the_shown_names() {
    crate::tests::in_private_trash_session(
        "edit::bulk::tests::bulk_preview_cancels_rejects_stale_sources_and_applies_the_shown_names",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.Bulk")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("batch");
            fs::create_dir(&folder).unwrap();
            let first = folder.join("old-1.txt");
            let second = folder.join("old-2.txt");
            fs::write(&first, b"first").unwrap();
            fs::write(&second, b"second").unwrap();
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            let jobs = Jobs::default();
            crate::show_browser(&app, dir.clone(), &jobs);
            let window = app.active_window().unwrap();
            let list = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
            let selection = dir.selection_model();
            wait_for(|| dir.n_items() == 2 && list.grab_focus() && list.focus_child().is_some());
            selection.select_all();
            let menu_key = list
                .observe_controllers()
                .iter::<gtk::glib::Object>()
                .flatten()
                .filter_map(|obj| obj.downcast::<gtk::EventControllerKey>().ok())
                .filter(|k| k.propagation_phase() == gtk::PropagationPhase::Capture)
                .any(|keys| {
                    keys.emit_by_name::<bool>(
                        "key-pressed",
                        &[&gdk::Key::Menu, &0u32, &gdk::ModifierType::empty()],
                    )
                });
            assert!(menu_key);
            let menu = find(list.upcast_ref(), &|m: &gtk::PopoverMenu| m.is_visible()).unwrap();
            let action = find(menu.upcast_ref(), &|w: &gtk::Widget| {
                w.property::<gtk::AccessibleRole>("accessible-role")
                    == gtk::AccessibleRole::MenuItem
                    && find(w, &|l: &gtk::Label| l.text() == "Bulk Rename…").is_some()
            })
            .expect("Bulk Rename for multiple local entries");
            assert!(action.activate());
            let edit = || {
                let current = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                        .find(|d| d.title().as_deref() == Some("Bulk Rename") && d.is_mapped())
                };
                wait_for(|| current().is_some());
                let d = current().unwrap();
                let field = |hint: &str| {
                    find(d.upcast_ref(), &|e: &gtk::Entry| {
                        e.placeholder_text().as_deref() == Some(hint)
                    })
                    .unwrap()
                };
                let apply = d.widget_for_response(gtk::ResponseType::Accept).unwrap();
                let preview = d.widget_for_response(gtk::ResponseType::Apply).unwrap();
                field("Find").set_text("old");
                let replacement = field("Replace with");
                replacement.set_text("new");
                assert!(!apply.is_sensitive());
                wait_for(|| preview.is_sensitive());
                // Typing alone must publish the latest valid preview.
                wait_for(|| apply.is_sensitive());
                for name in ["old-1.txt", "new-1.txt", "old-2.txt", "new-2.txt"] {
                    wait_for(|| find(d.upcast_ref(), &|l: &gtk::Label| l.text() == name).is_some());
                }
                (d, apply, replacement)
            };
            let (d, apply, replacement) = edit();
            let mode = find(d.upcast_ref(), &|m: &gtk::DropDown| {
                m.model().is_some_and(|model| model.n_items() == 4)
            })
            .unwrap();
            mode.set_selected(3);
            assert!(!apply.is_sensitive());
            let prefix = find(d.upcast_ref(), &|e: &gtk::Entry| {
                e.placeholder_text().as_deref() == Some("Prefix")
            })
            .unwrap();
            prefix.set_text("Photo-");
            let start = find(d.upcast_ref(), &|e: &gtk::Entry| {
                e.placeholder_text().as_deref() == Some("Start at")
            })
            .unwrap();
            start.set_text("5");
            d.response(gtk::ResponseType::Apply);
            wait_for(|| apply.is_sensitive());
            for expected in ["Photo-5.txt", "Photo-6.txt"] {
                wait_for(|| find(d.upcast_ref(), &|l: &gtk::Label| l.text() == expected).is_some());
            }
            let field = |hint: &str| {
                find(d.upcast_ref(), &|e: &gtk::Entry| {
                    e.placeholder_text().as_deref() == Some(hint)
                })
                .unwrap()
            };
            mode.set_selected(1);
            field("Digits").set_text("3");
            field("Step").set_text("2");
            field("Suffix").set_text("-final");
            wait_for(|| apply.is_sensitive());
            for name in ["Photo-005-new-1-final.txt", "Photo-007-new-2-final.txt"] {
                wait_for(|| find(d.upcast_ref(), &|l: &gtk::Label| l.text() == name).is_some());
            }
            // A new occupant invalidates the reviewed plan before any job starts.
            let occupied = folder.join("Photo-007-new-2-final.txt");
            fs::write(&occupied, b"occupied").unwrap();
            d.response(gtk::ResponseType::Accept);
            let filter = find(d.upcast_ref(), &|_: &gtk::CheckButton| true).unwrap();
            wait_for(|| filter.is_sensitive());
            assert!(!apply.is_sensitive());
            assert!(jobs.snapshots().is_empty());
            filter.set_active(true);
            let rows = find(d.upcast_ref(), &|_: &gtk::ColumnView| true).unwrap();
            assert_eq!(rows.model().unwrap().n_items(), 1);
            wait_for(|| {
                find(d.upcast_ref(), &|l: &gtk::Label| {
                    l.text() == "Name already exists"
                })
                .is_some()
            });
            assert_eq!(fs::read(&occupied).unwrap(), b"occupied");
            fs::remove_file(occupied).unwrap();
            field("Suffix").set_text("-ok");
            wait_for(|| apply.is_sensitive());
            assert_eq!(rows.model().unwrap().n_items(), 2);
            assert!(!filter.is_active());
            field("Digits").set_text("100");
            assert_eq!(
                field("Digits").text(),
                "100",
                "Never silently truncate invalid numeric input"
            );
            d.response(gtk::ResponseType::Apply);
            wait_for(|| {
                find(d.upcast_ref(), &|l: &gtk::Label| {
                    l.text().contains("Digits must")
                })
                .is_some()
            });
            assert!(!apply.is_sensitive());
            field("Digits").set_text("1");
            start.set_text("bad");
            assert!(!apply.is_sensitive());
            d.response(gtk::ResponseType::Apply);
            wait_for(|| {
                find(d.upcast_ref(), &|l: &gtk::Label| {
                    l.text().contains("Start at must")
                })
                .is_some()
            });
            assert!(!apply.is_sensitive());
            mode.set_selected(0);
            replacement.set_text("other");
            assert!(!apply.is_sensitive());
            d.response(gtk::ResponseType::Cancel);
            wait_for(|| !d.is_mapped());
            assert!(first.exists() && second.exists() && jobs.snapshots().is_empty());

            list.activate_action("win.rename", None).unwrap();
            let (d, _, _) = edit();
            fs::rename(&second, folder.join("moved")).unwrap();
            fs::write(&second, b"replacement").unwrap();
            d.response(gtk::ResponseType::Accept);
            wait_for(|| {
                find(d.upcast_ref(), &|l: &gtk::Label| {
                    l.text().contains("changed")
                })
                .is_some()
            });
            assert!(jobs.snapshots().is_empty());
            assert_eq!(fs::read(&first).unwrap(), b"first");
            assert_eq!(fs::read(&second).unwrap(), b"replacement");
            d.response(gtk::ResponseType::Cancel);
            wait_for(|| !d.is_mapped() && dir.n_items() == 3);
            selection.select_all();
            list.activate_action("win.rename", None).unwrap();
            let (d, _, _) = edit();
            d.response(gtk::ResponseType::Accept);
            wait_for(|| !d.is_mapped() && jobs.is_idle() && !jobs.snapshots().is_empty());
            assert_eq!(jobs.snapshots()[0].completed, 2);
            assert_eq!(fs::read(folder.join("new-1.txt")).unwrap(), b"first");
            assert_eq!(fs::read(folder.join("new-2.txt")).unwrap(), b"replacement");
            assert_eq!(fs::read(folder.join("moved")).unwrap(), b"second");
            window.close();
        },
    );
}

fn selected(root: &Path, names: &[&str]) -> Vec<RenameSource> {
    names
        .iter()
        .map(|name| {
            let path = root.join(name);
            fs::write(&path, name.as_bytes()).unwrap();
            RenameSource::read(path).unwrap()
        })
        .collect()
}

fn preview(sources: &[RenameSource], pattern: &Pattern) -> std::sync::Arc<Preview> {
    std::sync::Arc::new(
        Preview::build(
            std::sync::Arc::new(sources.to_vec()),
            pattern,
            &false.into(),
        )
        .unwrap(),
    )
}

fn numbered(prefix: &str, start: usize) -> Pattern {
    Pattern {
        prefix: prefix.into(),
        number: Some(Number {
            start,
            step: 1,
            width: 1,
            position: Position::Instead,
            separator: String::new(),
        }),
        ..Pattern::default()
    }
}

#[test]
fn cancelled_scans_stop_before_the_next_file() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let files = tempfile::tempdir().unwrap();
    let sources = selected(files.path(), &["a", "b", "c"]);
    let inspected = std::cell::Cell::new(0);
    let result = super::read_sources(
        sources.iter().map(|s| {
            inspected.set(inspected.get() + 1);
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            s.path.clone()
        }),
        &cancel,
    );
    assert!(result.is_err());
    assert_eq!(inspected.get(), 1);
    assert!(Preview::build(std::sync::Arc::new(sources), &numbered("x", 0), &cancel).is_none());
}

#[test]
fn undo_warning_counts_changes_only() {
    let root = tempfile::tempdir().unwrap();
    let sources = (0..=crate::undo::MAX_ITEMS)
        .map(|n| {
            let path = root.path().join(format!("file-{n}"));
            fs::write(&path, []).unwrap();
            RenameSource::read(path).unwrap()
        })
        .collect::<Vec<_>>();
    let plan = replace(&sources, "file", "sample");
    assert!(
        plan.summary()
            .contains(&format!("last {}", crate::undo::MAX_ITEMS))
    );
    let mut mixed = sources.clone();
    mixed[0] = selected(root.path(), &["unchanged"]).pop().unwrap();
    assert!(!replace(&mixed, "file", "sample").summary().contains("Undo"));
}

#[test]
fn last_conflict_retains_both_names_and_blocks_the_batch() {
    let root = tempfile::tempdir().unwrap();
    let sources = (0..500)
        .map(|n| {
            let path = root.path().join(format!("old-{n}"));
            fs::write(&path, []).unwrap();
            RenameSource::read(path).unwrap()
        })
        .collect::<Vec<_>>();
    fs::write(root.path().join("new-499"), b"existing").unwrap();
    let plan = replace(&sources, "old", "new");
    assert_eq!(plan.conflicts, [499]);
    assert_eq!(plan.rows[499].name, "new-499");
    assert!(plan.rows[499].error.as_deref().unwrap().contains("exists"));
    assert!(!plan.can_apply());
}

fn replace(sources: &[RenameSource], from: &str, to: &str) -> std::sync::Arc<Preview> {
    preview(
        sources,
        &Pattern {
            find: from.to_owned(),
            replace: to.to_owned(),
            ..Pattern::default()
        },
    )
}

#[test]
fn refuses_duplicate_existing_or_invalid_targets_before_work_starts() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let sources = selected(folder, &["aab", "ab"]);
    let duplicate = replace(&sources, "a", "");
    assert_eq!(
        duplicate.conflicts.len(),
        2,
        "both rows must flag duplicate target b"
    );
    let overlapping = replace(&sources, "aa", "a");
    assert!(!overlapping.conflicts.is_empty() && overlapping.summary().contains("swap"));
    symlink("missing", folder.join("bb")).unwrap();
    assert_eq!(
        replace(&sources, "a", "b").conflicts.len(),
        1,
        "dangling symlink is occupied"
    );
    for invalid in [
        "",
        ".",
        "..",
        "ambiguous/",
        "../escape",
        "\0",
        "a".repeat(256).as_str(),
    ] {
        assert!(
            !replace(&sources, "aab", invalid).conflicts.is_empty(),
            "{invalid:?}"
        );
    }
    assert_eq!(fs::read(folder.join("ab")).unwrap(), b"ab");
    assert_eq!(
        fs::read_link(folder.join("bb")).unwrap(),
        Path::new("missing")
    );
}

fn idle(jobs: &Jobs) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !jobs.is_idle() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn numbering_keeps_file_extensions_and_rejects_swaps() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let mut sources = selected(folder, &["photo2.jpg", "photo1.jpg"]);
    let rule = numbered("photo", 1);
    assert_eq!(preview(&sources, &rule).conflicts.len(), 2);
    let dotted = folder.join("folder.old");
    fs::create_dir(&dotted).unwrap();
    sources.push(RenameSource::read(dotted).unwrap());
    let proposal = preview(&sources, &numbered("Shot-", 8));
    assert!(proposal.conflicts.is_empty());
    let items = proposal.into_items().collect::<Vec<_>>();
    assert_eq!(items[0].1, folder.join("Shot-8.jpg"));
    assert_eq!(items[1].1, folder.join("Shot-9.jpg"));
    assert_eq!(items[2].1, folder.join("Shot-10"));
}

#[test]
fn races_preserve_new_files_and_only_successes_are_undoable() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let mut sources = selected(folder, &["old-collision", "old-replaced"]);
    let raw = folder.join(OsStr::from_bytes(b"old-\xff"));
    let renamed = folder.join(OsStr::from_bytes(b"new-\xff"));
    symlink("unavailable", &raw).unwrap();
    sources.push(RenameSource::read(raw.clone()).unwrap());
    let plan = replace(&sources, "old", "new");
    assert_eq!(plan.conflicts.len(), 0);
    fs::write(folder.join("new-collision"), b"occupied").unwrap();
    fs::rename(folder.join("old-replaced"), folder.join("moved")).unwrap();
    fs::write(folder.join("old-replaced"), b"unrelated").unwrap();
    let jobs = Jobs::default();
    let id = jobs.enqueue_renames(plan.into_items()).unwrap();
    idle(&jobs);
    let snapshot = &jobs.snapshots()[0];
    assert_eq!((snapshot.completed, snapshot.failed), (1, 2));
    let errors = jobs.errors(id, 0, 3);
    assert_eq!(errors[0].0, folder.join("old-collision"));
    assert_eq!(errors[1].0, folder.join("old-replaced"));
    assert_eq!(fs::read(folder.join("new-collision")).unwrap(), b"occupied");
    assert_eq!(
        fs::read(folder.join("old-collision")).unwrap(),
        b"old-collision"
    );
    assert_eq!(fs::read(folder.join("old-replaced")).unwrap(), b"unrelated");
    assert_eq!(fs::read(folder.join("moved")).unwrap(), b"old-replaced");
    assert!(!folder.join("new-replaced").exists());
    assert_eq!(fs::read_link(&renamed).unwrap(), Path::new("unavailable"));
    let undo = jobs.latest_undo().unwrap();
    assert_eq!(undo.len(), 1);
    jobs.undo(&undo).unwrap();
    idle(&jobs);
    assert_eq!(fs::read_link(&raw).unwrap(), Path::new("unavailable"));
}

#[test]
fn cancelling_while_resolving_the_next_name_leaves_the_rest_alone() {
    use std::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let sources = selected(folder, &["a1", "a2", "a3"]);
    let (stop, stopped) = mpsc::channel();
    let (resume, go) = mpsc::channel();
    let iter = replace(&sources, "a", "b")
        .into_items()
        .inspect(move |(source, _)| {
            if source.path.ends_with("a2") {
                stop.send(()).unwrap();
                go.recv_timeout(std::time::Duration::from_secs(6)).unwrap();
            }
        });
    let jobs = Jobs::default();
    let id = jobs.enqueue_renames(iter).unwrap();
    stopped
        .recv_timeout(std::time::Duration::from_secs(6))
        .unwrap();
    jobs.cancel(id);
    resume.send(()).unwrap();
    idle(&jobs);
    let snapshot = &jobs.snapshots()[0];
    assert_eq!(
        (snapshot.completed, snapshot.failed, snapshot.cancelled),
        (1, 0, true)
    );
    assert_eq!(fs::read(folder.join("b1")).unwrap(), b"a1");
    for name in ["a2", "a3"] {
        assert_eq!(fs::read(folder.join(name)).unwrap(), name.as_bytes());
    }
}

#[test]
fn permission_change_mid_batch_is_reported_without_losing_the_success() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid takes no arguments. Root bypasses write restrictions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    fs::write(folder.join("a1"), b"a1").unwrap();
    fs::write(folder.join("a2"), b"a2").unwrap();
    fs::set_permissions(folder.join("a1"), fs::Permissions::from_mode(0o444)).unwrap();
    let sources = ["a1", "a2"].map(|name| RenameSource::read(folder.join(name)).unwrap());
    let iter = replace(&sources, "a", "b")
        .into_items()
        .inspect(|(source, _)| {
            if source.path.ends_with("a2") {
                fs::set_permissions(
                    source.path.parent().unwrap(),
                    fs::Permissions::from_mode(0o555),
                )
                .unwrap();
            }
        });
    let jobs = Jobs::default();
    let id = jobs.enqueue_renames(iter).unwrap();
    idle(&jobs);
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    let snapshot = &jobs.snapshots()[0];
    assert_eq!((snapshot.completed, snapshot.failed), (1, 1));
    assert_eq!(jobs.errors(id, 0, 2)[0].0, folder.join("a2"));
    assert_eq!(fs::read(folder.join("b1")).unwrap(), b"a1");
    assert_eq!(fs::read(folder.join("a2")).unwrap(), b"a2");
}

#[test]
fn case_only_targets_require_distinguishable_names_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let sources = selected(folder, &["xPhoto", "xxphoto"]);
    let distinct = replace(&sources, "x", "");
    assert_eq!(distinct.conflicts.len(), 0);
    assert_eq!(distinct.changed.len(), 2);

    // Simulate a directory where both spellings resolve to the same file.
    // No case-insensitive mount is needed for this conservative check.
    for source in &sources {
        let mut alternate = source
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        alternate.replace_range(0..1, "X");
        fs::hard_link(&source.path, folder.join(alternate)).unwrap();
    }
    let reread = sources
        .into_iter()
        .map(|s| RenameSource::read(s.path).unwrap())
        .collect::<Vec<_>>();
    let ambiguous = replace(&reread, "x", "");
    assert_eq!(ambiguous.conflicts.len(), 2);
    assert!(ambiguous.summary().contains("case"));
    assert!(ambiguous.changed.is_empty());
    assert!(!folder.join("Photo").exists());
    assert!(!folder.join("photo").exists());
}
