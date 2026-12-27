use std::{
    ffi::OsStr,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::Path,
};

use crate::{
    Directory,
    jobs::Jobs,
    tests::{find, wait_for},
};
use gtk::{gdk, gio, glib, prelude::*};

fn browser(folder: &Path, check: impl FnOnce(&gtk::ListView, &Directory, &Jobs)) {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.SiblingsTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let jobs = Jobs::default();
    let dir = Directory::for_folder(&gio::File::for_path(folder));
    let tabs = crate::show_browser(&app, dir.clone(), &jobs);
    wait_for(|| dir.is_ready());
    let window = app.active_window().unwrap();
    check(&tabs.initial_page().list, &dir, &jobs);
    window.close();
}

// Exercise the row hit test for secondary clicks and the keyboard focus path.
fn choose(list: &gtk::ListView, filename: &str, keyboard: bool, action: &str) {
    let label = || {
        find(list.upcast_ref(), &|l: &gtk::Label| {
            l.is_mapped() && l.width() > 0 && l.text() == filename
        })
    };
    wait_for(|| label().is_some());
    let label = label().unwrap();
    let all = list.observe_controllers();
    let controllers = || all.iter::<glib::Object>().flatten();
    if keyboard {
        let mut row = label.upcast::<gtk::Widget>();
        while row.parent().as_ref() != Some(list.upcast_ref()) {
            row = row.parent().unwrap();
        }
        let root = list.root().unwrap();
        root.set_focus(gtk::Widget::NONE);
        assert!(row.grab_focus());
        assert!(
            list.focus_child().as_ref() == Some(&row),
            "focus on {filename} for {action}"
        );
        assert!(
            controllers()
                .filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok())
                .filter(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
                .any(|c| c.emit_by_name::<bool>(
                    "key-pressed",
                    &[&gdk::Key::F10, &0u32, &gdk::ModifierType::SHIFT_MASK]
                ))
        );
    } else {
        let bounds = label.compute_bounds(list).unwrap();
        let x = f64::from(bounds.x() + bounds.width() / 2.);
        let y = f64::from(bounds.y() + bounds.height() / 2.);
        let click = controllers()
            .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
            .find(|c| c.button() == gdk::BUTTON_SECONDARY)
            .unwrap();
        click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
    }
    let menu = find(list.upcast_ref(), &|menu: &gtk::PopoverMenu| {
        menu.is_visible()
    })
    .unwrap();
    let item = find(menu.upcast_ref(), &|w: &gtk::Widget| {
        w.property::<gtk::AccessibleRole>("accessible-role") == gtk::AccessibleRole::MenuItem
            && find(w, &|l: &gtk::Label| l.text() == action).is_some()
    })
    .unwrap_or_else(|| panic!("missing {action} on {filename}"));
    assert!(item.activate());
    wait_for(|| menu.parent().is_none());
}

