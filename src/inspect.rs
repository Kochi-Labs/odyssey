//! Properties and previews are both requested explicitly. Listing a directory
//! does not inspect file contents or create preview widgets.
mod attributes;
mod disk;
pub(crate) use disk::{clear_thumbnail_cache, epoch as thumbnail_epoch};
mod checksum;
mod image_view;
mod permissions;
mod preview;
mod remote_permissions;
mod rich;
#[cfg(all(test, feature = "content-index"))]
pub(crate) use rich::benchmark_player;
mod thumbnail_cache;
use odyssey_core::backend::{Action, Backend};
pub(crate) use preview::{image_mime, local_image_candidate, thumbnail_candidate};
pub(crate) use rich::Kind as ThumbnailKind;

pub(crate) async fn thumbnail(
    file: gio::File,
    kind: Option<ThumbnailKind>,
    cancel: gio::Cancellable,
    epoch: u64,
) -> std::io::Result<gdk::Texture> {
    use std::io::ErrorKind;
    if cancel.is_cancelled() {
        return Err(ErrorKind::Interrupted.into());
    }
    if file.is_native() {
        let path = file.path().ok_or(ErrorKind::InvalidInput)?;
        if let Some(kind) = kind {
            return rich::thumbnail(path, kind, cancel, epoch).await;
        }
        gio::spawn_blocking(move || preview::thumbnail_in(&path, &cancel, epoch))
            .await
            .map_err(|_| ErrorKind::Other)?
    } else {
        gio::spawn_blocking(move || remote_thumbnail(&file, &cancel))
            .await
            .map_err(|_| ErrorKind::Other)?
    }
}

const GALLERY_HINT: &str =
    "Select a PNG, JPEG, GIF, WebP, BMP or ICO image, or a local PDF, Office document or video.";

pub(crate) fn remote(file: &gio::File) -> bool {
    crate::places::backend(file) == Backend::Remote
}

pub(crate) fn remote_thumbnail(
    file: &gio::File,
    cancel: &gio::Cancellable,
) -> std::io::Result<gdk::Texture> {
    match preview::remote(file, cancel, true)? {
        Content::Image(texture) => Ok(texture),
        Content::Text(_) | Content::TextPrefix(_) | Content::ScaledImage(_) => {
            Err(std::io::ErrorKind::InvalidData.into())
        }
    }
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use gtk::{gdk, gio, glib, prelude::*};

use crate::{Directory, files::gallery_active, i18n::tr, jobs::Jobs};
use preview::Content;

const DETAILS: &str = "standard::display-name,standard::type,standard::fast-content-type,standard::size,standard::symlink-target,time::modified";

fn details(file: &gio::File, info: &gio::FileInfo) -> Vec<(&'static str, String)> {
    let kind = match info.file_type() {
        gio::FileType::Directory => "Folder".into(),
        gio::FileType::SymbolicLink => "Symbolic link".into(),
        gio::FileType::Regular => info
            .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            .map(|mime| gio::content_type_get_description(&mime).to_string())
            .unwrap_or_else(|| "File".into()),
        gio::FileType::Special => "Special file".into(),
        _ => "Unknown".into(),
    };
    let size = if info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE) && info.size() >= 0 {
        format!("{} bytes", info.size())
    } else {
        "Unavailable".into()
    };
    let modified = info
        .modification_date_time()
        .and_then(|d| d.to_local().ok())
        .and_then(|d| d.format("%c %Z").ok())
        .map_or_else(|| "Unavailable".into(), |s| s.to_string());
    let mut rows = vec![
        ("Name", info.display_name().to_string()),
        ("Type", kind),
        ("Size", size),
        ("Location", file.parse_name().to_string()),
        ("Modified", modified),
    ];
    if !file.is_native() && !file.has_uri_scheme("trash") {
        let access = |key: &str| info.has_attribute(key).then(|| info.boolean(key));
        let label = match (access("access::can-read"), access("access::can-write")) {
            (Some(true), Some(true)) => "Read and write",
            (Some(true), Some(false)) => "Read only",
            (Some(false), Some(true)) => "Write only",
            (Some(false), Some(false)) => "Access denied",
            (Some(true), None) => "Readable, write access unknown",
            (Some(false), None) => "Read denied, write access unknown",
            (None, Some(true)) => "Writable, read access unknown",
            (None, Some(false)) => "Write denied, read access unknown",
            (None, None) => "Unknown",
        };
        rows.push(("Access", label.into()));
        rows.extend(permissions::ownership(info));
        if info.has_attribute("unix::mode") {
            rows.push((
                "Permissions",
                format!("{:04o}", info.attribute_uint32("unix::mode") & 0o7777),
            ));
        }
    }
    if info.file_type() == gio::FileType::SymbolicLink {
        let target = info.symlink_target().map_or_else(
            || "Unavailable".into(),
            |path| glib::filename_display_name(path).to_string(),
        );
        rows.push(("Link target", target));
        rows.push((
            "Permissions",
            "Symbolic links cannot be edited here. The target is never changed.".into(),
        ));
    } else if permissions::supported(file, info) {
        rows.extend(permissions::ownership(info));
    }
    rows
}

