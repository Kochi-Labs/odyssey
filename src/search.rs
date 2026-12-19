//! Both scopes share a filename entry. Only recursive search creates a results
//! model or starts a worker.
mod results;
mod walk;
use results::{Paths, Results};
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
    list: gtk::ListView,
    results: Results,
    status: gtk::Label,
    cancel: gtk::Button,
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

    fn start(self: &Rc<Self>, root: gio::File, query: String, hidden: bool) {
        self.stop();
        self.results.clear();
        if query.is_empty() {
            self.last_edit.set(None);
            self.status.set_label("Enter part of a filename");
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
            if rapid_edit {
                glib::timeout_future(debounce).await;
            }
            let (wake, mut receiver) = mpsc::unbounded();
            let outgoing = incoming.clone();
            let worker = gio::spawn_blocking(move || {
                let send = |paths| outgoing.push(paths, &wake);
                if root.is_native() {
                    walk(root.path().unwrap(), &query, hidden, &worker_cancel, send)
                } else {
                    walk::remote(root, &query, hidden, &worker_cancel, send)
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

    fn new(reveal: impl Fn(&Path) + 'static) -> Rc<Self> {
        let results = Results::default();
        let selection = gtk::SingleSelection::new(Some(results.clone()));
        let list = gtk::ListView::new(Some(selection.clone()), Some(result_rows()));
        list.set_widget_name("odyssey-search-results");
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_vexpand(true);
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
            .label("Enter part of a filename")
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
            list,
            results,
            status,
            cancel,
            last_edit: Cell::default(),
            active: RefCell::default(),
        });
        panel.cancel.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| {
                panel.stop();
                panel.last_edit.set(None);
                panel.status.set_label("Search cancelled");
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

pub(super) struct SearchBar {
    pub entry: gtk::SearchEntry,
    pub scope: gtk::ToggleButton,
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
            panel: RefCell::default(),
        })
    }

    pub fn reset(&self) {
        self.entry.set_text("");
        self.scope.set_active(false);
    }

    pub fn focus(&self, recursive: bool) {
        self.scope.set_active(recursive);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    pub fn result_list(&self) -> Option<gtk::ListView> {
        self.panel.borrow().as_ref().map(|p| p.list.clone())
    }

    pub fn update(&self, directory: &Directory, hidden: &gtk::ToggleButton) {
        let text = self.entry.text();
        if self.scope.is_active() {
            if let Some(panel) = self.panel.borrow().as_ref()
                && let Some(root) = directory
                    .file()
                    .filter(|f| f.is_native() || crate::network::remote(directory))
            {
                panel.start(root, text.into(), hidden.is_active());
            }
        } else if directory.filter_text() != text {
            directory.set_filter_text(text.as_str());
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
        let reveal = Rc::new(reveal);
        self.scope.connect_toggled(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            #[weak]
            body,
            #[weak]
            hidden,
            move |scope| {
                if scope.is_active() {
                    if !directory.filter_text().is_empty() {
                        directory.set_filter_text("");
                    }
                    let panel = Panel::new(glib::clone!(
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
                    ));
                    body.append(&panel.widget);
                    bar.panel.replace(Some(panel));
                } else if let Some(panel) = bar.panel.take() {
                    panel.stop();
                    body.remove(&panel.widget);
                }
                show_files(!scope.is_active() && !directory.is_library());
                bar.update(&directory, &hidden);
            }
        ));
        self.entry.connect_changed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            #[weak]
            hidden,
            move |_| bar.update(&directory, &hidden)
        ));
        directory.connect_filter_text_notify(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |dir| {
                if !bar.scope.is_active() && bar.entry.text() != dir.filter_text() {
                    bar.entry.set_text(&dir.filter_text());
                }
            }
        ));
        hidden.connect_toggled(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            move |hidden| if bar.scope.is_active() {
                bar.update(&directory, hidden);
            }
        ));
        directory.watch_folder(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.reset()
        ));
    }
}

#[cfg(test)]
mod tests;
