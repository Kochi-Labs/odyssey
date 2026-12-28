//! A transient per-tab archive page. Only the worker owns a mutable index.
//! GTK sees a bounded sample during parsing, and the sealed index thereafter.
mod changes;
mod export;
mod model;
mod operations;

use super::{Action, Index, MEMBER_ACCESS, scan_session};
use crate::{
    archive::{edit, request::Version},
    jobs::Jobs,
};
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn display(path: &Path) -> String {
    glib::filename_display_name(path)
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}

// Only immutable index references and stable row IDs cross the GTK boundary.
struct Selection {
    index: Arc<Index>,
    ids: Vec<u32>,
}
impl Selection {
    fn paths(&self) -> io::Result<Vec<PathBuf>> {
        self.index.try_paths(&self.ids)
    }
}

struct PartialRow {
    path: PathBuf,
    size: Option<u64>,
}

type Changes = Vec<(edit::Change, Option<Version>)>;
#[derive(Clone, Default)]
pub(super) struct Drafts(Rc<RefCell<std::collections::HashMap<PathBuf, (Version, Changes)>>>);

pub(super) struct Pane {
    drafts: Drafts,
    background: Arc<AtomicBool>,
    pub(super) root: gtk::Box,
    pub(super) search: gtk::SearchEntry,
    source: PathBuf,
    window: glib::WeakRef<gtk::ApplicationWindow>,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
    status: gtk::Label,
    crumbs: gtk::Box,
    scroller: gtk::ScrolledWindow,
    rows: model::Rows,
    selection: gtk::MultiSelection,
    hidden: gtk::ToggleButton,
    grid: gtk::ToggleButton,
    folder: RefCell<PathBuf>,
    version: Cell<Option<Version>>,
    password: RefCell<Option<Arc<str>>>,
    worker: RefCell<Option<std::thread::Thread>>,
    index: RefCell<Option<Arc<Index>>>,
    sample: RefCell<Vec<PartialRow>>,
    generation: Cell<u64>,
    search_cancel: RefCell<Arc<AtomicBool>>,
    cancel: RefCell<Arc<AtomicBool>>,
    preview_cancel: RefCell<Arc<AtomicBool>>,
    pause: gtk::ToggleButton,
    paused: RefCell<Arc<AtomicBool>>,
    close: Box<dyn Fn()>,
    changes: RefCell<Changes>,
    edit_menu: gtk::MenuButton,
    saving: Cell<bool>,
    preview: gtk::ScrolledWindow,
    commands: gtk::Box,
}

impl Drop for Pane {
    fn drop(&mut self) {
        // Sidebar navigation can bypass the Back action. Keep the draft in
        // its original tab, without retaining passwords or the decoded index.
        if !self.changes.get_mut().is_empty()
            && let Some(version) = self.version.get()
        {
            self.drafts
                .0
                .borrow_mut()
                .insert(self.source.clone(), (version, self.changes.take()));
        }
        self.stop();
    }
}

