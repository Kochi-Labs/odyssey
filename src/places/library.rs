pub(crate) mod badges;
mod batch;
pub(crate) mod catalog;
mod search;
pub(crate) mod tag_ui;
mod view;
pub(crate) use batch::edit_selection;
pub(crate) use search::NoteMatches;
mod organize;
pub(crate) use organize::annotate;
mod stars;
pub(crate) use stars::MoveIndex;
#[cfg(test)]
mod tests;
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

pub(crate) fn remember(file: &gio::File) {
    // The launch path is also exercised without GTK by command-line fixtures.
    if gtk::is_initialized_main_thread() && history_enabled() {
        let uri = file.uri();
        if !can_save(&uri) {
            return;
        }
        let manager = gtk::RecentManager::default();
        if manager
            .lookup_item(&uri)
            .ok()
            .flatten()
            .is_some_and(|i| i.is_private_hint())
        {
            return;
        }
        // Register the application explicitly. GTK's add_item drops the entry
        // if the process has no global GLib application name.
        let (content_type, _) = gio::content_type_guess(file.basename(), None::<&[u8]>);
        let mime = gio::content_type_get_mime_type(&content_type);
        let data = gtk::RecentData::new(
            None,
            None,
            mime.as_deref().unwrap_or("application/octet-stream"),
            "Odyssey",
            "gio open %u",
            &[],
            false,
        );
        manager.add_full(&uri, &data);
    }
}

fn history_enabled() -> bool {
    gtk::Settings::default()
        .is_some_and(|s| s.is_gtk_recent_files_enabled() && s.gtk_recent_files_max_age() != 0)
}

fn recent() -> Vec<String> {
    if !history_enabled() {
        return Vec::new();
    }
    let mut items: Vec<_> = gtk::RecentManager::default()
        .items()
        .into_iter()
        .filter(|item| !item.is_private_hint() && item.mime_type() != "inode/directory")
        .collect();
    items.sort_by_cached_key(|item| std::cmp::Reverse(item.modified()));
    items.into_iter().map(|i| i.uri().into()).collect()
}

pub(crate) fn stars_dir() -> PathBuf {
    glib::user_data_dir().join("odyssey/starred")
}

pub(crate) fn track_move(
    original: &std::path::Path,
    target: &std::path::Path,
    rename: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    stars::track_move(&stars_dir(), original, original, target, None, rename)
}

pub(crate) fn track_restore(
    original: &std::path::Path,
    payload: &std::path::Path,
    target: &std::path::Path,
    rename: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    stars::track_move(&stars_dir(), original, payload, target, None, rename)
}

pub(crate) fn star(directory: &crate::Directory, file: &gio::File) {
    let uri = file.uri();
    let directory = directory.downgrade();
    let folder = file.parent();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || stars::add(&stars_dir(), &uri)).await;
        if let Some(directory) = directory.upgrade()
            && directory.file() == folder
        {
            let text = match result {
                Ok(Ok(())) => "Added to Starred".into(),
                Ok(Err(e)) => format!("Could not star file: {e}"),
                Err(_) => "Could not save starred file".into(),
            };
            directory.set_status_text(&text);
        }
    });
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Place {
    Recent,
    Starred,
}
impl Place {
    fn uri(self) -> &'static str {
        match self {
            Self::Recent => "odyssey-library:///recent",
            Self::Starred => "odyssey-library:///starred",
        }
    }

    fn for_file(file: &gio::File) -> Option<Self> {
        if !file.has_uri_scheme("odyssey-library") {
            return None;
        }
        let uri = file.uri();
        [Self::Recent, Self::Starred]
            .into_iter()
            .find(|place| uri == place.uri())
    }

    fn title(self) -> &'static str {
        match self {
            Self::Recent => {
                static TITLE: std::sync::LazyLock<glib::GString> =
                    std::sync::LazyLock::new(|| tr("Recents"));
                &TITLE
            }
            Self::Starred => {
                static TITLE: std::sync::LazyLock<glib::GString> =
                    std::sync::LazyLock::new(|| tr("Starred"));
                &TITLE
            }
        }
    }
    fn action(self) -> &'static str {
        match self {
            Self::Recent => "recent-files",
            Self::Starred => "starred-files",
        }
    }

    pub(super) fn button(self, directory: &crate::Directory) -> gtk::Button {
        let icon = match self {
            Self::Recent => "document-open-recent-symbolic",
            Self::Starred => "starred-symbolic",
        };
        let button = super::place_button(self.title(), icon);
        button.set_action_name(Some(&format!("win.{}", self.action())));
        directory.watch_folder(glib::clone!(
            #[weak]
            button,
            move |directory| {
                let current = directory.file().as_ref().and_then(Place::for_file);
                if current == Some(self) {
                    button.add_css_class("current");
                } else {
                    button.remove_css_class("current");
                }
            }
        ));
        button
    }
}

