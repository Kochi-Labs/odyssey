//! Both scopes share a filename entry. Only recursive search creates a results
//! model or starts a worker.
mod content;
mod options;
mod results;
mod walk;
use crate::directory::{SearchOptions, SearchQuery};
use results::{Paths, Results};
#[cfg(test)]
use walk::walk;

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::Action;

use crate::Directory;

const PACKET_SIZE: usize = 512;

#[derive(Default)]
struct Pending {
    packets: Vec<Paths>,
    hits: usize,
}

// Limit the queue by hits, not packet count. A single sparse result
// in each of several directories must not stall the walker behind GTK.
struct Matches {
    pending: Mutex<Option<Pending>>,
    space: Condvar,
}

impl Matches {
    fn new() -> Self {
        Self {
            pending: Mutex::new(Some(Pending::default())),
            space: Condvar::new(),
        }
    }

    fn push(&self, paths: Paths, wake: &mpsc::UnboundedSender<()>) -> bool {
        let mut slot = self
            .space
            .wait_while(self.pending.lock().unwrap(), |slot| {
                slot.as_ref()
                    .is_some_and(|pending| pending.hits + paths.len() > 2 * PACKET_SIZE)
            })
            .unwrap();
        let Some(pending) = &mut *slot else {
            return false;
        };
        pending.hits += paths.len();
        pending.packets.push(paths);
        pending.packets.len() > 1 || wake.unbounded_send(()).is_ok()
    }

    fn take(&self) -> Vec<Paths> {
        let pending = self
            .pending
            .lock()
            .unwrap()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        self.space.notify_one();
        pending.packets
    }

    fn close(&self) {
        self.pending.lock().unwrap().take();
        self.space.notify_one();
    }
}

struct Run {
    cancel: gio::Cancellable,
    matches: Arc<Matches>,
    task: glib::JoinHandle<()>,
}