fn properties_scroll(grid: &gtk::Grid) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(208)
        .vexpand(true)
        .build()
}

pub(super) fn properties(
    list: &gtk::ListView,
    directory: &Directory,
    file: gio::File,
    jobs: &Jobs,
) {
    let Some(parent) = list.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dialog = gtk::Dialog::builder()
        .title("Properties")
        .default_width(460)
        .default_height(if file.is_native() { 555 } else { 300 })
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.set_default_response(gtk::ResponseType::Close);
    let grid = gtk::Grid::builder()
        .column_spacing(16)
        .row_spacing(8)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();
    dialog.content_area().append(&properties_scroll(&grid));
    let request = gio::Cancellable::new();
    let row = gtk::prelude::RootExt::focus(&parent).map(|row| row.downgrade());
    dialog.connect_response(glib::clone!(
        #[strong]
        request,
        #[weak_allow_none]
        list,
        move |dialog, _| {
            request.cancel();
            dialog.destroy();
            let Some(list) = list else { return };
            if let Some(parent) = list.root().and_downcast::<gtk::Window>() {
                parent.present();
            }
            if let Some(row) = row.as_ref().and_then(glib::WeakRef::upgrade)
                && row.is_mapped()
                && row.grab_focus()
            {
                return;
            }
            list.grab_focus();
        }
    ));
    dialog.present();
    load_properties(&grid, directory, &file, &request, jobs);
}

fn load_properties(
    grid: &gtk::Grid,
    directory: &Directory,
    file: &gio::File,
    request: &gio::Cancellable,
    jobs: &Jobs,
) {
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }
    let status = gtk::Label::new(Some("Reading properties…"));
    grid.attach(&status, 0, 0, 2, 1);
    let attributes = if file.is_native() {
        format!("{DETAILS},{}", permissions::ATTRIBUTES)
    } else {
        format!("{DETAILS},{}", remote_permissions::ATTRIBUTES)
    };
    file.query_info_async(
        &attributes,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        glib::Priority::DEFAULT,
        Some(request),
        glib::clone!(
            #[strong]
            jobs,
            #[strong]
            request,
            #[weak]
            directory,
            #[strong]
            file,
            #[weak]
            grid,
            move |result| {
                let info = match result {
                    Ok(info) => info,
                    Err(_) if !file.is_native() => {
                        status.set_label(
                            "Could not read properties. Check your connection and access.",
                        );
                        return;
                    }
                    Err(error) => {
                        status.set_label(&format!("Could not read properties: {error}"));
                        return;
                    }
                };
                grid.remove(&status);
                let rows = details(&file, &info);
                let next_row = checksum::install(&grid, rows.len() as i32, &file, &info);
                if permissions::supported(&file, &info) {
                    let next_row = attributes::install(&grid, next_row, &file, &info);
                    permissions::install(&grid, next_row, &file, &info, &jobs);
                } else if remote(&file) && !directory.read_only() {
                    remote_permissions::install(
                        &grid, next_row, &file, &info, &directory, &request, &jobs,
                    );
                }
                for (i, (key, value)) in rows.into_iter().enumerate() {
                    let label = gtk::Label::builder()
                        .label(key)
                        .xalign(1.)
                        .yalign(0.)
                        .css_classes(["dim-label"])
                        .build();
                    let data = gtk::Label::builder()
                        .label(value)
                        .selectable(true)
                        .width_chars(24)
                        .hexpand(true)
                        .xalign(0.)
                        .wrap(true)
                        .max_width_chars(48)
                        .wrap_mode(gtk::pango::WrapMode::WordChar)
                        .build();
                    grid.attach(&label, 0, i as i32, 1, 1);
                    grid.attach(&data, 1, i as i32, 1, 1);
                }
            }
        ),
    );
}

struct Preview {
    gallery: bool,
    panel: gtk::Box,
    view: gtk::ScrolledWindow,
    pending: RefCell<Option<gio::Cancellable>>,
    current: RefCell<Option<gio::FileInfo>>,
    last_read: Cell<Option<Instant>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(request) = self.pending.take() {
            request.cancel();
        }
    }
}