pub(crate) fn title(folder: &gio::File) -> Option<&'static str> {
    Place::for_file(folder).map(Place::title)
}

// The page owns the active panel. Action and directory callbacks borrow it weakly,
// so closing a tab immediately releases its watches, even during an async visit.
pub(crate) struct LibraryPane {
    active: Rc<RefCell<Option<Panel>>>,
    directory: glib::WeakRef<crate::Directory>,
    folder_watch: Option<glib::SignalHandlerId>,
}

impl LibraryPane {
    pub(crate) fn focus_widget(&self) -> Option<gtk::Widget> {
        self.active.borrow().as_ref().and_then(|panel| {
            panel
                .stack
                .visible_child()?
                .downcast::<gtk::ScrolledWindow>()
                .ok()?
                .child()
        })
    }
}

impl Drop for LibraryPane {
    fn drop(&mut self) {
        if let (Some(directory), Some(watch)) = (self.directory.upgrade(), self.folder_watch.take())
        {
            directory.disconnect(watch);
        }
    }
}

pub(crate) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &crate::Directory,
    jobs: &crate::jobs::Jobs,
    reveal: impl Fn(&gio::File) + 'static,
    content_host: &gtk::Box,
    show_library: impl Fn(Option<gtk::ListView>) + 'static,
) -> LibraryPane {
    let reveal: Rc<dyn Fn(&gio::File)> = Rc::new(reveal);
    let active = Rc::new(RefCell::new(None::<Panel>));
    for place in [Place::Recent, Place::Starred] {
        let action = gio::SimpleAction::new(place.action(), None);
        action.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            active,
            move |_, _| {
                directory.open(&gio::File::for_uri(place.uri()));
                if place == Place::Starred
                    && let Some(panel) = active.borrow().as_ref()
                    && let Some(filters) = &panel.view.filters
                {
                    filters.reset();
                }
            }
        ));
        actions.add_action(&action);
    }
    for (name, parameter) in [
        ("edit-starred-selection", None),
        ("apply-starred-tag", Some(glib::VariantTy::STRING)),
    ] {
        let action = gio::SimpleAction::new(name, parameter);
        action.connect_activate(glib::clone!(
            #[weak]
            active,
            #[weak]
            window,
            move |_, parameter| {
                let Some(view) = active.borrow().as_ref().map(|panel| panel.view.clone()) else {
                    return;
                };
                if view.place != Place::Starred || view.selection.selection().is_empty() {
                    return;
                }
                if let Some(tag) = parameter.and_then(glib::Variant::str) {
                    let uris = view
                        .selected_items()
                        .into_iter()
                        .map(|item| item.uri)
                        .collect();
                    tag_ui::apply(window, uris, tag.to_owned());
                } else {
                    organize::edit_items(window, view);
                }
            }
        ));
        actions.add_action(&action);
    }
    let tag = gio::SimpleAction::new("starred-tag", Some(glib::VariantTy::STRING));
    tag.connect_activate(glib::clone!(
        #[weak]
        directory,
        #[weak]
        active,
        move |_, value| {
            let Some(tag) = value.and_then(glib::Variant::str) else {
                return;
            };
            directory.open(&gio::File::for_uri(Place::Starred.uri()));
            let view = active.borrow().as_ref().map(|panel| panel.view.clone());
            if let Some(filters) = view.as_ref().and_then(|view| view.filters.as_ref()) {
                filters.show_tag(tag);
            }
        }
    ));
    actions.add_action(&tag);
    let refresh = actions
        .lookup_action("refresh")
        .and_downcast::<gio::SimpleAction>()
        .expect("page refresh action");
    refresh.connect_activate(glib::clone!(
        #[weak]
        active,
        move |_, _| {
            if let Some(panel) = active.borrow().as_ref() {
                panel.view.reload();
            }
        }
    ));
    let update = glib::clone!(
        #[strong]
        jobs,
        #[weak]
        window,
        #[weak]
        content_host,
        #[weak]
        actions,
        #[weak]
        active,
        move |directory: &crate::Directory| {
            let next = directory.file().as_ref().and_then(Place::for_file);
            let previous = active.borrow_mut().take();
            if let Some(panel) = previous {
                content_host.remove(&panel.widget);
            }
            if let Some(place) = next {
                let panel = open_view(&window, directory, &jobs, place, reveal.clone(), &actions);
                content_host.append(&panel.widget);
                let list = panel.list.clone();
                active.replace(Some(panel));
                show_library(Some(list.clone()));
                list.grab_focus();
            } else {
                show_library(None);
            }
        }
    );
    update(directory);
    LibraryPane {
        active,
        directory: directory.downgrade(),
        folder_watch: Some(directory.connect_file_notify(update)),
    }
}