struct Panel {
    widget: gtk::Box,
    content: Option<gtk::SearchEntry>,
    list: gtk::ListView,
    results: Results,
    status: gtk::Label,
    cancel: gtk::Button,
    show: gtk::Button,
    last_edit: Cell<Option<Instant>>,
    active: RefCell<Option<Run>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Panel {
    fn stop(&self) {
        if let Some(run) = self.active.take() {
            run.cancel.cancel();
            run.matches.close();
            run.task.abort();
        }
        self.cancel.set_sensitive(false);
    }

    fn start(
        self: &Rc<Self>,
        root: gio::File,
        query: String,
        options: SearchOptions,
        hidden: bool,
    ) {
        self.stop();
        self.results.clear();
        let text = self
            .content
            .as_ref()
            .map(|entry| entry.text())
            .filter(|s| !s.is_empty());
        let searching_text = text.is_some();
        if let Some(text) = &text {
            if !root.is_native()
                || matches!(
                    options.kind,
                    crate::directory::ItemKind::Folders | crate::directory::ItemKind::Links
                )
            {
                self.status
                    .set_label("Choose Files or All items to search file contents");
                return;
            }
            if text.len() > content::MAX_QUERY {
                self.status.set_label("Use at most 4 KiB of search text");
                return;
            }
        } else if !options.active(&query) {
            self.last_edit.set(None);
            self.status.set_label(if self.content.is_some() {
                "Enter a name, text or type"
            } else {
                "Enter a name or choose a type"
            });
            return;
        }
        self.status.set_label("Searching…");
        self.cancel.set_sensitive(true);
        let cancel = gio::Cancellable::new();
        let worker_cancel = cancel.clone();
        let now = Instant::now();
        let debounce = Duration::from_millis(75);
        let rapid_edit = self
            .last_edit
            .replace(Some(now))
            .is_some_and(|last| now.duration_since(last) < debounce);
        let matches = Arc::new(Matches::new());
        let incoming = matches.clone();
        let weak = Rc::downgrade(self);
        let task = glib::spawn_future_local(async move {
            if searching_text {
                // Reading many files costs more than matching their names.
                // Let typing settle before starting any local content I/O.
                glib::timeout_future(Duration::from_millis(300)).await;
            } else if rapid_edit {
                glib::timeout_future(debounce).await;
            }
            let (wake, mut receiver) = mpsc::unbounded();
            let outgoing = incoming.clone();
            let worker = gio::spawn_blocking(move || {
                let send = |paths| outgoing.push(paths, &wake);
                let query = SearchQuery::new(&query, options);
                if root.is_native() {
                    let Some(path) = root.path() else { return 1 };
                    let Ok(mut content) = text
                        .as_deref()
                        .map(|needle| content::Filter::new(&path, needle, options.case_sensitive))
                        .transpose()
                    else {
                        return 1;
                    };
                    walk::local(path, &query, content.as_mut(), hidden, &worker_cancel, send)
                } else {
                    walk::remote_query(root, &query, hidden, &worker_cancel, send)
                }
            });
            let mut slice = Instant::now();
            let mut sparse = false;
            while receiver.next().await.is_some() {
                // Publish the first hit immediately. When each folder supplies
                // only a handful of hits, combine subsequent notifications
                // without making the worker wait for another directory.
                if sparse {
                    glib::timeout_future(Duration::from_millis(2)).await;
                }
                let Some(panel) = weak.upgrade() else { return };
                let before = panel.results.n_items();
                panel.results.append(incoming.take());
                let count = panel.results.n_items();
                sparse = before > 0 && count.saturating_sub(before) < 32;
                if count == 1 || slice.elapsed() >= Duration::from_millis(4) {
                    panel.status.set_label(&format!("Searching… {count} found"));
                    drop(panel);
                    // Let GTK service input and render between bursts.
                    glib::timeout_future_with_priority(
                        glib::Priority::DEFAULT_IDLE,
                        Duration::ZERO,
                    )
                    .await;
                    slice = Instant::now();
                }
            }
            let finished = worker.await;
            if let Some(panel) = weak.upgrade() {
                panel.active.take();
                panel.cancel.set_sensitive(false);
                let count = panel.results.n_items();
                panel.status.set_label(&match finished {
                    Ok(0) if count == 0 => "No matches".into(),
                    Ok(0) => format!("{count} found"),
                    Ok(n) if searching_text => format!("{count} found · {n} skipped"),
                    Ok(n) => format!("{count} found, {n} inaccessible items skipped"),
                    Err(_) => "Search failed".into(),
                });
            }
        });
        self.active.replace(Some(Run {
            cancel,
            matches,
            task,
        }));
    }

    fn new(content: Option<gtk::SearchEntry>, reveal: impl Fn(&Path) + 'static) -> Rc<Self> {
        let results = Results::default();
        let selection = gtk::SingleSelection::new(Some(results.clone()));
        let list = gtk::ListView::new(Some(selection.clone()), Some(result_rows()));
        list.set_widget_name("odyssey-search-results");
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_vexpand(true);
        if let Some(entry) = &content {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::with_mnemonic("_Containing text");
            label.set_mnemonic_widget(Some(entry));
            row.append(&label);
            row.append(entry);
            widget.append(&row);
        }
        widget.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        );
        let footer = gtk::Box::builder().spacing(8).margin_bottom(8).build();
        let status = gtk::Label::builder()
            .hexpand(true)
            .xalign(0.)
            .wrap(true)
            .label("Enter a name or choose a type")
            .build();
        let copy = gtk::Button::with_label("Copy Location (URI)");
        let show = gtk::Button::with_label("Show in Folder");
        let cancel = gtk::Button::with_label("Cancel");
        cancel.set_sensitive(false);
        footer.append(&status);
        footer.append(&cancel);
        footer.append(&copy);
        footer.append(&show);
        widget.append(&footer);
        let panel = Rc::new(Self {
            widget,
            content,
            list,
            results,
            status,
            cancel,
            show: show.clone(),
            last_edit: Cell::default(),
            active: RefCell::default(),
        });
        panel.cancel.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| {
                panel.stop();
                panel.last_edit.set(None);
                panel.status.set_label(&format!(
                    "Search cancelled · {} found",
                    panel.results.n_items()
                ));
            }
        ));
        for (button, sharing) in [(&copy, true), (&show, false)] {
            selection
                .bind_property("selected-item", button, "sensitive")
                .transform_to(move |_, item: Option<glib::Object>| {
                    Some(item.is_some_and(|row| {
                        !sharing
                            || row
                                .downcast_ref::<glib::BoxedAnyObject>()
                                .is_some_and(|row| result_uri(&row.borrow::<PathBuf>()).is_some())
                    }))
                })
                .sync_create()
                .build();
        }
        copy.connect_clicked(glib::clone!(
            #[weak]
            selection,
            move |button| {
                if let Some(row) = selection
                    .selected_item()
                    .and_downcast::<glib::BoxedAnyObject>()
                    && let Some(uri) = result_uri(&row.borrow::<PathBuf>())
                {
                    button.clipboard().set_text(&uri);
                }
            }
        ));
        show.connect_clicked(glib::clone!(
            #[weak]
            selection,
            move |_| {
                if let Some(row) = selection
                    .selected_item()
                    .and_downcast::<glib::BoxedAnyObject>()
                {
                    reveal(&row.borrow::<PathBuf>());
                }
            }
        ));
        panel.list.connect_activate(move |_, position| {
            selection.set_selected(position);
            show.emit_clicked();
        });
        panel
    }
}