impl Pane {
    pub(super) fn new(
        source: PathBuf,
        window: &gtk::ApplicationWindow,
        jobs: Jobs,
        drafts: Drafts,
        close: impl Fn() + 'static,
    ) -> Rc<Self> {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(12)
            .margin_end(12)
            .margin_top(8)
            .margin_bottom(8)
            .vexpand(true)
            .build();
        let nav = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let rows: model::Rows = glib::Object::new();
        let pane = Rc::new(Self {
            source,
            drafts,
            background: Default::default(),
            window: window.downgrade(),
            jobs,
            holding: Default::default(),
            root,
            search: gtk::SearchEntry::builder()
                .placeholder_text("Search archive by name, type or size")
                .hexpand(true)
                .build(),
            crumbs: gtk::Box::new(gtk::Orientation::Horizontal, 3),
            status: gtk::Label::builder()
                .xalign(0.)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
            scroller: gtk::ScrolledWindow::builder()
                .vexpand(true)
                .hexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
            preview: gtk::ScrolledWindow::builder()
                .visible(false)
                .width_request(260)
                .build(),
            hidden: gtk::ToggleButton::builder()
                .icon_name("view-reveal-symbolic")
                .tooltip_text("Show hidden files (Ctrl+H)")
                .build(),
            grid: gtk::ToggleButton::builder()
                .icon_name("view-grid-symbolic")
                .tooltip_text("Toggle grid view")
                .build(),
            pause: gtk::ToggleButton::with_label("Pause"),
            paused: Default::default(),
            selection: gtk::MultiSelection::new(Some(rows.clone())),
            rows,
            password: Default::default(),
            worker: Default::default(),
            version: Cell::new(None),
            index: Default::default(),
            sample: Default::default(),
            generation: Default::default(),
            search_cancel: Default::default(),
            folder: Default::default(),
            cancel: Default::default(),
            preview_cancel: Default::default(),
            changes: Default::default(),
            edit_menu: gtk::MenuButton::new(),
            saving: Default::default(),
            commands: gtk::Box::new(gtk::Orientation::Horizontal, 6),
            close: Box::new(close),
        });
        let leave = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close archive")
            .build();
        leave.connect_clicked(glib::clone!(
            #[weak]
            pane,
            move |_| pane.exit()
        ));
        nav.append(&leave);
        let path = gtk::ScrolledWindow::builder()
            .child(&pane.crumbs)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        nav.append(&path);
        if crate::archive::Format::of(&pane.source).is_ok_and(|f| f.capabilities().unlock) {
            let unlock = gtk::MenuButton::builder()
                .icon_name("changes-prevent-symbolic")
                .tooltip_text("Unlock archive")
                .build();
            let popup = gtk::Popover::new();
            let entry = gtk::PasswordEntry::builder()
                .placeholder_text("Password · Enter to apply")
                .show_peek_icon(true)
                .build();
            popup.set_child(Some(&entry));
            unlock.set_popover(Some(&popup));
            entry.connect_activate(glib::clone!(
                #[weak]
                pane,
                #[weak]
                popup,
                move |field| {
                    if !pane.changes.borrow().is_empty() {
                        pane.error("Save or discard pending changes first.");
                        return;
                    }
                    let text = field.text();
                    pane.password
                        .replace((!text.is_empty()).then(|| Arc::from(text.as_str())));
                    field.set_text("");
                    popup.popdown();
                    pane.reload();
                }
            ));
            nav.append(&unlock);
        }
        nav.append(&pane.pause);
        nav.append(&pane.hidden);
        nav.append(&pane.grid);
        tools.append(&pane.search);
        tools.append(&pane.commands);
        pane.button("Extract Selected", Self::extract_selection);
        pane.button("Test", Self::test);
        pane.edit_controls(&pane.commands);
        pane.root.append(&nav);
        let bar = gtk::ScrolledWindow::builder()
            .child(&tools)
            .propagate_natural_height(true)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .build();
        pane.root.append(&bar);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        body.append(&pane.scroller);
        body.append(&pane.preview);
        pane.root.append(&body);
        pane.root.append(&pane.status);
        pane.search.connect_changed(glib::clone!(
            #[weak]
            pane,
            move |_| pane.filter()
        ));
        pane.hidden.connect_toggled(glib::clone!(
            #[weak]
            pane,
            move |_| pane.filter()
        ));
        pane.grid.connect_toggled(glib::clone!(
            #[weak]
            pane,
            move |_| pane.view()
        ));
        pane.pause.connect_toggled(glib::clone!(
            #[weak]
            pane,
            move |button| {
                pane.paused
                    .borrow()
                    .store(button.is_active(), Ordering::Relaxed);
                if !button.is_active()
                    && let Some(worker) = pane.worker.borrow().as_ref()
                {
                    worker.unpark();
                }
                button.set_label(if button.is_active() {
                    "Resume"
                } else {
                    "Pause"
                });
                pane.status.set_label(if button.is_active() {
                    "Paused · Results are incomplete"
                } else {
                    "Reading archive…"
                });
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            pane,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                match key {
                    gdk::Key::Escape if pane.preview.get_visible() => pane.dismiss_preview(),
                    gdk::Key::Escape if !pane.search.text().is_empty() => pane.search.set_text(""),
                    gdk::Key::Escape => pane.up(),
                    gdk::Key::c if mods.contains(gdk::ModifierType::CONTROL_MASK) => {
                        export::copy(&pane)
                    }
                    gdk::Key::space if !pane.search.has_focus() => pane.preview_selected(),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        pane.root.add_controller(keys);
        pane.root.connect_unmap(glib::clone!(
            #[weak]
            pane,
            move |_| pane.background.store(true, Ordering::Relaxed)
        ));
        pane.root.connect_map(glib::clone!(
            #[weak]
            pane,
            move |_| {
                pane.background.store(false, Ordering::Relaxed);
                if let Some(thread) = pane.worker.borrow().as_ref() {
                    thread.unpark();
                }
            }
        ));
        pane.view();
        pane.reload();
        pane
    }

    fn button(self: &Rc<Self>, label: &str, run: fn(&Rc<Self>)) {
        let button = gtk::Button::with_label(label);
        button.connect_clicked(glib::clone!(
            #[weak(rename_to=pane)]
            self,
            move |_| run(&pane)
        ));
        self.commands.append(&button);
    }

    fn error(&self, error: impl ToString) {
        let msg = error.to_string();
        self.status.set_label(&msg);
        self.status.set_tooltip_text(Some(&msg));
    }

    pub(super) fn stop(&self) {
        self.cancel.borrow().store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.unpark();
        }
        self.preview_cancel.borrow().store(true, Ordering::Relaxed);
        self.search_cancel.borrow().store(true, Ordering::Relaxed);
        self.generation.set(self.generation.get() + 1);
    }
    fn exit(&self) {
        if !self.changes.borrow().is_empty() {
            self.error("Save or discard pending edits in the Edit menu first.");
            return;
        }
        (self.close)();
    }
    fn up(self: &Rc<Self>) {
        let mut path = self.folder.borrow().clone();
        if path.pop() {
            self.navigate(path)
        } else {
            self.exit()
        }
    }

    pub(super) fn command(self: &Rc<Self>, name: &str, param: Option<&glib::Variant>) {
        match name {
            "back" | "up" => self.up(),
            "filter" | "search-subfolders" => {
                self.search.grab_focus();
            }
            "rename" => self.rename(),
            "show-hidden" => self.hidden.set_active(!self.hidden.is_active()),
            "view" => self
                .grid
                .set_active(param.and_then(|p| p.str()) == Some("icons")),
            "refresh" if self.changes.borrow().is_empty() => self.reload(),
            "refresh" => self.error("Save or discard pending changes first."),
            _ => {}
        }
    }

    fn navigate(self: &Rc<Self>, path: PathBuf) {
        self.dismiss_preview();
        self.folder.replace(path);
        self.selection.unselect_all();
        self.breadcrumbs();
        if self.search.text().is_empty() {
            self.filter()
        } else {
            self.search.set_text("")
        }
    }
    fn breadcrumbs(self: &Rc<Self>) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child)
        }
        let folder = self.folder.borrow();
        for path in folder.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let target = path.to_owned();
            let label = display(Path::new(
                path.file_name()
                    .or(self.source.file_name())
                    .unwrap_or_default(),
            ));
            let button = gtk::Button::with_label(&label);
            button.add_css_class("flat");
            button.connect_clicked(glib::clone!(
                #[weak(rename_to=pane)]
                self,
                move |_| pane.navigate(target.clone())
            ));
            self.crumbs.append(&button);
            if path != *folder {
                self.crumbs.append(&gtk::Label::new(Some("/")))
            }
        }
    }
    fn member(&self, id: u32) -> io::Result<(PathBuf, Option<u64>)> {
        if let Some(index) = self.index.borrow().as_ref() {
            return Ok((index.try_path(id)?, index.size(id)));
        }
        let sample = self.sample.borrow();
        let row = sample.get(id as usize).ok_or(io::ErrorKind::NotFound)?;
        Ok((row.path.clone(), row.size))
    }
    fn selected(&self) -> io::Result<Selection> {
        let index = self
            .index
            .borrow()
            .clone()
            .ok_or_else(|| io::Error::other("Wait for the archive listing to finish."))?;
        let bits = self.selection.selection();
        let (iter, first) = gtk::BitsetIter::init_first(&bits)
            .ok_or_else(|| io::Error::other("Select one or more entries."))?;
        let mut ids = Vec::with_capacity(bits.size() as usize);
        for pos in std::iter::once(first).chain(iter) {
            ids.push(self.rows.id(pos).ok_or(io::ErrorKind::NotFound)?);
        }
        Ok(Selection { index, ids })
    }
    fn one(&self) -> io::Result<PathBuf> {
        if self.selection.selection().size() != 1 {
            return Err(io::Error::other("Select one member."));
        }
        let selection = self.selected()?;
        selection.index.try_path(selection.ids[0])
    }
    fn activate(self: &Rc<Self>, pos: u32) {
        let Some(id) = self.rows.id(pos) else { return };
        match self.member(id) {
            Ok((path, None)) => self.navigate(path),
            Ok((path, _)) => self.preview_path(path),
            Err(e) => self.error(e),
        }
    }
    fn view(self: &Rc<Self>) {
        let grid = self.grid.is_active();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let row = gtk::Box::new(
                if grid {
                    gtk::Orientation::Vertical
                } else {
                    gtk::Orientation::Horizontal
                },
                8,
            );
            row.set_margin_top(5);
            row.set_margin_bottom(5);
            let icon = gtk::Image::new();
            // Leave the gutters around the image available for drag selection.
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            icon.set_pixel_size(if grid { 48 } else { 18 });
            row.append(&icon);
            let name = gtk::Label::builder()
                .css_classes(["odyssey-archive-name"])
                .xalign(if grid { 0.5 } else { 0. })
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .hexpand(true)
                .build();
            if grid {
                name.set_max_width_chars(18);
                name.set_width_chars(14);
            }
            row.append(&name);
            let details = gtk::Label::new(None);
            details.add_css_class("dim-label");
            row.append(&details);
            item.set_child(Some(&row));
        });
        factory.connect_bind(glib::clone!(
            #[weak(rename_to=pane)]
            self,
            move |_, item| {
                let Some(data) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let id = *data.borrow::<u32>();
                let row = item.child().unwrap();
                let icon = row.first_child().and_downcast::<gtk::Image>().unwrap();
                let label = icon.next_sibling().and_downcast::<gtk::Label>().unwrap();
                let details = row.last_child().and_downcast::<gtk::Label>().unwrap();
                match pane.member(id) {
                    Ok((path, size)) => {
                        let name = if pane.search.text().is_empty() {
                            path.file_name().map(Path::new).unwrap_or(&path)
                        } else {
                            &path
                        };
                        label.set_label(&display(name));
                        row.set_tooltip_text(Some(&display(&path)));
                        icon.set_icon_name(Some(match (grid, size.is_none()) {
                            (true, true) => "folder",
                            (false, true) => "folder-symbolic",
                            (true, false) => "text-x-generic",
                            _ => "text-x-generic-symbolic",
                        }));
                        details.set_label(
                            &size
                                .map(glib::format_size)
                                .unwrap_or_else(|| "Folder".into()),
                        );
                    }
                    Err(e) => {
                        label.set_label("Unreadable entry");
                        details.set_label("");
                        pane.error(e);
                    }
                }
            }
        ));
        let widget: gtk::Widget = if grid {
            let grid = gtk::GridView::new(Some(self.selection.clone()), Some(factory));
            grid.set_min_columns(1);
            grid.set_max_columns(16);
            grid.connect_activate(glib::clone!(
                #[weak(rename_to=pane)]
                self,
                move |_, pos| pane.activate(pos)
            ));
            grid.upcast()
        } else {
            let list = gtk::ListView::new(Some(self.selection.clone()), Some(factory));
            list.connect_activate(glib::clone!(
                #[weak(rename_to=pane)]
                self,
                move |_, pos| pane.activate(pos)
            ));
            list.upcast()
        };
        widget.set_widget_name("archive-members");
        export::attach(self, &widget);
        self.scroller.set_child(Some(&widget));
    }
}

