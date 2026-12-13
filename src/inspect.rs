//! Properties and previews are both requested explicitly. Listing a directory
//! does not inspect file contents or create preview widgets.
mod checksum;
mod permissions;
mod preview;
pub(crate) use preview::thumbnail;

use std::{cell::RefCell, rc::Rc, time::Duration};

use gtk::{gdk, gio, glib, prelude::*};

use crate::Directory;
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

fn properties(list: &gtk::ListView, file: gio::File) {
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
    let scroll = gtk::ScrolledWindow::builder()
        .child(&grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(208)
        .vexpand(true)
        .build();
    dialog.content_area().append(&scroll);
    let status = gtk::Label::new(Some("Reading properties…"));
    grid.attach(&status, 0, 0, 2, 1);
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
    let attributes = if file.is_native() {
        format!("{DETAILS},{}", permissions::ATTRIBUTES)
    } else {
        format!("{DETAILS},id::file,access::can-read,access::can-write")
    };
    file.query_info_async(
        &attributes,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        glib::Priority::DEFAULT,
        Some(&request),
        glib::clone!(
            #[strong]
            file,
            #[weak]
            grid,
            move |result| {
                let info = match result {
                    Ok(info) => info,
                    Err(error) => {
                        status.set_label(&format!("Could not read properties: {error}"));
                        return;
                    }
                };
                grid.remove(&status);
                let rows = details(&file, &info);
                let next_row = checksum::install(&grid, rows.len() as i32, &file, &info);
                if permissions::supported(&file, &info) {
                    permissions::install(&grid, next_row, &file, &info);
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
        }
    }

    fn clear(&self) {
        if let Some(request) = self.pending.take() {
            request.cancel();
        }
        self.view.set_child(gtk::Widget::NONE);
    }

    fn update(&self, model: &gtk::SelectionModel, directory: &Directory) {
        if !self.panel.is_mapped() {
            return;
        }
        self.clear();
        let Some(position) = selected(model) else {
            self.view
                .set_child(Some(&gtk::Label::new(Some("Select one file to preview."))));
            return;
        };
        let Some(path) = directory
            .file_at(position)
            .filter(|file| file.is_native())
            .and_then(|file| file.path())
            .filter(|_| directory.is_regular_file_at(position))
        else {
            self.view.set_child(Some(&gtk::Label::new(Some(
                "Preview requires a local regular file.",
            ))));
            return;
        };
        let gallery = self.gallery;
        let unsupported = "Select a local PNG or JPEG image for Gallery.";
        if gallery {
            let (mime, _) = gio::content_type_guess(Some(&path), None);
            if !matches!(mime.as_str(), "image/png" | "image/jpeg") {
                self.view
                    .set_child(Some(&gtk::Label::new(Some(unsupported))));
                return;
            }
        }
        let request = gio::Cancellable::new();
        self.pending.replace(Some(request.clone()));
        self.view
            .set_child(Some(&gtk::Label::new(Some("Loading preview…"))));
        let view = self.view.downgrade();
        glib::spawn_future_local(async move {
            // A burst of arrow keys should start only the last read.
            glib::timeout_future(Duration::from_millis(80)).await;
            if request.is_cancelled() {
                return;
            }
            let name = glib::filename_display_basename(&path);
            let cancel = request.clone();
            let result = gio::spawn_blocking(move || preview::read(&path, &cancel)).await;
            if request.is_cancelled() {
                return;
            }
            let Some(view) = view.upgrade() else { return };
            match result {
                Ok(Ok(Content::Text(_))) if gallery => {
                    view.set_child(Some(&gtk::Label::new(Some(unsupported))));
                }
                Ok(Ok(Content::Text(text))) => {
                    let widget = gtk::TextView::builder()
                        .editable(false)
                        .monospace(true)
                        .wrap_mode(gtk::WrapMode::WordChar)
                        .build();
                    widget.buffer().set_text(&text);
                    view.set_child(Some(&widget));
                }
                Ok(Ok(Content::Image(texture))) => {
                    let picture = gtk::Picture::for_paintable(&texture);
                    picture.set_alternative_text(Some(&name));
                    view.set_child(Some(&picture));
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
) {
    let group = gio::SimpleActionGroup::new();
    let show = gio::SimpleAction::new("properties", None);
    show.connect_activate(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        move |_, _| {
            if let Some(position) = list.model().as_ref().and_then(selected)
                && let Some(file) = directory.file_at(position)
            {
                properties(&list, file);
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
            let gallery = mode.state().is_some_and(|s| s.str() == Some("gallery"));
            toggle.set_enabled(dir.is_local() && !gallery);
            if !dir.is_local()
                && !gallery
                && let Some(panel) = preview.take()
            {
                body.remove(&panel.panel);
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
        move |_, _| {
            if let Some(panel) = preview.take() {
                body.remove(&panel.panel);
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
            let gallery = mode.state().is_some_and(|s| s.str() == Some("gallery"));
            if preview.borrow().as_ref().is_some_and(|p| p.gallery) == gallery {
                return;
            }
            if let Some(panel) = preview.take() {
                body.remove(&panel.panel);
            }
            toggle.set_enabled(directory.is_local() && !gallery);
            if gallery {
                let panel = Preview::new(true);
                body.insert_child_after(&panel.panel, list.parent().as_ref());
                panel.update(&model, &directory);
                preview.replace(Some(panel));
            }
        }
    ));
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
}