fn result_uri(path: &Path) -> Option<glib::GString> {
    let uri = result_file(path)?.uri();
    crate::places::library::can_save(&uri).then_some(uri)
}

fn result_file(path: &Path) -> Option<gio::File> {
    if path.is_absolute() {
        Some(gio::File::for_path(path))
    } else {
        crate::places::remote_folder(path.to_str()?).ok()
    }
}

fn result_labels(path: &Path) -> (String, glib::GString) {
    if path.is_absolute() {
        let name = glib::filename_display_name(path.file_name().unwrap());
        let parent = glib::filename_display_name(path.parent().unwrap());
        return (
            format!("{name}\n{parent}"),
            glib::filename_display_name(path),
        );
    }
    // Keep the full address only for reveal. Never display credentials,
    // query strings or fragments, even in a tooltip.
    let public = crate::places::library::label_for_uri(path.to_str().unwrap_or_default());
    let label = match public.rsplit_once('/') {
        Some((parent, last)) => format!(
            "{}\n{parent}",
            crate::places::library::display_component(last)
        ),
        None => public.clone(),
    };
    (label, public.into())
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
    let utf8 = glib::filename_charsets().0;
    factory.connect_bind(move |_, item| {
        let row = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let path = row.borrow::<PathBuf>();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        // The common local UTF-8 case needs no filename conversions or
        // separate heap copies for the name, parent and tooltip.
        if utf8
            && path.is_absolute()
            && let Some(text) = path.to_str()
            && let Some((parent, name)) = text.rsplit_once('/')
        {
            let parent = if parent.is_empty() { "/" } else { parent };
            label.set_label(&format!("{name}\n{parent}"));
            label.set_tooltip_text(Some(text));
            return;
        }
        let (title, location) = result_labels(&path);
        label.set_label(&title);
        label.set_tooltip_text(Some(&location));
    });
    factory
}

pub(super) struct SearchBar {
    pub entry: gtk::SearchEntry,
    pub scope: gtk::ToggleButton,
    pub options: gtk::MenuButton,
    option_controls: std::cell::OnceCell<options::Controls>,
    settings: Cell<SearchOptions>,
    directory: glib::WeakRef<Directory>,
    syncing: Cell<bool>,
    panel: RefCell<Option<Rc<Panel>>>,
}

