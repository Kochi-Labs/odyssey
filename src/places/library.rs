mod stars;
#[cfg(test)]
mod tests;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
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

fn stars_dir() -> PathBuf {
    glib::user_data_dir().join("odyssey/starred")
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
enum Place {
    Recent,
    Starred,
}
impl Place {
    fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Starred => "Starred",
        }
    }
    fn action(self) -> &'static str {
        match self {
            Self::Recent => "recent-files",
            Self::Starred => "starred-files",
        }
    }
}

pub(super) fn append_buttons(menu: &gtk::Box) {
    for (place, icon) in [
        (Place::Recent, "document-open-recent-symbolic"),
        (Place::Starred, "starred-symbolic"),
    ] {
        let button = super::place_button(place.title(), icon);
        button.set_action_name(Some(&format!("win.{}", place.action())));
        menu.append(&button);
    }
}

pub(crate) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &crate::Directory,
    reveal: impl Fn(&Path) + 'static,
) {
    let reveal: Rc<dyn Fn(&Path)> = Rc::new(reveal);
    for place in [Place::Recent, Place::Starred] {
        let action = gio::SimpleAction::new(place.action(), None);
        let visible = glib::WeakRef::<gtk::Window>::new();
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            directory,
            #[strong]
            reveal,
            move |_, _| {
                if let Some(dialog) = visible.upgrade().filter(|w| w.is_visible()) {
                    dialog.present();
                } else {
                    let dialog = open_view(&window, &directory, place, reveal.clone());
                    visible.set(Some(&dialog));
                    dialog.present();
                }
            }
        ));
        actions.add_action(&action);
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

fn can_save(uri: &str) -> bool {
    parsed_location(uri)
        .is_some_and(|u| u.userinfo().is_none() && u.query().is_none() && u.fragment().is_none())
}

fn label_for_uri(uri: &str) -> String {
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
    selection: gtk::SingleSelection,
    status: gtk::Label,
    star_read: Cell<StarRead>,
    recent_watch: RefCell<Option<(gtk::RecentManager, glib::SignalHandlerId)>>,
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
                self.fill(recent());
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
                let result = gio::spawn_blocking(|| stars::list(&stars_dir())).await;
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
                    Ok(Ok(uris)) => view.fill(uris),
                    Ok(Err(e)) => view
                        .status
                        .set_label(&format!("Could not load Starred: {e}")),
                    Err(_) => view.status.set_label("Could not load Starred"),
                }
                break;
            }
        });
    }

    fn disconnect_recent(&self) {
        if let Some((manager, id)) = self.recent_watch.take() {
            manager.disconnect(id);
        }
    }

    fn fill(&self, uris: Vec<String>) {
        let previous = self.selected();
        let position = uris
            .iter()
            .position(|uri| Some(uri.as_str()) == previous.as_deref());
        let rows: Vec<_> = uris.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.items.splice(0, self.items.n_items(), &rows);
        if let Some(position) = position {
            self.selection.set_selected(position as u32);
        }
        let text = if self.place == Place::Recent && !history_enabled() {
            "Recent file history is disabled in desktop settings."
        } else if rows.is_empty() {
            match self.place {
                Place::Recent => "No recent files",
                Place::Starred => "No starred files",
            }
        } else {
            ""
        };
        self.status.set_label(text);
    }

    fn selected(&self) -> Option<String> {
        Some(
            self.selection
                .selected_item()?
                .downcast::<glib::BoxedAnyObject>()
                .ok()?
                .borrow::<String>()
                .clone(),
        )
    }
}

