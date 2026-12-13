use super::{Pattern, Preview, RenameSource};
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
                let view = find(d.upcast_ref(), &|_: &gtk::TextView| true).unwrap();
                field("Find").set_text("old");
                let replacement = field("Replace with");
                replacement.set_text("new");
                assert!(!apply.is_sensitive());
                wait_for(|| preview.is_sensitive());
                d.response(gtk::ResponseType::Apply);
                wait_for(|| apply.is_sensitive());
                let text = view.buffer().text(
                    &view.buffer().start_iter(),
                    &view.buffer().end_iter(),
                    false,
                );
                for name in ["old-1.txt", "new-1.txt", "old-2.txt", "new-2.txt"] {
                    assert!(text.contains(name));
                }
                (d, apply, replacement)
            };
            let (d, apply, replacement) = edit();
            let mode =
                find(d.upcast_ref(), &|_: &gtk::DropDown| true).expect("numbering available");
            mode.set_selected(1);
            assert!(!apply.is_sensitive());
            let prefix = find(d.upcast_ref(), &|e: &gtk::Entry| {
                e.placeholder_text().as_deref() == Some("Prefix")
            })
            .unwrap();
            prefix.set_text("Photo-");
            let start = find(d.upcast_ref(), &|_: &gtk::SpinButton| true).unwrap();
            start.set_value(5.);
            d.response(gtk::ResponseType::Apply);
            wait_for(|| apply.is_sensitive());
            let view = find(d.upcast_ref(), &|_: &gtk::TextView| true).unwrap();
            let text = view.buffer().text(
                &view.buffer().start_iter(),
                &view.buffer().end_iter(),
                false,
            );
            assert!(text.contains("Photo-5.txt") && text.contains("Photo-6.txt"));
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

fn replace(sources: &[RenameSource], from: &str, to: &str) -> Preview {
    Preview::build(
        sources,
        &Pattern::Replace {
            find: from.to_owned(),
            replace: to.to_owned(),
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
        duplicate.invalid, 2,
        "both rows must flag duplicate target b"
    );
    let overlapping = replace(&sources, "aa", "a");
    assert!(overlapping.invalid > 0 && overlapping.text.contains("swap"));
    symlink("missing", folder.join("bb")).unwrap();
    assert_eq!(
        replace(&sources, "a", "b").invalid,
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
        assert!(replace(&sources, "aab", invalid).invalid > 0, "{invalid:?}");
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
    let rule = Pattern::Number {
        prefix: "photo".into(),
        start: 1,
    };
    assert_eq!(Preview::build(&sources, &rule).invalid, 2);
    let dotted = folder.join("folder.old");
    fs::create_dir(&dotted).unwrap();
    sources.push(RenameSource::read(dotted).unwrap());
    let proposal = Preview::build(
        &sources,
        &Pattern::Number {
            prefix: "Shot-".into(),
            start: 8,
        },
    );
    assert_eq!(proposal.invalid, 0);
    assert_eq!(proposal.items[0].1, folder.join("Shot-8.jpg"));
    assert_eq!(proposal.items[1].1, folder.join("Shot-9.jpg"));
    assert_eq!(proposal.items[2].1, folder.join("Shot-10"));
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
    assert_eq!(plan.invalid, 0);
    fs::write(folder.join("new-collision"), b"occupied").unwrap();
    fs::rename(folder.join("old-replaced"), folder.join("moved")).unwrap();
    fs::write(folder.join("old-replaced"), b"unrelated").unwrap();
    let jobs = Jobs::default();
    let id = jobs.enqueue_renames(plan.items.into_iter()).unwrap();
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
        .items
        .into_iter()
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
        .items
        .into_iter()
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
    assert_eq!(distinct.invalid, 0);
    assert_eq!(distinct.items.len(), 2);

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
    assert_eq!(ambiguous.invalid, 2);
    assert!(ambiguous.text.contains("case"));
    assert!(ambiguous.items.is_empty());
    assert!(!folder.join("Photo").exists());
    assert!(!folder.join("photo").exists());
}
