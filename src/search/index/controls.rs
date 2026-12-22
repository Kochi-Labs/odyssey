//! Only an explicit user action creates a snapshot. Use the panel's existing
//! cancellation path so changing scope, location or query stops the build.
use super::{Pause, build_controlled, database, erase_db, settings};
use crate::{
    i18n::tr,
    search::{Matches, Panel, Run},
};
use gtk::{gio, glib, prelude::*};
use std::{path::PathBuf, rc::Rc, sync::Arc};

pub(in crate::search) fn install(panel: &Rc<Panel>, root: PathBuf) {
    let button = gtk::MenuButton::builder().label(tr("Text index")).build();
    let popover = gtk::Popover::new();
    popover.set_child(Some(&gtk::Spinner::new()));
    let weak = Rc::downgrade(panel);
    popover.connect_show(move |popover| {
        // Do not even open the cache until the user requests the controls.
        let actions = gtk::Box::new(gtk::Orientation::Vertical, 5);
        let pending = gtk::Spinner::builder().spinning(true).build();
        actions.append(&pending);
        popover.set_child(Some(&actions));
        let weak = weak.clone();
        let root = root.clone();
        let pop = popover.downgrade();
        glib::spawn_future_local(async move {
            let check = root.clone();
            let loaded = gio::spawn_blocking(move || {
                let base = glib::user_cache_dir();
                let eligible = settings::Policy::parse(&check, &base, "")
                    .unwrap()
                    .eligible(&check);
                settings::catalog(&base).map(|catalog| (eligible, catalog))
            })
            .await;
            let (Some(panel), Some(pop)) = (weak.upgrade(), pop.upgrade()) else {
                return;
            };
            if actions.parent().is_none() {
                return;
            }
            actions.remove(&pending);
            if let Ok(Ok((eligible, snapshots))) = loaded {
                populate(&panel, &pop, &actions, root, eligible, snapshots);
            } else {
                actions.append(&unavailable());
            }
        });
    });
    button.set_popover(Some(&popover));
    if let Some(row) = panel
        .content
        .as_ref()
        .and_then(|e| e.parent())
        .and_downcast::<gtk::Box>()
    {
        row.append(&button);
    }
}

fn unavailable() -> gtk::Label {
    gtk::Label::builder()
        .wrap(true)
        .max_width_chars(40)
        .label(tr(
            "Index unavailable. You can still search by scanning files.",
        ))
        .build()
}

fn populate(
    panel: &Rc<Panel>,
    pop: &gtk::Popover,
    actions: &gtk::Box,
    root: PathBuf,
    eligible: bool,
    mut snapshots: Vec<settings::Snapshot>,
) {
    let db = database(&glib::user_cache_dir().join("odyssey/content-v1"), &root);
    let current = snapshots
        .iter()
        .position(|entry| entry.db == db)
        .map(|i| snapshots.remove(i));
    if !eligible || current.as_ref().is_some_and(|entry| !entry.can_refresh) {
        actions.append(&unavailable());
    } else if settings::overlaps(&snapshots, &root) {
        actions.append(&gtk::Label::new(Some(&tr(
            "This folder overlaps another index.",
        ))));
    } else {
        let description = gtk::Label::builder().wrap(true).max_width_chars(40)
            .label(tr("Store a private search index of visible local text files in this folder and its subfolders. The cache contains sensitive text fragments. Rebuild to refresh it.")).build();
        actions.append(&description);
        let label = gtk::Label::builder()
            .wrap(true)
            .max_width_chars(40)
            .label(tr("Exclude files or folders (one relative path per line)"))
            .build();
        let editor = gtk::TextView::builder().accepts_tab(false).build();
        label.set_mnemonic_widget(Some(&editor));
        actions.append(&label);
        let buffer = editor.buffer();
        if let Some(entry) = &current {
            buffer.set_text(&entry.exclusions);
        }
        actions.append(
            &gtk::ScrolledWindow::builder()
                .min_content_height(60)
                .child(&editor)
                .build(),
        );
        let build = gtk::Button::with_label(&tr("Build or refresh index"));
        let error = gtk::Label::builder()
            .visible(false)
            .wrap(true)
            .max_width_chars(40)
            .label(tr("Invalid exclusions. Enter one relative path per line."))
            .build();
        actions.append(&error);
        let panel = Rc::downgrade(panel);
        let pop = pop.downgrade();
        build.connect_clicked(move |_| {
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            if settings::Policy::parse(&root, &glib::user_cache_dir(), &text).is_none() {
                error.set_visible(true);
                return;
            }
            if let (Some(pop), Some(panel)) = (pop.upgrade(), panel.upgrade()) {
                pop.popdown();
                start(&panel, Operation::Build(root.clone(), text));
            }
        });
        actions.append(&build);
    }
    if let Some(entry) = current {
        actions.append(&delete_button(panel, pop, entry));
    }
    if !snapshots.is_empty() {
        actions.append(&gtk::Label::new(Some(&tr("Other text indexes"))));
        let others = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for entry in snapshots {
            others.append(&delete_button(panel, pop, entry));
        }
        actions.append(
            &gtk::ScrolledWindow::builder()
                .propagate_natural_height(true)
                .max_content_height(150)
                .child(&others)
                .build(),
        );
    }
}