fn open_view(
    parent: &gtk::ApplicationWindow,
    directory: &crate::Directory,
    place: Place,
    reveal: Rc<dyn Fn(&Path)>,
) -> gtk::Window {
    let dialog = gtk::Window::builder()
        .title(place.title())
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .default_width(600)
        .default_height(440)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    dialog.set_child(Some(&content));
    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(model.clone()));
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
        let display = label_for_uri(&row.borrow::<String>());
        label.set_label(&display);
        label.set_tooltip_text(Some(&display));
    });
    let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build(),
    );
    let status = gtk::Label::builder().xalign(0.).wrap(true).build();
    content.append(&status);
    let view = Rc::new(View {
        place,
        items: model,
        selection: selection.clone(),
        status,
        star_read: Cell::new(StarRead::Idle),
        recent_watch: RefCell::default(),
    });
    dialog.connect_hide(glib::clone!(
        #[weak]
        view,
        move |_| {
            view.star_read.set(StarRead::Closed);
            view.disconnect_recent();
        }
    ));
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&buttons);
    let open = gtk::Button::with_label("Open");
    let show = gtk::Button::with_label("Show in Folder");
    let forget = gtk::Button::with_label(if place == Place::Recent {
        "Clear Recent History…"
    } else {
        "Unstar"
    });
    buttons.append(&open);
    buttons.append(&show);
    buttons.append(&forget);
    let needs_selection = [&open, &show]
        .into_iter()
        .chain((place == Place::Starred).then_some(&forget));
    for button in needs_selection {
        selection
            .bind_property("selected-item", button, "sensitive")
            .transform_to(|_, item: Option<glib::Object>| Some(item.is_some()))
            .sync_create()
            .build();
    }
    for (button, open_file) in [(&open, true), (&show, false)] {
        button.connect_clicked(glib::clone!(
            #[weak]
            dialog,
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
                if !buttons.is_sensitive() {
                    return;
                }
                buttons.set_sensitive(false);
                glib::spawn_future_local(glib::clone!(
                    #[strong]
                    view,
                    #[strong]
                    reveal,
                    async move {
                        visit(&uri, open_file, &dialog, &directory, &view, &*reveal).await;
                        buttons.set_sensitive(true);
                    }
                ));
            }
        ));
    }
    list.connect_activate(move |_, position| {
        selection.set_selected(position);
        open.emit_clicked();
    });
    forget.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[strong]
        view,
        move |_| {
            glib::spawn_future_local(forget_selected(dialog, view.clone()));
        }
    ));
    if place == Place::Recent
        && let Some(settings) = gtk::Settings::default()
    {
        let notify = glib::clone!(
            #[weak]
            view,
            move |_: &gtk::Settings| view.reload()
        );
        let enabled = settings.connect_gtk_recent_files_enabled_notify(notify.clone());
        let age = settings.connect_gtk_recent_files_max_age_notify(notify);
        let handlers = std::cell::Cell::new(Some((enabled, age)));
        dialog.connect_hide(move |_| {
            if let Some((enabled, age)) = handlers.take() {
                settings.disconnect(enabled);
                settings.disconnect(age);
            }
        });
    }
    if place == Place::Starred
        && let Ok(monitor) = gio::File::for_path(stars_dir())
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
    {
        monitor.connect_changed(glib::clone!(
            #[weak]
            view,
            move |_, file, other, _| {
                if [Some(file), other].into_iter().flatten().any(|f| {
                    f.basename()
                        .is_some_and(|name| name.as_os_str().len() == 64)
                }) {
                    view.reload();
                }
            }
        ));
        dialog.connect_hide(move |_| {
            monitor.cancel();
        });
    }
    view.reload();
    dialog
}

async fn visit(
    uri: &str,
    open_file: bool,
    dialog: &gtk::Window,
    directory: &crate::Directory,
    view: &View,
    reveal: &dyn Fn(&Path),
) {
    let shareable = can_save(uri);
    let local_details =
        shareable && glib::filename_from_uri(uri).is_ok_and(|(_, host)| host.is_none());
    if !open_file && !shareable {
        view.status
            .set_label("Use Open to access this private file location.");
        return;
    }
    let file = gio::File::for_uri(uri);
    let info = file
        .query_info_future(
            gio::FILE_ATTRIBUTE_STANDARD_TYPE,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await;
    if !dialog.is_visible() || view.selected().as_deref() != Some(uri) {
        return;
    }
    match info {
        Ok(info) if info.file_type() == gio::FileType::Regular => (),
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
    if open_file {
        let ctx = gtk::prelude::WidgetExt::display(dialog).app_launch_context();
        match gio::AppInfo::launch_default_for_uri_future(uri, Some(&ctx)).await {
            Ok(()) => {
                if shareable {
                    remember(&file);
                }
                dialog.close();
            }
            Err(e) if local_details => view.status.set_label(&format!("Could not open file: {e}")),
            Err(_) => view.status.set_label("Could not open the remote file."),
        }
    } else if let Some(path) = file.path() {
        dialog.close();
        reveal(&path);
    } else if let Some(folder) = file.parent() {
        dialog.close();
        directory.open(&folder);
    }
}

async fn forget_selected(dialog: gtk::Window, view: Rc<View>) {
    if view.place == Place::Recent {
        let confirm = gtk::MessageDialog::builder()
            .text("Clear desktop recent-file history?")
            .secondary_text("This removes all entries from the shared GTK recent-file list for all applications.")
            .modal(true)
            .transient_for(&dialog)
            .destroy_with_parent(true)
            .build();
        confirm.add_button("Cancel", gtk::ResponseType::Cancel);
        confirm.add_button("Clear History", gtk::ResponseType::Accept);
        confirm.set_default_response(gtk::ResponseType::Cancel);
        let answer = confirm.run_future().await;
        confirm.close();
        if answer != gtk::ResponseType::Accept {
            return;
        }
        if let Err(error) = gtk::RecentManager::default().purge_items() {
            view.status
                .set_label(&format!("Could not clear history: {error}"));
            return;
        }
    } else if let Some(uri) = view.selected() {
        match gio::spawn_blocking(move || stars::remove(&stars_dir(), &uri)).await {
            Ok(Ok(())) => (),
            Ok(Err(error)) => {
                view.status
                    .set_label(&format!("Could not unstar file: {error}"));
                return;
            }
            Err(_) => {
                view.status.set_label("Could not unstar file");
                return;
            }
        }
    }
    view.reload();
}
