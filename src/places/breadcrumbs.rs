//! A single path label keeps the accessible location stable across visits.
//! Each link carries the GFile URI, never a path reconstructed from display text.
use std::{fmt::Write, rc::Rc};

use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};

use super::Location;

fn name(file: &gio::File, home: &gio::File) -> glib::GString {
    if file.equal(home) {
        tr("Home")
    } else if file.has_uri_scheme("trash") {
        tr("Trash")
    } else if let Some(base) = file.basename().filter(|p| p.file_name().is_some()) {
        glib::filename_display_name(base)
    } else if file.is_native() {
        "/".into()
    } else {
        file.uri()
    }
}

fn markup(folder: &gio::File, home: &gio::File) -> String {
    let mut chain = vec![folder.clone()];
    while let Some(file) = chain.last() {
        if file.equal(home) || file.has_uri_scheme("trash") {
            break;
        }
        let Some(parent) = file.parent() else { break };
        chain.push(parent);
    }
    let mut path = String::new();
    for file in chain[1..].iter().rev() {
        let part = name(file, home);
        write!(
            path,
            "<a href=\"{}\">{}</a>",
            glib::markup_escape_text(&file.uri()),
            glib::markup_escape_text(&part),
        )
        .unwrap();
        if folder.is_native() {
            path.push_str("  ›  ");
        } else if !part.ends_with('/') {
            path.push('/');
        }
    }
    write!(
        path,
        "<b>{}</b>",
        glib::markup_escape_text(&name(folder, home))
    )
    .unwrap();
    path
}

pub(super) fn install(bar: &gtk::Box, location: &Rc<Location>) {
    // Text selection consumes Tab before GTK can move focus between links.
    // Ctrl+L still selects the full editable path.
    let label = gtk::Label::builder()
        .xalign(0.0)
        .single_line_mode(true)
        .hexpand(true)
        .css_classes(["odyssey-path", "odyssey-folder-title"])
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    label.connect_activate_link(glib::clone!(
        #[weak]
        location,
        #[upgrade_or]
        glib::Propagation::Stop,
        move |_, uri| {
            location.open_file(gio::File::for_uri(uri));
            glib::Propagation::Stop
        }
    ));
    let parents = gtk::MenuButton::builder()
        .icon_name("go-down-symbolic")
        .tooltip_text(tr("Parent Folders"))
        .has_frame(false)
        .build();
    let home = gio::File::for_path(glib::home_dir());
    location.directory.watch_folder(glib::clone!(
        #[weak]
        label,
        #[weak]
        parents,
        #[strong]
        home,
        move |directory| {
            let Some(folder) = directory.file() else {
                return;
            };
            if let Some(title) = super::library::title(&folder) {
                label.set_label(title);
                label.set_tooltip_text(None);
                parents.set_visible(false);
                return;
            }
            label.set_markup(&markup(&folder, &home));
            let path = if folder.is_native() {
                folder.parse_name()
            } else {
                folder.uri()
            };
            label.set_tooltip_text(Some(&path));
            parents.set_visible(!directory.is_trash() && folder.parent().is_some());
        }
    ));
    // Build the full list only when requested. Even an ellipsized prefix
    // remains accessible via the arrow keys, including parents above Home.
    parents.set_create_popup_func(glib::clone!(
        #[weak]
        location,
        move |button| {
            let Some(folder) = location.directory.file() else {
                return;
            };
            let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
            for file in std::iter::successors(folder.parent(), |f| f.parent()) {
                let title = name(&file, &home);
                let text = gtk::Label::builder()
                    .label(if title == "/" {
                        tr("File System")
                    } else {
                        title
                    })
                    .single_line_mode(true)
                    .xalign(0.0)
                    .max_width_chars(32)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .build();
                let row = gtk::Button::builder()
                    .child(&text)
                    .has_frame(false)
                    .tooltip_text(file.parse_name())
                    .build();
                row.connect_clicked(glib::clone!(
                    #[weak]
                    location,
                    #[weak]
                    button,
                    move |_| {
                        button.popdown();
                        location.open_file(file.clone());
                    }
                ));
                rows.append(&row);
            }
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(320)
                .child(&rows)
                .build();
            button.set_popover(Some(&gtk::Popover::builder().child(&scroll).build()));
        }
    ));
    let edit: gtk::Button =
        crate::tool_button(&tr("Edit location (Ctrl+L)"), "document-edit-symbolic");
    // Assistive activation can target an unfocused split pane.
    edit.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |_| location.edit()
    ));
    bar.add_css_class("odyssey-location");
    bar.append(&parents);
    bar.append(&label);
    bar.append(&edit);
}