fn delete_button(panel: &Rc<Panel>, pop: &gtk::Popover, entry: settings::Snapshot) -> gtk::Button {
    let path = entry
        .root
        .as_deref()
        .unwrap_or(&entry.db)
        .display()
        .to_string();
    let button = gtk::Button::new();
    button.set_child(Some(
        &gtk::Label::builder()
            .max_width_chars(40)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .label(format!(
                "{} · {} · {}",
                tr("Delete index"),
                path,
                glib::format_size(entry.bytes)
            ))
            .build(),
    ));
    button.set_tooltip_text(Some(&path));
    let panel = Rc::downgrade(panel);
    let pop = pop.downgrade();
    button.connect_clicked(move |_| {
        if let (Some(pop), Some(panel)) = (pop.upgrade(), panel.upgrade()) {
            pop.popdown();
            start(&panel, Operation::Delete(entry.db.clone()));
        }
    });
    button
}

enum Operation {
    Build(PathBuf, String),
    Delete(PathBuf),
}

struct PauseButton(gtk::Button);
impl Drop for PauseButton {
    fn drop(&mut self) {
        if let Some(row) = self.0.parent().and_downcast::<gtk::Box>() {
            row.remove(&self.0);
        }
    }
}
fn pause_button(panel: &Panel, pause: Arc<Pause>) -> Option<PauseButton> {
    let row = panel.cancel.parent().and_downcast::<gtk::Box>()?;
    let pause_label = tr("Pause");
    let resume_label = tr("Resume");
    let button = gtk::Button::with_label(&pause_label);
    let held = std::cell::Cell::new(false);
    button.connect_clicked(move |button| {
        held.set(!held.get());
        pause.set(held.get());
        button.set_label(if held.get() {
            &resume_label
        } else {
            &pause_label
        });
    });
    row.append(&button);
    Some(PauseButton(button))
}