// Keep percent-encoded octets intact, including non-UTF-8 filenames and
// literal '?'/'#' in a local path. Opaque or malformed references stay private.
fn parsed_location(uri: &str) -> Option<glib::Uri> {
    let parsed = glib::Uri::parse(uri, glib::UriFlags::ENCODED).ok()?;
    (parsed.host().is_some()
        || parsed.scheme().eq_ignore_ascii_case("file") && parsed.path().starts_with('/'))
    .then_some(parsed)
}

pub(crate) fn can_save(uri: &str) -> bool {
    parsed_location(uri)
        .is_some_and(|u| u.userinfo().is_none() && u.query().is_none() && u.fragment().is_none())
}

// Validate the original entry before any GFile normalization could hide
// credentials. Copying must never resolve a GVfs path or mount a share.
fn copyable_location(uri: &str) -> Option<glib::GString> {
    if !can_save(uri) {
        return None;
    }
    if uri.starts_with("file:") {
        return Some(gio::File::for_path(crate::file_manager::local_uri(uri)?).uri());
    }
    Some(super::location::remote_uri(uri).ok()?.to_str())
}

pub(crate) fn display_component(last: &str) -> String {
    // A remote filename can contain bytes that GTK cannot display.
    // In that case keep its escaped spelling, including encoded NULs.
    glib::Uri::unescape_bytes(last, Some("/"))
        .ok()
        .and_then(|bytes| {
            std::str::from_utf8(&bytes)
                .ok()
                .filter(|text| !text.contains('\0'))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| last.into())
}

pub(crate) fn label_for_uri(uri: &str) -> String {
    let Some(parsed) = parsed_location(uri) else {
        return "Private file location".into();
    };
    let public = parsed.to_string_partial(
        glib::UriHideFlags::USERINFO | glib::UriHideFlags::QUERY | glib::UriHideFlags::FRAGMENT,
    );
    if let Ok((path, None)) = glib::filename_from_uri(&public) {
        glib::filename_display_name(path).into()
    } else {
        public.into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StarRead {
    Idle,
    Reading,
    Rescan,
    Closed,
}

impl StarRead {
    // Only the transition out of Idle dispatches a worker.
    fn request(state: &Cell<Self>) -> bool {
        match state.get() {
            Self::Idle => {
                state.set(Self::Reading);
                true
            }
            Self::Reading | Self::Rescan => {
                state.set(Self::Rescan);
                false
            }
            Self::Closed => false,
        }
    }
    fn next(state: &Cell<Self>) -> bool {
        match state.get() {
            Self::Rescan => {
                state.set(Self::Reading);
                true
            }
            Self::Reading => {
                state.set(Self::Idle);
                false
            }
            Self::Idle | Self::Closed => false,
        }
    }
}
struct View {
    place: Place,
    items: gio::ListStore,
    selection: gtk::SelectionModel,
    order: Cell<u32>,
    catalog: RefCell<Option<catalog::Catalog>>,
    status: gtk::Label,
    star_read: Cell<StarRead>,
    recent_watch: RefCell<Option<(gtk::RecentManager, glib::SignalHandlerId)>>,
    confirmation: RefCell<Option<gtk::Dialog>>,
    filters: Option<organize::Filters>,
}

impl View {
    fn reload(self: &Rc<Self>) {
        if self.star_read.get() == StarRead::Closed {
            return;
        }
        if self.place == Place::Recent {
            if history_enabled() {
                if self.recent_watch.borrow().is_none() {
                    let manager = gtk::RecentManager::default();
                    let id = manager.connect_changed(glib::clone!(
                        #[weak(rename_to = view)]
                        self,
                        move |_| view.reload()
                    ));
                    self.recent_watch.replace(Some((manager, id)));
                }
                self.fill(recent().into_iter().map(stars::Item::recent).collect());
            } else {
                self.disconnect_recent();
                self.fill(Vec::new());
            }
            return;
        }
        if !StarRead::request(&self.star_read) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let result = gio::spawn_blocking(|| {
                    let dir = stars_dir();
                    let records = stars::all(&dir)?;
                    catalog::Catalog::read(&dir).map(|catalog| (records, catalog))
                })
                .await;
                let Some(view) = weak.upgrade() else {
                    break;
                };
                if view.star_read.get() == StarRead::Closed {
                    break;
                }
                if StarRead::next(&view.star_read) {
                    continue;
                }
                match result {
                    Ok(Ok((items, catalog))) => {
                        view.follow_tag(catalog);
                        view.fill(items);
                    }
                    Ok(Err(e)) => view
                        .status
                        .set_label(&format!("Could not load Starred: {e}")),
                    Err(_) => view.status.set_label("Could not load Starred"),
                }
                break;
            }
        });
    }

    // Keep only the tag criterion in sync. Filename words, Include unstarred
    // and the minimum rating belong to the user and must remain unchanged.
    fn follow_tag(&self, next: catalog::Catalog) {
        if let Some(filters) = &self.filters
            && let Some(previous) = self.catalog.borrow().as_ref()
            && previous.epoch != next.epoch
        {
            let text = filters.query.text();
            if let Some((start, _)) = text
                .match_indices('#')
                .find(|(i, _)| *i == 0 || text[..*i].ends_with(char::is_whitespace))
            {
                let tag = text[start + 1..].trim();
                let name = next.display(previous.stored_name(tag));
                if !tag.is_empty() && name != tag {
                    filters
                        .query
                        .set_text(&format!("{}#{name}", &text[..start]));
                }
            }
        }
        self.catalog.replace(Some(next));
    }

    fn disconnect_recent(&self) {
        if let Some((manager, id)) = self.recent_watch.take() {
            manager.disconnect(id);
        }
    }

    fn fill(&self, items: Vec<stars::Item>) {
        let rows: Vec<_> = items.into_iter().map(glib::BoxedAnyObject::new).collect();
        if let Some(filters) = &self.filters {
            filters.load(rows);
            self.refilter();
        } else {
            self.show_rows(&rows, false);
        }
    }

    fn refilter(&self) {
        if let Some(filters) = &self.filters {
            filters.show(self);
        }
    }

    fn show_rows(&self, rows: &[glib::BoxedAnyObject], filtered: bool) {
        let previous: std::collections::HashSet<_> =
            self.selected_items().into_iter().map(|i| i.uri).collect();
        let first = self.selection.selection().minimum();
        let mut sorted;
        let rows = if self.order.get() == 0 {
            rows
        } else {
            sorted = rows.to_vec();
            view::sort(&mut sorted, self.order.get());
            &sorted
        };
        self.items.splice(0, self.items.n_items(), rows);
        if !rows.is_empty() {
            let selected = gtk::Bitset::new_empty();
            if !previous.is_empty() {
                for (position, row) in rows.iter().enumerate() {
                    if previous.contains(&row.borrow::<stars::Item>().uri) {
                        selected.add(position as u32);
                    }
                }
            }
            if selected.is_empty() {
                self.selection.select_item(
                    if first == gtk::INVALID_LIST_POSITION {
                        0
                    } else {
                        first.min(self.items.n_items() - 1)
                    },
                    true,
                );
            } else {
                self.selection
                    .set_selection(&selected, &gtk::Bitset::new_range(0, self.items.n_items()));
            }
        }
        let text = if self.place == Place::Recent && !history_enabled() {
            tr("Recent file history is disabled in desktop settings.")
        } else if rows.is_empty() {
            match self.place {
                Place::Recent => tr("No recent files"),
                Place::Starred if filtered => tr("No starred files match these filters"),
                Place::Starred => tr("No starred files"),
            }
        } else {
            glib::GString::default()
        };
        self.status.set_label(&text);
    }

    fn item_at(&self, pos: u32) -> Option<stars::Item> {
        let row = self
            .items
            .item(pos)?
            .downcast::<glib::BoxedAnyObject>()
            .ok()?;
        Some(row.borrow::<stars::Item>().clone())
    }

    fn selected_items(&self) -> Vec<stars::Item> {
        let selected = self.selection.selection();
        (0..selected.size() as u32)
            .filter_map(|n| self.item_at(selected.nth(n)))
            .collect()
    }

    fn selected_item(&self) -> Option<stars::Item> {
        let selected = self.selection.selection();
        if selected.size() != 1 {
            return None;
        }
        self.item_at(selected.minimum())
    }

    fn selected(&self) -> Option<String> {
        self.selected_item().map(|item| item.uri)
    }
}