impl Preview {
    fn new(gallery: bool) -> Self {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
        if !gallery {
            panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let title = gtk::Label::builder()
                .label("Preview")
                .hexpand(true)
                .xalign(0.)
                .css_classes(["heading"])
                .build();
            header.append(&title);
            let close = gtk::Button::builder()
                .label("Close Preview")
                .action_name("inspect.preview")
                .tooltip_text("Close Preview (Alt+P)")
                .build();
            header.append(&close);
            panel.append(&header);
        }
        let view = gtk::ScrolledWindow::builder()
            .vexpand(gallery)
            .min_content_height(if gallery { 72 } else { 160 })
            .margin_bottom(8)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        if gallery {
            view.set_vscrollbar_policy(gtk::PolicyType::Never);
        }
        panel.append(&view);
        Self {
            gallery,
            panel,
            view,
            pending: RefCell::default(),
            current: RefCell::default(),
            last_read: Cell::default(),
        }
    }

    fn clear(&self) {
        self.current.take();
        if let Some(request) = self.pending.take() {
            request.cancel();
        }
        self.view.set_child(gtk::Widget::NONE);
    }

    fn update(&self, model: &gtk::SelectionModel, directory: &Directory) {
        if !self.panel.is_mapped() {
            return;
        }
        if !directory.capabilities().allows(Action::Preview) {
            self.clear();
            self.view.set_child(Some(&gtk::Label::new(Some(
                "Preview unavailable offline. Press F5 to retry.",
            ))));
            return;
        }
        let Some(position) = selected(model) else {
            self.clear();
            self.view
                .set_child(Some(&gtk::Label::new(Some("Select one file to preview."))));
            return;
        };
        // Refresh replaces the FileInfo for a changed item. A sibling edit
        // or resort can keep the same selected object and its zoom level.
        let info = model.item(position).and_downcast::<gio::FileInfo>();
        if info.is_some() && self.current.borrow().as_ref() == info.as_ref() {
            return;
        }
        self.clear();
        self.current.replace(info);
        let Some(file) = directory.file_at(position).filter(|file| {
            (file.is_native() || remote(file))
                && directory.may_open(position)
                && directory.is_regular_file_at(position)
        }) else {
            self.view.set_child(Some(&gtk::Label::new(Some(
                "Select a readable regular file.",
            ))));
            return;
        };
        if self.gallery {
            let (mime, _) = gio::content_type_guess(file.basename(), None);
            if !(image_mime(&mime) || file.is_native() && ThumbnailKind::from_mime(&mime).is_some())
            {
                self.view
                    .set_child(Some(&gtk::Label::new(Some(GALLERY_HINT))));
                return;
            }
        }
        // A saved Gallery layout alone never opts a network folder into reads.
        if self.gallery && !file.is_native() {
            let load = gtk::Button::with_label("Load Remote Preview (up to 8 MiB)");
            load.set_halign(gtk::Align::Center);
            let request = self.begin();
            load.connect_clicked(glib::clone!(
                #[weak(rename_to = view)]
                self.view,
                move |_| Self::load(&view, file.clone(), true, request.clone(), false)
            ));
            self.view.set_child(Some(&load));
            return;
        }
        // An isolated selection can load on the next main-loop turn. Delay
        // only rapid changes so keyboard repeats don't queue a decode per key.
        let now = Instant::now();
        let rapid = self
            .last_read
            .replace(Some(now))
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(90));
        Self::load(&self.view, file, self.gallery, self.begin(), rapid);
    }

    fn begin(&self) -> gio::Cancellable {
        let request = gio::Cancellable::new();
        self.pending.replace(Some(request.clone()));
        request
    }

    fn load(
        view: &gtk::ScrolledWindow,
        file: gio::File,
        gallery: bool,
        request: gio::Cancellable,
        rapid: bool,
    ) {
        view.set_child(Some(&gtk::Label::new(Some("Loading preview…"))));
        let view = view.downgrade();
        glib::spawn_future_local(async move {
            // A burst of arrow keys should start only the last read.
            if rapid {
                glib::timeout_future(Duration::from_millis(60)).await;
            }
            if request.is_cancelled() {
                return;
            }
            if file.is_native()
                && let Some(kind) =
                    ThumbnailKind::from_mime(&gio::content_type_guess(file.basename(), None).0)
            {
                rich::load(view, file, kind, request).await;
                return;
            }
            let name = file.basename().map(glib::filename_display_basename);
            let cancel = request.clone();
            let result = gio::spawn_blocking(move || {
                if file.is_native() {
                    let path = file.path().ok_or(std::io::ErrorKind::InvalidInput)?;
                    preview::read(&path, &cancel)
                } else {
                    preview::remote(&file, &cancel, false)
                }
            })
            .await;
            if request.is_cancelled() {
                return;
            }
            let Some(view) = view.upgrade() else { return };
            match result {
                Ok(Ok(Content::Text(_) | Content::TextPrefix(_))) if gallery => {
                    view.set_child(Some(&gtk::Label::new(Some(GALLERY_HINT))));
                }
                Ok(Ok(content @ (Content::Text(_) | Content::TextPrefix(_)))) => {
                    let (text, partial) = match content {
                        Content::Text(text) => (text, false),
                        Content::TextPrefix(text) => (text, true),
                        _ => unreachable!(),
                    };
                    let widget = gtk::TextView::builder()
                        .editable(false)
                        .monospace(true)
                        .wrap_mode(gtk::WrapMode::WordChar)
                        .build();
                    widget.buffer().set_text(&text);
                    if partial {
                        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
                        let note = gtk::Label::new(Some("Partial preview · first 64 KiB"));
                        note.add_css_class("dim-label");
                        content.append(&note);
                        let scroll = gtk::ScrolledWindow::builder()
                            .vexpand(true)
                            .hscrollbar_policy(gtk::PolicyType::Never)
                            .child(&widget)
                            .build();
                        content.append(&scroll);
                        view.set_child(Some(&content));
                    } else {
                        view.set_child(Some(&widget));
                    }
                }
                Ok(Ok(Content::Image(texture))) => {
                    image_view::show(&view, texture, name.as_deref());
                }
                Ok(Ok(Content::ScaledImage(texture))) => {
                    let label = tr("Scaled preview");
                    let title = name
                        .as_deref()
                        .map_or_else(|| label.to_string(), |name| format!("{label} · {name}"));
                    image_view::show(&view, texture, Some(&title));
                }
                result => {
                    let message = result.ok().and_then(Result::err).map_or_else(
                        || "Preview unavailable".into(),
                        |e| format!("Preview unavailable: {e}"),
                    );
                    let label = gtk::Label::builder()
                        .label(message)
                        .wrap(true)
                        .wrap_mode(gtk::pango::WrapMode::WordChar)
                        .build();
                    view.set_child(Some(&label));
                }
            }
        });
    }
}