fn preview(title: &str) -> gtk::Dialog {
    let dialog = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.is_mapped() && d.title().as_deref() == Some(title))
    };
    wait_for(|| dialog().is_some());
    dialog().unwrap()
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn show_target_reveals_relative_links_and_reports_failures_inline() {
    crate::tests::in_private_trash_session(
        "siblings::tests::show_target_reveals_relative_links_and_reports_failures_inline",
        |home| {
            use rustix::fs::inotify;
            let folder = home.join("folder");
            fs::create_dir(&folder).unwrap();
            let raw = OsStr::from_bytes(b".target-\xff");
            let target = home.join(raw);
            fs::write(&target, b"#!/bin/sh\ntouch \"$HOME/executed\"\n").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
            let relative = Path::new("..").join(raw);
            let link = folder.join("link");
            symlink(&relative, &link).unwrap();
            let identity = || {
                let meta = fs::symlink_metadata(&link).unwrap();
                (meta.ino(), meta.ctime(), meta.ctime_nsec())
            };
            let original = identity();
            symlink("no such file", folder.join("dangling")).unwrap();
            symlink("loop", folder.join("loop")).unwrap();
            fs::write(folder.join("same"), b"visible").unwrap();
            symlink("same", folder.join("sibling")).unwrap();
            let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&reads, &target, inotify::WatchFlags::ACCESS).unwrap();
            browser(&folder, |list, dir, _| {
                for (name, message) in [("dangling", "missing"), ("loop", "loop")] {
                    choose(list, name, true, "Show Target");
                    wait_for(|| dir.status().contains(message));
                    assert_eq!(dir.file().unwrap().path().unwrap(), folder);
                }
                choose(list, "sibling", true, "Show Target");
                wait_for(|| {
                    let selected = dir.selection_model().selection();
                    selected.size() == 1
                        && dir.file_at(selected.minimum()).and_then(|f| f.path())
                            == Some(folder.join("same"))
                });
                assert_eq!(dir.status(), "5 items");
                for keyboard in [false, true] {
                    choose(list, "link", keyboard, "Show Target");
                    wait_for(|| {
                        let selected = dir.selection_model().selection();
                        selected.size() == 1
                            && dir
                                .file_at(selected.minimum())
                                .and_then(|f| f.path())
                                .as_ref()
                                == Some(&target)
                    });
                    assert_eq!(dir.file().unwrap().path().unwrap(), home);
                    assert_eq!(fs::read_link(&link).unwrap(), relative);
                    assert_eq!(identity(), original);
                    list.activate_action("win.back", None).unwrap();
                    wait_for(|| dir.is_ready() && dir.file().unwrap().path().unwrap() == folder);
                }
            });
            assert!(!home.join("executed").exists());
            let mut buffer = [std::mem::MaybeUninit::uninit(); 512];
            assert_eq!(
                inotify::Reader::new(&reads, &mut buffer)
                    .next()
                    .unwrap_err(),
                rustix::io::Errno::AGAIN
            );
        },
    );
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn show_target_focuses_offscreen_items_across_saved_layouts() {
    crate::tests::in_private_trash_session(
        "siblings::tests::show_target_focuses_offscreen_items_across_saved_layouts",
        |home| {
            let icons = home.join("icons");
            let details = home.join("details");
            fs::create_dir(&icons).unwrap();
            fs::create_dir(&details).unwrap();
            for index in 0..320 {
                let ext = if index < 288 { ".dat" } else { "" };
                fs::write(icons.join(format!("item-{index:04}{ext}")), []).unwrap();
            }
            for index in 0..144 {
                fs::write(details.join(format!("item-{index:04}")), []).unwrap();
            }
            let back = details.join("zz-back");
            fs::write(&back, []).unwrap();
            symlink(&back, icons.join("zy-return")).unwrap();
            let target = icons.join("zz-target.txt");
            fs::write(&target, []).unwrap();
            symlink(&target, details.join("absolute")).unwrap();
            browser(&icons, |list, dir, _| {
                let grid = || {
                    find(list.root().unwrap().upcast_ref(), &|g: &gtk::GridView| {
                        g.is_mapped()
                    })
                };
                list.activate_action("win.view", Some(&"icons".to_variant()))
                    .unwrap();
                wait_for(|| grid().is_some());
                list.activate_action("win.save-folder-view", None).unwrap();
                // The target moves from the end of the flat list to the TXT
                // heading when the saved grouping is restored.
                list.activate_action("win.group-by", Some(&"extension".to_variant()))
                    .unwrap();
                wait_for(|| dir.file_at(288).and_then(|f| f.path()).as_ref() == Some(&target));
                dir.open(&gio::File::for_path(&details));
                wait_for(|| dir.is_ready() && list.is_mapped());
                choose(list, "absolute", true, "Show Target");
                wait_for(|| {
                    dir.is_ready()
                        && grid().is_some()
                        && dir.file().unwrap().path().unwrap() == icons
                });
                let grid = grid().unwrap();
                let focused = |widget: &gtk::Widget, position, path: &Path| {
                    wait_for(|| dir.selection_model().is_selected(position));
                    assert_eq!(dir.file_at(position).unwrap().path().unwrap(), path);
                    let label = path.file_name().unwrap().to_str().unwrap();
                    wait_for(|| {
                        widget.focus_child().is_some_and(|row| {
                            find(&row, &|l: &gtk::Label| l.text() == label).is_some()
                                && row
                                    .compute_bounds(widget)
                                    .is_some_and(|r| r.y() >= 0. && r.y() < widget.height() as f32)
                        })
                    });
                };
                focused(grid.upcast_ref(), 288, &target);
                dir.selection_model().select_item(321, true);
                grid.activate_action("siblings.show-target", None).unwrap();
                wait_for(|| dir.is_ready() && list.is_mapped());
                focused(list.upcast_ref(), 145, &back);
            });
        },
    );
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn generated_names_are_reviewed_before_queueing() {
    crate::tests::in_private_trash_session(
        "siblings::tests::generated_names_are_reviewed_before_queueing",
        |home| {
            fs::write(home.join("notes.txt"), b"original").unwrap();
            symlink("missing", home.join("Copy of notes.txt")).unwrap();
            browser(home, |list, _, jobs| {
                for (title, output, accept) in [
                    ("Duplicate", "Copy 2 of notes.txt", false),
                    ("Duplicate", "Copy 2 of notes.txt", true),
                    ("Create Symbolic Link", "Link to notes.txt", true),
                ] {
                    choose(list, "notes.txt", true, title);
                    let dialog = preview(title);
                    assert!(
                        find(dialog.upcast_ref(), &|l: &gtk::Label| l
                            .text()
                            .contains("Undo can cover"))
                        .is_none()
                    );
                    let names = find(dialog.upcast_ref(), &|_: &gtk::TextView| true).unwrap();
                    assert!(!names.accepts_tab());
                    let scroll = names
                        .parent()
                        .and_downcast::<gtk::ScrolledWindow>()
                        .unwrap();
                    assert!(scroll.min_content_width() <= 300);
                    let buffer = names.buffer();
                    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                    assert!(text.contains(output));
                    assert!(fs::symlink_metadata(home.join(output)).is_err());
                    if !accept {
                        dialog.response(gtk::ResponseType::Cancel);
                        wait_for(|| !dialog.is_mapped());
                        assert!(jobs.snapshots().is_empty());
                        continue;
                    }
                    let count = jobs.snapshots().len();
                    dialog.response(gtk::ResponseType::Accept);
                    wait_for(|| jobs.snapshots().len() > count && jobs.is_idle());
                    assert_eq!(jobs.snapshots()[count].completed, 1);
                    let operations =
                        find(list.root().unwrap().upcast_ref(), &|b: &gtk::MenuButton| {
                            b.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
                        })
                        .unwrap();
                    operations.popdown();
                    wait_for(|| !operations.popover().is_some_and(|p| p.is_mapped()));
                }
            });
            assert_eq!(
                fs::read_link(home.join("Copy of notes.txt")).unwrap(),
                Path::new("missing")
            );
            assert_eq!(
                fs::read(home.join("Copy 2 of notes.txt")).unwrap(),
                b"original"
            );
            assert_eq!(
                fs::read_link(home.join("Link to notes.txt")).unwrap(),
                Path::new("notes.txt")
            );
        },
    );
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn duplicate_batch_preserves_raw_names_and_skips_failures() {
    crate::tests::in_private_trash_session(
        "siblings::tests::duplicate_batch_preserves_raw_names_and_skips_failures",
        |home| {
            let raw = OsStr::from_bytes(b"raw-\xff");
            fs::write(home.join(raw), b"raw").unwrap();
            fs::create_dir(home.join("folder")).unwrap();
            fs::write(home.join("folder/inside"), b"nested").unwrap();
            symlink("..", home.join("folder/parent")).unwrap();
            symlink("missing", home.join("broken")).unwrap();
            for name in ["replaced", "occupied", "private"] {
                fs::write(home.join(name), b"old").unwrap();
            }
            let private = home.join("private");
            fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
            let denied = usize::from(fs::File::open(&private).is_err());
            browser(home, |list, dir, jobs| {
                wait_for(|| dir.n_items() == 6);
                dir.selection_model().select_all();
                choose(list, "folder", false, "Duplicate");
                let dialog = preview("Duplicate");
                assert!(
                    find(dialog.upcast_ref(), &|l: &gtk::Label| l
                        .text()
                        .contains("Undo can cover up to 100"))
                    .is_some()
                );
                // Competing changes while the preview is open must not be overwritten.
                fs::write(home.join("Copy of occupied"), b"keep").unwrap();
                fs::rename(home.join("replaced"), home.join("old")).unwrap();
                fs::write(home.join("replaced"), b"new").unwrap();
                dialog.response(gtk::ResponseType::Accept);
                wait_for(|| !jobs.snapshots().is_empty() && jobs.is_idle());
                let result = &jobs.snapshots()[0];
                assert_eq!(result.total, 6);
                assert_eq!(result.failed, 2 + denied);
                assert_eq!(result.completed, 4 - denied);
                assert_eq!(result.undo_omitted, 2);
                assert_eq!(jobs.latest_undo().unwrap().len(), 2 - denied);
            });
            fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                fs::read(home.join(OsStr::from_bytes(b"Copy of raw-\xff"))).unwrap(),
                b"raw"
            );
            assert_eq!(
                fs::read(home.join("Copy of folder/inside")).unwrap(),
                b"nested"
            );
            assert_eq!(
                fs::read_link(home.join("Copy of folder/parent")).unwrap(),
                Path::new("..")
            );
            assert_eq!(
                fs::read_link(home.join("Copy of broken")).unwrap(),
                Path::new("missing")
            );
            assert_eq!(fs::read(home.join("Copy of occupied")).unwrap(), b"keep");
            assert!(!home.join("Copy 2 of occupied").exists());
            assert!(!home.join("Copy of replaced").exists());
            assert_eq!(fs::read(home.join("replaced")).unwrap(), b"new");
        },
    );
}
