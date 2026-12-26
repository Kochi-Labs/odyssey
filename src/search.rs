//! Both scopes share a filename entry. Only recursive search creates a results
//! model or starts a worker.
mod content;
#[cfg(feature = "content-index")]
mod index;
mod options;
mod results;
mod saved;
mod walk;
use crate::directory::{SearchOptions, SearchQuery};
use crate::i18n::{counts, mark, plural, tr};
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
const INVALID_REGEX: &str = mark("Invalid or too complex regular expression");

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

struct AnnotationInputs {
    tag: gtk::SearchEntry,
    rating: gtk::DropDown,
}

struct Panel {
    notes: Option<AnnotationInputs>,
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

fn cancelled_message(n: u32) -> String {
    counts(&tr("Search cancelled · {count} found"), n, 0)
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
        let notes = self.notes.as_ref().and_then(|inputs| {
            let tag = inputs.tag.text().trim().to_owned();
            let minimum = inputs.rating.selected();
            (!tag.is_empty() || minimum != 0).then_some((tag, minimum))
        });
        if notes.is_some() && !root.is_native() {
            self.status
                .set_label(&tr("Tags and ratings require a local folder"));
            return;
        }
        let searching_text = text.is_some();
        if let Some(text) = &text {
            if !root.is_native()
                || matches!(
                    options.kind,
                    crate::directory::ItemKind::Folders | crate::directory::ItemKind::Links
                )
            {
                self.status
                    .set_label(&tr("Choose Files or All items to search file contents"));
                return;
            }
            if text.len() > content::MAX_QUERY {
                self.status
                    .set_label(&tr("Use at most 4 KiB of search text"));
                return;
            }
        } else if notes.is_none() && !options.active(&query) {
            self.last_edit.set(None);
            self.status.set_label(&if self.content.is_some() {
                tr("Enter a name, text or type")
            } else {
                tr("Enter a name or choose a type")
            });
            return;
        }
        self.status.set_label(&tr("Searching…"));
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
            if searching_text || notes.is_some() {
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
                if query.invalid() {
                    return Err(INVALID_REGEX);
                }
                let skipped = if root.is_native() {
                    let Some(path) = root.path() else {
                        return Ok(1);
                    };
                    let Ok(mut content) = text
                        .as_deref()
                        .map(|needle| content::Filter::new(&path, needle, options.case_sensitive))
                        .transpose()
                    else {
                        return Ok(1);
                    };
                    #[cfg(feature = "content-index")]
                    if let (Some(filter), Some(needle)) = (&mut content, text.as_deref())
                        && !hidden
                        && !worker_cancel.is_cancelled()
                    {
                        filter.hints = index::lookup(&path, &glib::user_cache_dir(), needle);
                    }
                    if let Some((tag, minimum)) = notes {
                        let Ok(matches) = crate::places::library::NoteMatches::load(
                            &path,
                            &tag,
                            minimum,
                            &worker_cancel,
                        ) else {
                            return Err(mark("Could not load the annotation filter"));
                        };
                        walk::filtered(
                            path,
                            &query,
                            content.as_mut(),
                            Some(&matches),
                            hidden,
                            &worker_cancel,
                            send,
                        )
                    } else {
                        walk::local(path, &query, content.as_mut(), hidden, &worker_cancel, send)
                    }
                } else {
                    walk::remote_query(root, &query, hidden, &worker_cancel, send)
                };
                Ok(skipped)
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
                    panel
                        .status
                        .set_label(&counts(&tr("Searching… {count} found"), count, 0));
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
                    Ok(Err(message)) => tr(message).to_string(),
                    Ok(Ok(0)) if count == 0 => tr("No matches").to_string(),
                    Ok(Ok(0)) => counts(&tr("{count} found"), count, 0),
                    Ok(Ok(n)) if searching_text => {
                        counts(&tr("{count} found · {skipped} skipped"), count, n)
                    }
                    Ok(Ok(n)) => counts(
                        &plural(
                            "{count} found, {skipped} inaccessible item skipped",
                            "{count} found, {skipped} inaccessible items skipped",
                            n,
                        ),
                        count,
                        n,
                    ),
                    Err(_) => tr("Search failed").to_string(),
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
        crate::accessibility::set_label(list.upcast_ref(), &tr("Search results"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_vexpand(true);
        let mut notes = None;
        if let Some(entry) = &content {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::with_mnemonic(&tr("_Containing text"));
            label.set_mnemonic_widget(Some(entry));
            row.append(&label);
            row.append(entry);
            widget.append(&row);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let tag = gtk::SearchEntry::builder()
                .placeholder_text(tr("Exact tag"))
                .width_chars(8)
                .hexpand(true)
                .build();
            tag.set_widget_name("odyssey-search-tag");
            let rating = gtk::DropDown::from_strings(&[
                &tr("Any rating"),
                "1 ★ +",
                "2 ★ +",
                "3 ★ +",
                "4 ★ +",
                "5 ★",
            ]);
            rating.set_widget_name("odyssey-search-rating");
            crate::accessibility::set_label(rating.upcast_ref(), &tr("Minimum rating"));
            let label = gtk::Label::with_mnemonic(&tr("_Tag"));
            label.set_mnemonic_widget(Some(&tag));
            rating.set_tooltip_text(Some(&tr("Minimum rating")));
            row.append(&label);
            row.append(&tag);
            row.append(&rating);
            widget.append(&row);
            notes = Some(AnnotationInputs { tag, rating });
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
            .label(tr("Enter a name or choose a type"))
            .build();
        let copy: gtk::Button =
            crate::tool_button(&tr("Copy Location (URI)"), "edit-copy-symbolic");
        let show = gtk::Button::with_label(&tr("Show in Folder"));
        let cancel = gtk::Button::with_label(&tr("Cancel"));
        cancel.set_sensitive(false);
        widget.append(&status);
        footer.set_halign(gtk::Align::End);
        footer.append(&cancel);
        footer.append(&copy);
        footer.append(&show);
        widget.append(&footer);
        let panel = Rc::new(Self {
            notes,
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
                panel
                    .status
                    .set_label(&cancelled_message(panel.results.n_items()));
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

pub(super) struct Fields {
    pub entry: gtk::SearchEntry,
    error: gtk::Label,
    pub scope: gtk::ToggleButton,
    pub options: gtk::MenuButton,
}

pub(super) struct SearchBar {
    pub toggle: gtk::ToggleButton,
    fields: std::cell::OnceCell<Fields>,
    option_controls: std::cell::OnceCell<options::Controls>,
    settings: Cell<SearchOptions>,
    directory: glib::WeakRef<Directory>,
    syncing: Cell<bool>,
    panel: RefCell<Option<Rc<Panel>>>,
}

impl SearchBar {
    pub fn new() -> Rc<Self> {
        let toggle: gtk::ToggleButton = crate::tool_button(&tr("Search (Ctrl+F)"), "finder-search");
        Rc::new(Self {
            toggle,
            fields: Default::default(),
            option_controls: Default::default(),
            settings: Cell::default(),
            directory: glib::WeakRef::new(),
            syncing: Cell::new(false),
            panel: RefCell::default(),
        })
    }

    // Active search actions follow the synchronous toggled handler. Passive
    // state queries must never allocate widgets for an unopened search.
    pub(super) fn fields(&self) -> &Fields {
        self.fields.get().expect("search bar activated")
    }

    pub fn is_recursive(&self) -> bool {
        self.fields.get().is_some_and(|f| f.scope.is_active())
    }

    pub fn allow_recursive(&self, allowed: bool) {
        if let Some(fields) = self.fields.get() {
            if !allowed {
                fields.scope.set_active(false);
            }
            fields.scope.set_sensitive(allowed);
        }
    }

    pub fn stop(&self) {
        if let Some(fields) = self.fields.get() {
            fields.entry.emit_stop_search();
        }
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
        self.fields
            .get()
            .is_some_and(|f| f.scope.is_active() || !f.entry.text().is_empty())
            || self.settings() != SearchOptions::default()
    }

    pub fn reset(&self) {
        self.toggle.set_active(false);
        if !self.has_query() {
            return;
        }
        self.syncing.set(true);
        self.sync_settings(SearchOptions::default());
        self.fields().entry.set_text("");
        self.syncing.set(false);
        if self.fields().scope.is_active() {
            self.fields().scope.set_active(false);
        } else if let Some(directory) = self.directory.upgrade() {
            self.update(&directory);
        }
    }

    pub fn focus(&self, recursive: bool) {
        self.toggle.set_active(true);
        self.fields().scope.set_active(recursive);
        self.fields().entry.grab_focus();
        self.fields().entry.select_region(0, -1);
    }

    pub(crate) fn filter_kind(&self, kind: crate::directory::ItemKind) {
        self.focus(false);
        self.set_settings(SearchOptions {
            kind,
            ..self.settings()
        });
    }

    pub(crate) fn filter_mode(&self, mode: crate::directory::NameMode) {
        self.focus(false);
        self.set_settings(SearchOptions {
            mode,
            ..self.settings()
        });
    }

    pub fn result_list(&self) -> Option<gtk::ListView> {
        self.panel.borrow().as_ref().map(|p| p.list.clone())
    }

    fn warn_invalid_filter(&self, invalid: bool) {
        if self.fields().entry.has_css_class("error") == invalid {
            return;
        }
        self.fields().error.set_visible(invalid);
        if invalid {
            self.fields().entry.add_css_class("error");
            let message = tr(INVALID_REGEX);
            self.fields().entry.set_tooltip_text(Some(&message));
            crate::accessibility::set_label(
                self.fields().entry.upcast_ref(),
                &format!("{} · {message}", tr("Search by name")),
            );
        } else {
            self.fields().entry.remove_css_class("error");
            crate::accessibility::set_label(
                self.fields().entry.upcast_ref(),
                &tr("Search by name"),
            );
            self.fields()
                .entry
                .set_tooltip_text(Some(&tr("Search this folder (Ctrl+F)")));
        }
    }

    pub fn update(&self, directory: &Directory) {
        if self.syncing.get() {
            return;
        }
        let text = self.fields().entry.text();
        if self.fields().scope.is_active() {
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
        focus_files: Rc<dyn Fn()>,
        show_results: impl Fn(Option<gtk::ListView>) + 'static,
        reveal: impl Fn(&gio::File) + 'static,
    ) {
        self.directory.set(Some(directory));
        // Keep the input method, popover button, and scope controls off the
        // normal folder-launch path. The first activation owns the bindings.
        let setup = Cell::new(Some((focus_files, show_results, reveal)));
        self.toggle.connect_toggled(glib::clone!(
            #[weak(rename_to=bar)]
            self,
            #[weak]
            directory,
            #[weak]
            body,
            move |toggle| {
                if toggle.is_active()
                    && let Some((focus, show, reveal)) = setup.take()
                {
                    bar.build_fields(&directory, &body, focus, show, reveal);
                }
            }
        ));
        self.toggle.connect_clicked(glib::clone!(
            #[weak(rename_to=bar)]
            self,
            move |button| {
                if button.is_active() {
                    bar.fields().entry.grab_focus();
                } else {
                    bar.stop();
                }
            }
        ));
        directory.connect_filter_text_notify(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |dir| {
                if !bar.is_recursive() {
                    let text = dir.filter_text();
                    // Reopening a tab restores its filter without focusing the entry.
                    if !text.is_empty() || dir.filter_options() != SearchOptions::default() {
                        bar.toggle.set_active(true);
                    }
                    let Some(fields) = bar.fields.get() else {
                        return;
                    };
                    bar.sync_settings(dir.filter_options());
                    bar.warn_invalid_filter(dir.invalid_filter());
                    if fields.entry.text() != text {
                        bar.syncing.set(true);
                        fields.entry.set_text(&text);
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
            move |_| if bar.is_recursive() {
                bar.update(&directory);
            }
        ));
        directory.watch_folder(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.reset()
        ));
    }

    fn build_fields(
        self: &Rc<Self>,
        directory: &Directory,
        body: &gtk::Box,
        focus_files: Rc<dyn Fn()>,
        show_results: impl Fn(Option<gtk::ListView>) + 'static,
        reveal: impl Fn(&gio::File) + 'static,
    ) {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text(tr("Search by name"))
            .tooltip_text(tr("Search this folder (Ctrl+F)"))
            .width_chars(5)
            .hexpand(true)
            .build();
        crate::accessibility::set_label(entry.upcast_ref(), &tr("Search by name"));
        let scope = gtk::ToggleButton::builder()
            .label(tr("Subfolders"))
            .tooltip_text(tr("Include subfolders (Ctrl+Shift+F)"))
            .build();
        scope.connect_clicked(glib::clone!(
            #[weak]
            entry,
            move |_| {
                entry.grab_focus();
            }
        ));
        scope.set_sensitive(directory.capabilities().allows(Action::SearchSubfolders));
        let fields = self.fields.get_or_init(|| Fields {
            entry,
            error: gtk::Label::builder()
                .label(tr(INVALID_REGEX))
                .wrap(true)
                .xalign(0.)
                .visible(false)
                .css_classes(["error"])
                .accessible_role(gtk::AccessibleRole::Alert)
                .build(),
            scope,
            options: options::button(),
        });
        let filters = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(10)
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&fields.entry);
        row.append(&fields.options);
        row.append(&fields.scope);
        filters.append(&row);
        filters.append(&fields.error);
        self.toggle
            .bind_property("active", &filters, "visible")
            .sync_create()
            .build();
        // Keep the query in its pane when the toolbar moves in split view.
        body.prepend(&filters);
        fields.entry.connect_stop_search(glib::clone!(
            #[weak(rename_to=bar)]
            self,
            move |_| {
                bar.reset();
                focus_files();
            }
        ));
        options::install(self);
        let reveal = Rc::new(reveal);
        fields.scope.connect_toggled(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            #[weak]
            body,
            move |scope| {
                if scope.is_active() {
                    bar.warn_invalid_filter(false);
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
                    if let Some(inputs) = &panel.notes {
                        inputs.tag.add_controller(bar.search_keys());
                        inputs.tag.connect_changed(glib::clone!(
                            #[weak]
                            bar,
                            #[weak]
                            directory,
                            move |_| bar.update(&directory)
                        ));
                        inputs.tag.connect_stop_search(glib::clone!(
                            #[weak]
                            bar,
                            move |_| bar.stop()
                        ));
                        inputs.rating.connect_selected_notify(glib::clone!(
                            #[weak]
                            bar,
                            #[weak]
                            directory,
                            move |_| bar.update(&directory)
                        ));
                    }
                    #[cfg(feature = "content-index")]
                    if let Some(path) = directory.local_path() {
                        index::install(&panel, path);
                    }
                    body.append(&panel.widget);
                    bar.panel.replace(Some(panel));
                } else if let Some(panel) = bar.panel.take() {
                    panel.stop();
                    body.remove(&panel.widget);
                }
                if !directory.is_library() {
                    show_results(bar.result_list());
                }
                bar.update(&directory);
            }
        ));
        fields.entry.add_controller(self.search_keys());
        fields.entry.connect_activate(glib::clone!(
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
        fields.entry.connect_changed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            directory,
            move |_| bar.update(&directory)
        ));
    }

    fn content_entry(self: &Rc<Self>) -> gtk::SearchEntry {
        let entry = gtk::SearchEntry::builder()
            .hexpand(true)
            .width_chars(8)
            .placeholder_text(tr("Optional · local UTF-8 files up to 8 MiB"))
            .tooltip_text(tr("Literal text in local UTF-8 files up to 8 MiB. Match case applies to both fields. Skips links, nested mounts, binary and unreadable files."))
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
            move |_| bar.fields().entry.emit_activate()
        ));
        entry.connect_stop_search(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.stop()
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
                        bar.fields().options.popup();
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

#[cfg(test)]
pub(crate) fn note_hits(
    root: &Path,
    name: &str,
    options: SearchOptions,
    text: &str,
    notes: &crate::places::library::NoteMatches,
) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut filter = content::Filter::new(root, text, false).unwrap();
    let skipped = walk::filtered(
        root.to_owned(),
        &SearchQuery::new(name, options),
        Some(&mut filter),
        Some(notes),
        false,
        &gio::Cancellable::new(),
        |paths| {
            hits.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
            true
        },
    );
    assert_eq!(skipped, 0);
    hits
}