fn selected(model: &gtk::SelectionModel) -> Option<u32> {
    let selection = model.selection();
    (selection.size() == 1).then(|| selection.minimum())
}

pub(super) fn install(
    body: &gtk::Box,
    list: &gtk::ListView,
    directory: &Directory,
    mode: &gio::SimpleAction,
    actions: &impl IsA<gio::ActionMap>,
    jobs: &Jobs,
) {
    let group = gio::SimpleActionGroup::new();
    let show = gio::SimpleAction::new("properties", None);
    show.connect_activate(glib::clone!(
        #[strong]
        jobs,
        #[weak]
        list,
        #[weak]
        directory,
        move |_, _| {
            if let Some(position) = list.model().as_ref().and_then(selected)
                && let Some(file) = directory.file_at(position)
            {
                properties(&list, &directory, file, &jobs);
            }
        }
    ));
    group.add_action(&show);

    let preview = Rc::new(RefCell::new(None::<Preview>));
    let model = list.model().expect("file list selection");
    let update = glib::clone!(
        #[weak]
        directory,
        #[weak]
        preview,
        move |model: &gtk::SelectionModel| {
            if let Some(panel) = preview.borrow().as_ref() {
                panel.update(model, &directory);
            }
        }
    );
    model.connect_selection_changed({
        let update = update.clone();
        move |model, _, _| update(model)
    });
    model.connect_items_changed({
        let update = update.clone();
        move |model, _, _, _| update(model)
    });
    body.connect_unmap(glib::clone!(
        #[weak]
        preview,
        move |_| {
            if let Some(panel) = preview.borrow().as_ref() {
                panel.clear();
            }
        }
    ));
    body.connect_map(glib::clone!(
        #[weak]
        model,
        move |_| update(&model)
    ));
    let toggle = gio::SimpleAction::new("preview", None);
    directory.watch_folder(glib::clone!(
        #[weak]
        toggle,
        #[weak]
        mode,
        #[weak]
        preview,
        #[weak]
        body,
        move |dir| {
            let gallery = gallery_active(&mode);
            toggle.set_enabled(!gallery && dir.capabilities().allows(Action::Preview));
            if !dir.is_local()
                && !gallery
                && let Some(panel) = preview.take()
            {
                body.remove(&panel.panel);
            }
        }
    ));
    directory.connect_status_notify(glib::clone!(
        #[weak]
        preview,
        #[weak]
        toggle,
        #[weak]
        mode,
        #[weak]
        model,
        move |dir| {
            if dir.is_local() {
                return;
            }
            let available = dir.capabilities().allows(Action::Preview);
            // Keep Close Preview usable if a mounted share goes offline.
            toggle.set_enabled(!gallery_active(&mode) && (available || preview.borrow().is_some()));
            if let Some(panel) = preview.borrow().as_ref()
                && (!available || panel.current.borrow().is_none())
            {
                panel.update(&model, dir);
            }
        }
    ));
    toggle.connect_activate(glib::clone!(
        #[strong]
        preview,
        #[weak]
        body,
        #[weak]
        list,
        #[weak]
        model,
        #[weak]
        directory,
        move |action, _| {
            if let Some(panel) = preview.take() {
                body.remove(&panel.panel);
                action.set_enabled(directory.capabilities().allows(Action::Preview));
                list.grab_focus();
            } else {
                let panel = Preview::new(false);
                body.append(&panel.panel);
                panel.update(&model, &directory);
                preview.replace(Some(panel));
            }
        }
    ));
    // Only one preview follows this selection. Gallery replaces an open
    // Alt+P panel and disposes of the large image as soon as the mode changes.
    mode.connect_state_notify(glib::clone!(
        #[weak]
        body,
        #[weak]
        toggle,
        #[weak]
        list,
        #[weak]
        directory,
        #[weak]
        model,
        move |mode| {
            let gallery = gallery_active(mode);
            if preview.borrow().as_ref().is_some_and(|p| p.gallery) == gallery {
                return;
            }
            if let Some(panel) = preview.take() {
                body.remove(&panel.panel);
            }
            toggle.set_enabled(!gallery && directory.capabilities().allows(Action::Preview));
            if gallery {
                let panel = Preview::new(true);
                body.insert_child_after(&panel.panel, list.parent().as_ref());
                panel.update(&model, &directory);
                preview.replace(Some(panel));
            }
        }
    ));
    // The toolbar and the in-pane keyboard shortcuts share the same targets.
    let update_properties = glib::clone!(
        #[weak]
        show,
        move |model: &gtk::SelectionModel| {
            show.set_enabled(selected(model).is_some());
        }
    );
    update_properties(&model);
    model.connect_selection_changed(move |model, _, _| update_properties(model));
    actions.add_action(&show);
    actions.add_action(&toggle);
    group.add_action(&toggle);
    body.insert_action_group("inspect", Some(&group));
    let shortcuts = gtk::ShortcutController::new();
    for (key, action) in [
        (gdk::Key::KP_Enter, "inspect.properties"),
        (gdk::Key::Return, "inspect.properties"),
        (gdk::Key::p, "inspect.preview"),
    ] {
        shortcuts.add_shortcut(gtk::Shortcut::new(
            Some(gtk::KeyvalTrigger::new(key, gdk::ModifierType::ALT_MASK)),
            Some(gtk::NamedAction::new(action)),
        ));
    }
    body.add_controller(shortcuts);
}