fn start(panel: &Rc<Panel>, operation: Operation) {
    let remove = matches!(operation, Operation::Delete(_));
    panel.stop();
    panel.results.clear();
    panel.cancel.set_sensitive(!remove);
    panel.status.set_label(&tr("Updating text index…"));
    let cancel = gio::Cancellable::new();
    let worker = cancel.clone();
    let weak = Rc::downgrade(panel);
    let pause = Arc::new(Pause::default());
    let button = if remove {
        None
    } else {
        pause_button(panel, pause.clone())
    };
    let task = glib::spawn_future_local(async move {
        let _button = button;
        let result = gio::spawn_blocking(move || {
            let base = glib::user_cache_dir();
            match operation {
                Operation::Delete(db) => erase_db(&db, &base).ok().map(|()| None),
                Operation::Build(root, exclusions) => {
                    build_controlled(&root, &base, &worker, pause, &exclusions)
                        .ok()
                        .map(Some)
                }
            }
        })
        .await;
        let Some(panel) = weak.upgrade() else { return };
        panel.active.take();
        panel.cancel.set_sensitive(false);
        let status = match result {
            Ok(Some(Some(report))) => tr("Indexed {files} · Skipped {skipped} · {size}")
                .replace("{files}", &report.files.to_string())
                .replace("{skipped}", &report.skipped.to_string())
                .replace("{size}", &glib::format_size(report.bytes)),
            Ok(Some(None)) => tr("Index deleted").to_string(),
            _ if remove => {
                tr("Cannot delete the index. Check for a running build and try again.").to_string()
            }
            _ => tr("Index unavailable. You can still search by scanning files.").to_string(),
        };
        panel.status.set_label(&status);
    });
    panel.active.replace(Some(Run {
        cancel,
        matches: Arc::new(Matches::new()),
        task,
    }));
}

#[test]
#[ignore = "requires private GTK display and D-Bus"]
fn controls_only_build_on_request_and_delete_the_snapshot() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    use std::fs;
    in_private_trash_session(
        "search::index::controls::controls_only_build_on_request_and_delete_the_snapshot",
        |home| {
            gtk::init().unwrap();
            let root = home.join("docs");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("report.txt"), "Odyssey test").unwrap();
            let panel = Panel::new(Some(gtk::SearchEntry::new()), |_| {});
            install(&panel, root.clone());
            let cache = glib::user_cache_dir();
            assert!(!cache.join("odyssey/content-v1").exists());
            fs::write(root.join("private"), "classified").unwrap();
            let menu = find(panel.widget.upcast_ref(), &|b: &gtk::MenuButton| {
                b.label().as_deref() == Some("Text index")
            })
            .unwrap();
            let pop = menu.popover().unwrap();
            let actions = gtk::Box::new(gtk::Orientation::Vertical, 5);
            pop.set_child(Some(&actions));
            populate(&panel, &pop, &actions, root.clone(), true, vec![]);
            let editor = find(actions.upcast_ref(), &|_: &gtk::TextView| true).unwrap();
            let build = find(actions.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Build or refresh index")
            })
            .unwrap();
            editor.buffer().set_text("../invalid");
            build.emit_clicked();
            assert!(panel.active.borrow().is_none());
            editor.buffer().set_text("private");
            build.emit_clicked();
            let pause = crate::tests::find(panel.widget.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Pause")
            })
            .unwrap();
            pause.emit_clicked();
            assert_eq!(pause.label().as_deref(), Some("Resume"));
            pause.emit_clicked();
            wait_for(|| panel.active.borrow().is_none());
            assert!(
                panel.status.text().contains("Indexed 1"),
                "{}",
                panel.status.text()
            );
            assert!(pause.parent().is_none());
            assert!(super::lookup(&root, &cache, "Odyssey").is_some());
            assert!(super::lookup(&root, &cache, "classified").is_none());
            let detached = home.join("detached");
            fs::rename(&root, &detached).unwrap();
            let actions = gtk::Box::new(gtk::Orientation::Vertical, 5);
            pop.set_child(Some(&actions));
            populate(
                &panel,
                &pop,
                &actions,
                home.to_owned(),
                true,
                settings::catalog(&cache).unwrap(),
            );
            let delete = find(actions.upcast_ref(), &|b: &gtk::Button| {
                b.tooltip_text().as_deref() == root.to_str()
            })
            .unwrap();
            delete.emit_clicked();
            wait_for(|| panel.active.borrow().is_none());
            assert_eq!(panel.status.text(), "Index deleted");
            assert!(settings::catalog(&cache).unwrap().is_empty());
            assert!(super::lookup(&root, &cache, "Odyssey").is_none());
            assert_eq!(
                fs::read_to_string(detached.join("report.txt")).unwrap(),
                "Odyssey test"
            );
        },
    );
}