struct Panel {
    stack: gtk::Stack,
    widget: gtk::Box,
    list: gtk::ListView,
    view: Rc<View>,
    settings_watch: Option<(gtk::Settings, glib::SignalHandlerId, glib::SignalHandlerId)>,
    monitor: Option<gio::FileMonitor>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.view.star_read.set(StarRead::Closed);
        self.view.disconnect_recent();
        if let Some((settings, enabled, age)) = self.settings_watch.take() {
            settings.disconnect(enabled);
            settings.disconnect(age);
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        if let Some(confirm) = self.view.confirmation.take() {
            confirm.close();
        }
    }
}

fn open_view(
    parent: &gtk::ApplicationWindow,
    directory: &crate::Directory,
    jobs: &crate::jobs::Jobs,
    place: Place,
    reveal: Rc<dyn Fn(&gio::File)>,
    actions: &gio::SimpleActionGroup,
) -> Panel {
    let content = gtk::Box::builder()
        .name("odyssey-library")
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .vexpand(true)
        .margin_bottom(12)
        .build();
    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection: gtk::SelectionModel = if place == Place::Starred {
        gtk::MultiSelection::new(Some(model.clone())).upcast()
    } else {
        let recent = gtk::SingleSelection::new(Some(model.clone()));
        recent.set_can_unselect(true);
        recent.upcast()
    };
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        item.set_child(Some(
            &gtk::Label::builder()
                .xalign(0.)
                .margin_top(4)
                .margin_bottom(4)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
        ));
    });
    factory.connect_bind(|_, item| {
        let row = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        let display = row.borrow::<stars::Item>().label();
        label.set_label(&display);
        label.set_tooltip_text(Some(&display));
    });
    let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
    crate::context_menu::install_background_click(list.upcast_ref());
    list.add_css_class("odyssey-list");
    list.set_widget_name("odyssey-library-list");
    let list_scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .build();
    let scroll = gtk::Stack::new();
    scroll.add_named(&list_scroll, Some("list"));
    content.append(&scroll);
    let status = gtk::Label::builder().wrap(true).build();
    let empty_icon = crate::finder_icons::image(
        if place == Place::Recent {
            "document-open-recent-symbolic"
        } else {
            "starred-symbolic"
        },
        48,
    );
    empty_icon.add_css_class("dim-label");
    let message = gtk::Box::new(gtk::Orientation::Vertical, 10);
    message.append(&empty_icon);
    message.append(&status);
    content.append(&message);
    let update_empty = glib::clone!(
        #[weak]
        scroll,
        #[weak]
        message,
        #[weak]
        empty_icon,
        #[weak]
        status,
        move |model: &gio::ListStore| {
            let empty = model.n_items() == 0;
            scroll.set_visible(!empty);
            message.set_vexpand(empty);
            message.set_valign(gtk::Align::Center);
            empty_icon.set_visible(empty);
            if empty {
                status.add_css_class("title-3");
            } else {
                status.remove_css_class("title-3");
            }
        }
    );
    update_empty(&model);
    model.connect_items_changed(move |model, _, _, _| update_empty(model));
    let view = Rc::new(View {
        place,
        items: model,
        selection: selection.clone(),
        order: Cell::new(0),
        catalog: RefCell::default(),
        status,
        star_read: Cell::new(StarRead::Idle),
        recent_watch: RefCell::default(),
        confirmation: RefCell::default(),
        filters: (place == Place::Starred).then(organize::Filters::new),
    });
    if let Some(filters) = &view.filters {
        filters.install(parent, &view, &content);
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.add_css_class("od-library-actions");
    content.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&buttons)
            .build(),
    );
    let open = gtk::Button::with_label(&tr("Open"));
    let show = gtk::Button::with_label(&tr("Show in Folder"));
    let forget = gtk::Button::with_label(&if place == Place::Recent {
        tr("Clear Recent History…")
    } else {
        tr("Unstar")
    });
    buttons.append(&open);
    buttons.append(&show);
    let copy = gtk::Button::with_label(&tr("Copy Location (URI)"));
    buttons.append(&copy);
    copy.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |button| {
            if view.star_read.get() != StarRead::Closed
                && let Some(uri) = view.selected().and_then(|uri| copyable_location(&uri))
            {
                button.clipboard().set_text(&uri);
            }
        }
    ));
    buttons.append(&forget);
    let update = glib::clone!(
        #[weak]
        view,
        #[weak]
        forget,
        #[weak]
        open,
        #[weak]
        show,
        #[weak]
        copy,
        #[weak]
        actions,
        move || {
            let item = view.selected_item();
            let editable = view.place == Place::Starred && !view.selection.selection().is_empty();
            for key in ["edit-starred-selection", "apply-starred-tag"] {
                if let Some(action) = actions
                    .lookup_action(key)
                    .and_downcast::<gio::SimpleAction>()
                {
                    action.set_enabled(editable);
                }
            }
            open.set_sensitive(item.is_some());
            show.set_sensitive(item.is_some());
            copy.set_sensitive(
                item.as_ref()
                    .and_then(|i| copyable_location(&i.uri))
                    .is_some(),
            );
            if view.place == Place::Starred {
                let selection = view.selection.selection();
                forget.set_sensitive(
                    (0..selection.size() as u32)
                        .any(|n| view.item_at(selection.nth(n)).is_some_and(|i| i.starred)),
                );
            }
        }
    );
    update();
    selection.connect_selection_changed(move |_, _, _| update());
    for (button, open_file) in [(&open, true), (&show, false)] {
        button.connect_clicked(glib::clone!(
            #[weak]
            parent,
            #[weak]
            directory,
            #[weak]
            buttons,
            #[strong]
            view,
            #[strong]
            reveal,
            move |_| {
                let Some(uri) = view.selected() else { return };
                if view.star_read.get() == StarRead::Closed || !buttons.is_sensitive() {
                    return;
                }
                buttons.set_sensitive(false);
                glib::spawn_future_local(glib::clone!(
                    #[strong]
                    view,
                    #[strong]
                    reveal,
                    async move {
                        visit(&uri, open_file, &parent, &directory, &view, &*reveal).await;
                        buttons.set_sensitive(true);
                    }
                ));
            }
        ));
    }
    if place == Place::Starred {
        view::install(
            &view,
            &scroll,
            &list_scroll,
            &content,
            actions,
            view::Controls::new(
                &view,
                parent,
                directory,
                jobs,
                &list,
                [&open, &show, &copy, &forget],
            ),
        );
    }
    list.connect_activate(move |_, position| {
        selection.select_item(position, true);
        open.emit_clicked();
    });
    forget.connect_clicked(glib::clone!(
        #[weak]
        parent,
        #[strong]
        view,
        move |_| {
            if view.star_read.get() != StarRead::Closed {
                glib::spawn_future_local(forget_selected(
                    parent,
                    view.clone(),
                    view.selected_items(),
                ));
            }
        }
    ));
    let settings_watch = if place == Place::Recent
        && let Some(settings) = gtk::Settings::default()
    {
        let notify = glib::clone!(
            #[weak]
            view,
            move |_: &gtk::Settings| view.reload()
        );
        let enabled = settings.connect_gtk_recent_files_enabled_notify(notify.clone());
        let age = settings.connect_gtk_recent_files_max_age_notify(notify);
        Some((settings, enabled, age))
    } else {
        None
    };
    let monitor = if place == Place::Starred
        && let Ok(monitor) = gio::File::for_path(stars_dir())
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
    {
        monitor.connect_changed(glib::clone!(
            #[weak]
            view,
            move |_, file, other, _| {
                if [Some(file), other].into_iter().flatten().any(|f| {
                    f.basename().is_some_and(|name| {
                        name.as_os_str().len() == 64 || name.as_os_str() == ".tag-catalog"
                    })
                }) {
                    view.reload();
                }
            }
        ));
        Some(monitor)
    } else {
        None
    };
    view.reload();
    Panel {
        stack: scroll,
        widget: content,
        list,
        view,
        settings_watch,
        monitor,
    }
}