#[cfg(test)]
mod tests;

#[test]
fn remote_actions_distinguish_read_only_writable_denied_and_unknown_access() {
    let file = gio::Vfs::local().file_for_uri("dav://example.invalid/item");
    let info = gio::FileInfo::new();
    info.set_file_type(gio::FileType::Regular);
    info.set_display_name("item");
    let access = || {
        details(&file, &info)
            .into_iter()
            .find(|(name, _)| *name == "Access")
            .map(|(_, text)| text)
    };
    assert_eq!(access().as_deref(), Some("Unknown"));
    info.set_attribute_boolean("access::can-read", true);
    info.set_attribute_boolean("access::can-write", false);
    assert_eq!(access().as_deref(), Some("Read only"));
    info.set_attribute_boolean("access::can-write", true);
    assert_eq!(access().as_deref(), Some("Read and write"));
    info.set_attribute_boolean("access::can-read", false);
    assert_eq!(access().as_deref(), Some("Write only"));
    info.set_attribute_string("owner::user", "sam");
    info.set_attribute_uint32("unix::gid", 42);
    info.set_attribute_uint32("unix::mode", 0o100640);
    let rows = details(&file, &info);
    assert!(rows.contains(&("Owner", "sam".into())));
    assert!(rows.contains(&("Group", "42".into())));
    assert!(rows.contains(&("Permissions", "0640".into())));
    assert!(!permissions::supported(&file, &info));
}