impl SearchBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search by name")
            .tooltip_text("Search this folder (Ctrl+F)")
            .width_chars(8)
            .max_width_chars(26)
            .hexpand(true)
            .halign(gtk::Align::Center)
            .build();
        let scope = gtk::ToggleButton::builder()
            .label("Subfolders")
            .tooltip_text("Include subfolders (Ctrl+Shift+F)")
            .build();
        scope.connect_clicked(glib::clone!(
            #[weak]
            entry,
            move |_| {
                entry.grab_focus();
            }
        ));
        Rc::new(Self {
            entry,
            scope,
            options: options::button(),
            option_controls: Default::default(),
            settings: Cell::default(),
            directory: glib::WeakRef::new(),
            syncing: Cell::new(false),
            panel: RefCell::default(),
        })
    }

    fn settings(&self) -> SearchOptions {
        self.settings.get()
    }

    fn sync_settings(&self, settings: SearchOptions) -> bool {
        if self.settings.replace(settings) == settings {
            return false;
        }
        options::sync(self);
        true
    }

    fn set_settings(&self, settings: SearchOptions) {
        if self.sync_settings(settings)
            && let Some(directory) = self.directory.upgrade()
        {
            self.update(&directory);
        }
    }

    pub fn has_query(&self) -> bool {
        self.scope.is_active()
            || !self.entry.text().is_empty()
            || self.settings() != SearchOptions::default()
    }

    pub fn reset(&self) {
        if !self.has_query() {
            return;
        }
        self.syncing.set(true);
        self.sync_settings(SearchOptions::default());
        self.entry.set_text("");
        self.syncing.set(false);
        if self.scope.is_active() {
            self.scope.set_active(false);
        } else if let Some(directory) = self.directory.upgrade() {
            self.update(&directory);
        }
    }

    pub fn focus(&self, recursive: bool) {
        self.scope.set_active(recursive);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    pub fn result_list(&self) -> Option<gtk::ListView> {
        self.panel.borrow().as_ref().map(|p| p.list.clone())
    }

    pub fn update(&self, directory: &Directory) {
        if self.syncing.get() {
            return;
        }
        let text = self.entry.text();
        if self.scope.is_active() {
            if let Some(panel) = self.panel.borrow().as_ref()
                && let Some(root) = directory
                    .file()
                    .filter(|_| directory.capabilities().allows(Action::SearchSubfolders))
            {
                panel.start(root, text.into(), self.settings(), directory.shows_hidden());
            }
        } else {
            directory.set_filter(text.as_str(), self.settings());
        }
    }

    pub fn install(
        self: &Rc<Self>,
        directory: &Directory,
        body: &gtk::Box,
        hidden: &gtk::ToggleButton,
        show_files: impl Fn(bool) + 'static,
        reveal: impl Fn(&gio::File) + 'static,
    ) {
        self.directory.set(Some(directory));
        options::install(self);
        let reveal = Rc::new(reveal);
        self.scope.connect_toggled(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            #[weak]
            body,
            move |scope| {
                if scope.is_active() {
                    if directory.is_filtered()
                        || directory.filter_options() != SearchOptions::default()
                    {
                        directory.set_filter_text("");
                    }
                    let content = directory.is_local().then(|| bar.content_entry());
                    let panel = Panel::new(
                        content,
                        glib::clone!(
                            #[weak]
                            bar,
                            #[strong]
                            reveal,
                            move |path| {
                                if let Some(file) = result_file(path) {
                                    bar.reset();
                                    reveal(&file);
                                }
                            }
                        ),
                    );
                    body.append(&panel.widget);
                    bar.panel.replace(Some(panel));
                } else if let Some(panel) = bar.panel.take() {
                    panel.stop();
                    body.remove(&panel.widget);
                }
                show_files(!scope.is_active() && !directory.is_library());
                bar.update(&directory);
            }
        ));
        self.entry.add_controller(self.search_keys());
        self.entry.connect_activate(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| {
                // Revealing a hit tears down the panel synchronously.
                let show = bar.panel.borrow().as_ref().map(|panel| panel.show.clone());
                if let Some(button) = show
                    && button.is_sensitive()
                {
                    button.emit_clicked();
                }
            }
        ));
        self.entry.connect_changed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            move |_| bar.update(&directory)
        ));
        directory.connect_filter_text_notify(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |dir| {
                if !bar.scope.is_active() {
                    bar.sync_settings(dir.filter_options());
                    let text = dir.filter_text();
                    if bar.entry.text() != text {
                        bar.syncing.set(true);
                        bar.entry.set_text(&text);
                        bar.syncing.set(false);
                    }
                }
            }
        ));
        hidden.connect_toggled(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            move |_| if bar.scope.is_active() {
                bar.update(&directory);
            }
        ));
        directory.watch_folder(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.reset()
        ));
    }

    fn content_entry(self: &Rc<Self>) -> gtk::SearchEntry {
        let entry = gtk::SearchEntry::builder()
            .hexpand(true)
            .width_chars(8)
            .placeholder_text("Optional · local UTF-8 files up to 8 MiB")
            .tooltip_text(concat!(
                "Literal text in local UTF-8 files up to 8 MiB. ",
                "Match case applies to both fields. ",
                "Skips links, nested mounts, binary and unreadable files."
            ))
            .build();
        entry.set_widget_name("odyssey-search-content");
        entry.add_controller(self.search_keys());
        entry.connect_changed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| if let Some(dir) = bar.directory.upgrade() {
                bar.update(&dir);
            }
        ));
        entry.connect_activate(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.entry.emit_activate()
        ));
        entry.connect_stop_search(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.entry.emit_stop_search()
        ));
        entry
    }

    fn search_keys(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                use gtk::gdk::{Key, ModifierType};
                if matches!(key, Key::Down | Key::KP_Down) {
                    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
                    if modifiers == ModifierType::ALT_MASK {
                        bar.options.popup();
                        return glib::Propagation::Stop;
                    }
                    if modifiers.is_empty()
                        && let Some(list) = bar.result_list()
                        && list.model().is_some_and(|m| m.n_items() > 0)
                        && list.grab_focus()
                    {
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            }
        ));
        keys
    }
}

#[cfg(test)]
mod tests;
