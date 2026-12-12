//! A recursive search has its own worker and result model. The ordinary
//! filename filter never starts a walk or replaces the directory snapshot.
use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{TryRecvError, sync_channel},
    time::Duration,
};

use gtk::{gio, glib, prelude::*};

use crate::{Directory, directory::matches_filename, scan::hidden_names};

/// Return the number of inaccessible entries. Keep paths rather than open
/// directories on the stack so a deep tree cannot exhaust file descriptors.
fn walk(
    root: PathBuf,
    text: &str,
    show_hidden: bool,
    cancel: &gio::Cancellable,
    mut found: impl FnMut(PathBuf) -> bool,
) -> usize {
    let query = glib::casefold(text);
    if query.is_empty() {
        return 0;
    }
    let mut pending = vec![root];
    let mut visited = HashSet::new();
    let mut skipped = 0;
    while let Some(folder) = pending.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(metadata) = folder.metadata() else {
            skipped += 1;
            continue;
        };
        // Bind mounts can also point back to a previously visited ancestor.
        if !visited.insert((metadata.dev(), metadata.ino())) {
            continue;
        }
        let Ok(children) = fs::read_dir(&folder) else {
            skipped += 1;
            continue;
        };
        let hidden = if show_hidden {
            HashSet::new()
        } else if let Ok(names) = hidden_names(&folder, cancel) {
            names
        } else {
            break; // cancelled while reading a manifest
        };
        for child in children {
            if cancel.is_cancelled() {
                return skipped;
            }
            let Ok(child) = child else {
                skipped += 1;
                continue;
            };
            let name = child.file_name();
            if !show_hidden && (name.as_bytes().starts_with(b".") || hidden.contains(&name)) {
                continue;
            }
            // DirEntry::file_type does not follow symlinks. A link can be a
            // match itself, but cannot introduce an extra subtree.
            match child.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(child.path()),
                Err(_) => {
                    skipped += 1;
                    continue;
                }
                _ => {}
            }
            if matches_filename(&glib::filename_display_name(&name), &query) && !found(child.path())
            {
                return skipped;
            }
        }
    }
    skipped
}

struct Search {
    root: PathBuf,
    active: RefCell<Option<gio::Cancellable>>,
    results: gio::ListStore,
    status: gtk::Label,
    stop: gtk::Button,
}

impl Search {
    fn cancel(&self) {
        if let Some(cancel) = self.active.take() {
            cancel.cancel();
            self.stop.set_sensitive(false);
            self.status.set_label("Search cancelled");
        }
    }

    fn start(self: &Rc<Self>, text: &str, show_hidden: bool) {
        self.cancel();
        self.results.remove_all();
        if text.is_empty() {
            self.status.set_label("Enter part of a filename");
            return;
        }
        self.status.set_label("Searching…");
        self.stop.set_sensitive(true);
        let cancel = gio::Cancellable::new();
        self.active.replace(Some(cancel.clone()));
        let worker_cancel = cancel.clone();
        let search = self.clone();
        let root = self.root.clone();
        let query = text.to_owned();
        glib::spawn_future_local(async move {
            // Invalidate the previous stream immediately, but let rapid edits
            // settle before dispatching another filesystem walk.
            glib::timeout_future(Duration::from_millis(150)).await;
            if cancel.is_cancelled() {
                return;
            }
            let (send, receive) = sync_channel(1024);
            let worker = gio::spawn_blocking(move || {
                walk(root, &query, show_hidden, &worker_cancel, |path| {
                    send.send(path).is_ok()
                })
            });
            // Limit GTK work per frame. Dropping this run's receiver also
            // wakes a worker blocked by the bounded queue on cancellation.
            loop {
                glib::timeout_future(Duration::from_millis(16)).await;
                if cancel.is_cancelled() {
                    return;
                }
                let mut rows = Vec::new();
                let mut finished = false;
                for _ in 0..512 {
                    match receive.try_recv() {
                        Ok(path) => rows.push(glib::BoxedAnyObject::new(path)),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            finished = true;
                            break;
                        }
                    }
                }
                if !rows.is_empty() {
                    search.results.extend_from_slice(&rows);
                    search
                        .status
                        .set_label(&format!("Searching… {} found", search.results.n_items()));
                }
                if finished {
                    break;
                }
            }
            let skipped = worker.await;
            if cancel.is_cancelled() {
                return;
            }
            search.active.take();
            search.stop.set_sensitive(false);
            let count = search.results.n_items();
            let message = match skipped {
                Ok(0) if count == 0 => "No matches".to_string(),
                Ok(0) => format!("{count} found"),
                Ok(n) => format!("{count} found, {n} inaccessible items skipped"),
                Err(_) => "Search failed".to_string(),
            };
            search.status.set_label(&message);
        });
    }
}