async fn visit(
    uri: &str,
    open_file: bool,
    parent: &gtk::ApplicationWindow,
    directory: &crate::Directory,
    view: &View,
    reveal: &dyn Fn(&gio::File),
) {
    if view.star_read.get() == StarRead::Closed || view.selected().as_deref() != Some(uri) {
        return;
    }
    let Some(selected) = view.selected_item() else {
        return;
    };
    let shareable = can_save(uri);
    let local_details =
        shareable && glib::filename_from_uri(uri).is_ok_and(|(_, host)| host.is_none());
    if !open_file && !shareable {
        view.status
            .set_label("Use Open to access this private file location.");
        return;
    }
    if !open_file && !local_details {
        if let Ok(file) = crate::places::remote_folder(uri) {
            reveal(&file);
        } else {
            view.status.set_label("Unsupported remote location.");
        }
        return;
    }
    let file = gio::File::for_uri(uri);
    let info = file
        .query_info_future(
            "standard::type,access::can-read",
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await;
    if view.star_read.get() == StarRead::Closed || view.selected().as_deref() != Some(uri) {
        return;
    }
    let folder = view.place == Place::Starred
        && info
            .as_ref()
            .is_ok_and(|i| i.file_type() == gio::FileType::Directory);
    match info {
        Ok(info) if open_file && crate::read_denied(&info) => {
            view.status
                .set_label("Permission denied. This file cannot be read.");
            return;
        }
        Ok(info) if folder || info.file_type() == gio::FileType::Regular => (),
        Ok(_) => {
            view.status
                .set_label("This location no longer refers to a regular file.");
            return;
        }
        Err(e) => {
            if local_details {
                view.status.set_label(&format!("File unavailable: {e}"));
            } else {
                view.status
                    .set_label("File unavailable. Check the connection or access permissions.");
            }
            return;
        }
    }
    let record = selected.clone();
    let verified = gio::spawn_blocking(move || stars::validate(&record)).await;
    if view.star_read.get() == StarRead::Closed || view.selected_item().as_ref() != Some(&selected)
    {
        return;
    }
    if !matches!(verified, Ok(Ok(()))) {
        view.status.set_label(
            "The file has changed or is unavailable. Your tags and rating have been kept.",
        );
        return;
    }
    if open_file && folder {
        directory.open(&file);
    } else if open_file {
        let ctx = gtk::prelude::WidgetExt::display(parent).app_launch_context();
        match gio::AppInfo::launch_default_for_uri_future(uri, Some(&ctx)).await {
            Ok(()) => {
                if shareable {
                    remember(&file);
                }
            }
            Err(e) if local_details => view.status.set_label(&format!("Could not open file: {e}")),
            Err(_) => view.status.set_label("Could not open the remote file."),
        }
    } else {
        reveal(&file);
    }
}

async fn forget_selected(
    parent: gtk::ApplicationWindow,
    view: Rc<View>,
    mut selected: Vec<stars::Item>,
) {
    if view.star_read.get() == StarRead::Closed {
        return;
    }
    if let Some(confirm) = view.confirmation.borrow().as_ref() {
        confirm.present();
        return;
    }
    let prompt = if view.place == Place::Recent {
        Some((
            "Clear desktop recent-file history?",
            "This removes all entries from the shared GTK recent-file list for all applications."
                .to_owned(),
            "Clear History",
        ))
    } else {
        selected.retain(|item| item.starred);
        if selected.is_empty() {
            return;
        }
        selected.iter().any(|item| item.annotation != stars::Annotation::default()).then(|| {
            let location = if selected.len() == 1 {label_for_uri(&selected[0].uri)} else {format!("{} items",selected.len())};
            (
                "Remove from Starred?",
                format!("{location}\n\nYour tags and rating will be kept. Use “Include unstarred items” to see them."),
                "Unstar",
            )
        })
    };
    if let Some((title, details, action)) = prompt {
        let confirm = gtk::MessageDialog::builder()
            .text(title)
            .secondary_text(details)
            .modal(true)
            .transient_for(&parent)
            .destroy_with_parent(true)
            .build();
        confirm.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
        confirm
            .add_button(action, gtk::ResponseType::Accept)
            .add_css_class("destructive-action");
        confirm.set_default_response(gtk::ResponseType::Cancel);
        view.confirmation.replace(Some(confirm.clone().upcast()));
        let answer = confirm.run_future().await;
        view.confirmation.take();
        confirm.close();
        if answer != gtk::ResponseType::Accept || view.star_read.get() == StarRead::Closed {
            return;
        }
    }
    if view.place == Place::Recent {
        if let Err(error) = gtk::RecentManager::default().purge_items() {
            view.status
                .set_label(&format!("Could not clear history: {error}"));
            return;
        }
    } else {
        // Compare each exact record shown to the user, even if selection
        // changed while the confirmation or the worker was running.
        let result = gio::spawn_blocking(move || {
            let dir = stars_dir();
            let mut errors = selected
                .iter()
                .filter_map(|item| stars::unstar(&dir, item).err());
            errors.next().map(|first| (1 + errors.count(), first))
        })
        .await;
        if view.star_read.get() == StarRead::Closed {
            return;
        }
        let message = match result {
            Ok(None) => None,
            Ok(Some((count, e))) => Some(format!("Could not unstar {count} item(s): {e}")),
            Err(_) => Some("Could not unstar files".to_owned()),
        };
        if let Some(message) = message {
            let error = gtk::MessageDialog::builder()
                .text("Some items could not be removed from Starred")
                .secondary_text(message)
                .transient_for(&parent)
                .destroy_with_parent(true)
                .buttons(gtk::ButtonsType::Close)
                .build();
            error.connect_response(|dialog, _| dialog.close());
            error.present();
        }
    }
    view.reload();
}