enum ScanEvent {
    Confirm,
    Sample(Vec<PartialRow>, usize),
    Finished(io::Result<(Version, Index)>),
}

impl Pane {
    fn reload(self: &Rc<Self>) {
        use futures_util::StreamExt;
        self.stop();
        self.dismiss_preview();
        self.version.set(None);
        self.selection.unselect_all();
        self.rows.replace(Vec::new(), &self.selection);
        self.index.take();
        self.sample.take();
        self.commands.set_sensitive(false);
        self.pause.set_active(false);
        self.pause.set_visible(true);
        self.status.set_label("Reading archive…");
        self.breadcrumbs();
        let source = self.source.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        self.paused.replace(paused.clone());
        self.cancel.replace(cancel.clone());
        let (mut send, mut recv) = futures_channel::mpsc::channel(2);
        let end = send.clone();
        let worker = cancel.clone();
        let background = self.background.clone();
        let password = self.password.borrow().clone();
        // A paused decoder must not occupy a GIO, directory, or copy worker.
        let result = std::thread::Builder::new()
            .name("archive-list".into())
            .spawn(move || {
                let run = || -> io::Result<_> {
                    edit::recover(&source)?;
                    let version = Version::archive(&source)?;
                    let mut next = std::time::Instant::now();
                    let mut sent = 0;
                    let checkpoint = |expensive: bool| {
                        if expensive {
                            paused.store(true, Ordering::Relaxed);
                            end.clone()
                                .try_send(ScanEvent::Confirm)
                                .map_err(|_| io::ErrorKind::BrokenPipe)?;
                        }
                        while (paused.load(Ordering::Relaxed) || background.load(Ordering::Relaxed))
                            && !worker.load(Ordering::Relaxed)
                        {
                            std::thread::park();
                        }
                        if worker.load(Ordering::Relaxed) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    };
                    let index = scan_session(
                        &source,
                        &worker,
                        password.as_deref(),
                        Some(&checkpoint),
                        |index| {
                            checkpoint(false)?;
                            let now = std::time::Instant::now();
                            if now >= next {
                                let count = index.len().min(1024);
                                let sample = (sent..count)
                                    .map(|pos| {
                                        let id = pos as u32;
                                        Ok(PartialRow {
                                            path: index.try_path(id)?,
                                            size: index.size(id),
                                        })
                                    })
                                    .collect::<io::Result<Vec<_>>>()?;
                                if send
                                    .try_send(ScanEvent::Sample(sample, index.len()))
                                    .is_ok()
                                {
                                    sent = count
                                }
                                next = now + std::time::Duration::from_millis(75);
                            }
                            Ok(())
                        },
                    )?;
                    version.check(&source)?;
                    Ok((version, index))
                };
                let mut run = run;
                let _ = end.clone().try_send(ScanEvent::Finished(run()));
            });
        match result {
            Ok(handle) => {
                self.worker.replace(Some(handle.thread().clone()));
            }
            Err(e) => {
                self.error(e);
                return;
            }
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Some(event) = recv.next().await {
                let Some(pane) = weak.upgrade().filter(|_| !cancel.load(Ordering::Relaxed)) else {
                    return;
                };
                match event {
                    ScanEvent::Confirm => {
                        pane.pause.set_active(true);
                        pane.status.set_label(
                            "Large TAR scan paused · Resume to continue reading the stream",
                        );
                    }
                    ScanEvent::Sample(rows, count) => {
                        if !rows.is_empty() {
                            pane.sample.borrow_mut().extend(rows);
                            pane.filter();
                        }
                        pane.status.set_label(&format!(
                            "Reading archive · {count} entries so far · Partial results"
                        ));
                    }
                    ScanEvent::Finished(result) => {
                        pane.worker.take();
                        pane.pause.set_visible(false);
                        match result {
                            Ok((version, index)) => {
                                pane.version.set(Some(version));
                                if let Some((stamp, changes)) =
                                    pane.drafts.0.borrow_mut().remove(&pane.source)
                                {
                                    if version == stamp {
                                        pane.changes.replace(changes);
                                        pane.update_count();
                                    } else {
                                        pane.edit_menu.set_tooltip_text(Some("Archive changed. Previous pending edits could not be restored."));
                                    }
                                }
                                pane.index.replace(Some(Arc::new(index)));
                                pane.sample.take();
                                pane.filter();
                            }
                            Err(e) => {
                                pane.rows.replace(Vec::new(), &pane.selection);
                                pane.sample.take();
                                pane.error(format!("Could not read archive · {e}"));
                            }
                        }
                        return;
                    }
                }
            }
        });
    }

    fn filter(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let parent = self.folder.borrow().clone();
        let query = self.search.text().to_string();
        let hidden = self.hidden.is_active();
        let Some(index) = self.index.borrow().clone() else {
            let query = query.to_lowercase();
            let rows = self
                .sample
                .borrow()
                .iter()
                .enumerate()
                .filter_map(|(id, row)| {
                    let part = row.path.strip_prefix(&parent).ok()?;
                    if part.as_os_str().is_empty()
                        || (!hidden && part.iter().any(|p| p.as_encoded_bytes().starts_with(b".")))
                    {
                        return None;
                    }
                    let found = if query.is_empty() {
                        part.components().count() == 1
                    } else {
                        display(&row.path).to_lowercase().contains(&query)
                    };
                    found.then_some(id as u32)
                })
                .collect();
            self.rows.replace(rows, &self.selection);
            return;
        };
        let weak = Rc::downgrade(self);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.search_cancel
            .replace(cancelled.clone())
            .store(true, Ordering::Relaxed);
        self.commands.set_sensitive(false);
        glib::spawn_future_local(async move {
            if weak
                .upgrade()
                .is_none_or(|pane| pane.generation.get() != generation)
            {
                return;
            }
            let total = index.len();
            let size = index.total;
            let result =
                gio::spawn_blocking(move || index.search(&parent, &query, hidden, &cancelled))
                    .await;
            let Some(pane) = weak.upgrade().filter(|p| p.generation.get() == generation) else {
                return;
            };
            match result {
                Ok(Ok(ids)) => {
                    let restriction = MEMBER_ACCESS
                        .check(Action::Modify)
                        .err()
                        .map(|reason| format!(" · {reason}"))
                        .unwrap_or_default();
                    pane.status.set_tooltip_text(None);
                    pane.status.set_label(&format!(
                        "{} shown · {total} entries · {} · Listing complete{restriction}",
                        ids.len(),
                        glib::format_size(size)
                    ));
                    pane.rows.replace(ids, &pane.selection);
                    pane.commands.set_sensitive(true);
                }
                Ok(Err(e)) => pane.error(e),
                Err(_) => pane.error("Archive search failed"),
            }
        });
    }
}

#[test]
fn control_characters_cannot_inject_fake_rows_or_columns() {
    assert_eq!(display(Path::new("a\nb\t\u{202e}c")), "a�b��c");
}