fn result_rows() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let label = gtk::Label::builder()
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(8)
            .margin_end(8)
            .xalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let row = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let path = row.borrow::<PathBuf>();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        let name = glib::filename_display_name(path.file_name().unwrap());
        let parent = glib::filename_display_name(path.parent().unwrap());
        label.set_label(&format!("{name}\n{parent}"));
        label.set_tooltip_text(Some(&glib::filename_display_name(&*path)));
    });
    factory
}

fn dialog(
    window: &gtk::ApplicationWindow,
    root: PathBuf,
    initial: &str,
    hidden: &gtk::ToggleButton,
    reveal: impl Fn(&Path) + 'static,
) -> gtk::Window {
    let dialog = gtk::Window::builder()
        .title("Search Subfolders")
        .transient_for(window)
        .destroy_with_parent(true)
        .default_width(580)
        .default_height(440)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    dialog.set_child(Some(&content));
    let location = gtk::Label::builder()
        .label(glib::filename_display_name(&root))
        .xalign(0.)
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    content.append(&location);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let entry = gtk::SearchEntry::builder()
        .hexpand(true)
        .placeholder_text("Search by name")
        .build();
    let show_hidden = gtk::CheckButton::with_label("Show hidden");
    hidden
        .bind_property("active", &show_hidden, "active")
        .bidirectional()
        .sync_create()
        .build();
    let stop = gtk::Button::with_label("Cancel");
    stop.set_sensitive(false);
    controls.append(&entry);
    controls.append(&show_hidden);
    controls.append(&stop);
    content.append(&controls);
    let results = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(results.clone()));
    let list = gtk::ListView::new(Some(selection.clone()), Some(result_rows()));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    content.append(&scroll);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let status = gtk::Label::builder()
        .xalign(0.)
        .hexpand(true)
        .label("Enter part of a filename")
        .build();
    let show = gtk::Button::with_label("Show in Folder");
    show.set_sensitive(false);
    footer.append(&status);
    footer.append(&show);
    content.append(&footer);

    let search = Rc::new(Search {
        root,
        active: RefCell::default(),
        status,
        stop,
        results,
    });
    search.stop.connect_clicked(glib::clone!(
        #[weak]
        search,
        move |_| search.cancel()
    ));
    dialog.connect_unrealize(glib::clone!(
        #[strong]
        search,
        move |_| search.cancel()
    ));
    entry.connect_changed(glib::clone!(
        #[strong]
        search,
        #[weak]
        show_hidden,
        move |entry| search.start(&entry.text(), show_hidden.is_active())
    ));
    show_hidden.connect_toggled(glib::clone!(
        #[weak]
        entry,
        move |button| search.start(&entry.text(), button.is_active())
    ));
    entry.connect_stop_search(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.close()
    ));
    selection.connect_selected_notify(glib::clone!(
        #[weak]
        show,
        move |model| show.set_sensitive(model.selected_item().is_some())
    ));
    show.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        selection,
        move |_| {
            if let Some(row) = selection
                .selected_item()
                .and_downcast::<glib::BoxedAnyObject>()
            {
                dialog.close();
                reveal(&row.borrow::<PathBuf>());
            }
        }
    ));
    list.connect_activate(move |_, position| {
        selection.set_selected(position);
        show.emit_clicked();
    });
    entry.set_text(initial);
    gtk::prelude::GtkWindowExt::set_focus(&dialog, Some(&entry));
    dialog
}

pub(super) fn install(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    controls: &gtk::Box,
    directory: &Directory,
    hidden: &gtk::ToggleButton,
    reveal: impl Fn(&Path) + 'static,
) {
    let action = gio::SimpleAction::new("search-subfolders", None);
    let current = Rc::new(glib::WeakRef::<gtk::Window>::new());
    directory.watch_folder(glib::clone!(
        #[weak]
        action,
        #[strong]
        current,
        move |directory| {
            if let Some(dialog) = current.upgrade().filter(|dialog| dialog.is_visible()) {
                dialog.close();
            }
            action.set_enabled(directory.file().is_some_and(|file| file.is_native()));
        }
    ));
    let reveal = Rc::new(reveal);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        #[weak]
        directory,
        #[weak]
        hidden,
        move |_, _| {
            if let Some(dialog) = current.upgrade().filter(|dialog| dialog.is_visible()) {
                dialog.present();
            } else if let Some(root) = directory.file().and_then(|folder| folder.path()) {
                let reveal = reveal.clone();
                let dialog = dialog(
                    &window,
                    root,
                    &directory.filter_text(),
                    &hidden,
                    move |path| reveal(path),
                );
                current.set(Some(&dialog));
                dialog.present();
            }
        }
    ));
    actions.add_action(&action);
    app.set_accels_for_action("win.search-subfolders", &["<Control><Shift>f"]);
    let button: gtk::Button =
        crate::tool_button("Search Subfolders (Ctrl+Shift+F)", "system-search-symbolic");
    button.set_action_name(Some("win.search-subfolders"));
    controls.insert_child_after(&button, Some(hidden));
}

#[cfg(test)]
mod tests;
