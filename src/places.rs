mod bookmarks;
mod breadcrumbs;
mod connect;
pub(crate) mod library;
mod location;
mod mounts;
mod trash_indicator;
mod tree;

pub(crate) use location::{Location, mount_key, remote_folder};
pub(crate) use mounts::MountWatch;
use std::rc::Rc;

use crate::customize::sidebar_item;
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::Backend;

// A GVfs mount can expose a FUSE path even for a non-native URI. Validate
// the address without constructing another GFile or contacting the server.
pub(crate) fn backend(file: &gio::File) -> Backend {
    if file.is_native() {
        Backend::Native
    } else if valid_remote_uri(&file.uri()) {
        Backend::Remote
    } else {
        Backend::Unsupported
    }
}

// D-Bus input validation runs on the bus worker, where constructing a
// GVfs-backed GFile could itself require a synchronous D-Bus round trip.
pub(crate) fn valid_remote_uri(uri: &str) -> bool {
    location::remote_uri(uri).is_ok()
}

fn section_label(title: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .margin_start(10)
        .margin_top(10)
        .margin_bottom(2)
        .css_classes(["odyssey-section-label"])
        .build()
}

// Link each section to the buttons actually present on this machine. Missing
// XDG folders don't count, and a hidden sidebar can still update its sections.
#[derive(Default, Clone)]
struct Section {
    heading: Option<gtk::Label>,
    rows: Rc<std::cell::RefCell<Vec<glib::WeakRef<gtk::Button>>>>,
}

impl Section {
    fn new(menu: &gtk::Box, title: &str) -> Self {
        let heading = section_label(title);
        heading.set_visible(false);
        menu.append(&heading);
        Self {
            heading: Some(heading),
            ..Self::default()
        }
    }

    fn register(&self, key: &'static str, button: &gtk::Button) {
        sidebar_item(button, key);
        let Some(heading) = self.heading.clone() else {
            return;
        };
        self.rows.borrow_mut().push(button.downgrade());
        let rows = self.rows.clone();
        let update = move || {
            let visible = rows
                .borrow()
                .iter()
                .filter_map(glib::WeakRef::upgrade)
                .any(|row| row.get_visible());
            heading.set_visible(visible);
        };
        update();
        button.connect_visible_notify(move |_| update());
    }

    fn append(&self, menu: &gtk::Box, key: &'static str, button: gtk::Button) {
        self.register(key, &button);
        menu.append(&button);
    }
}

pub(super) fn sidebar(location: &Rc<Location>, jobs: &crate::jobs::Jobs) -> (gtk::Box, MountWatch) {
    let directory = &location.directory;
    let sidebar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(204)
        .css_classes(["odyssey-sidebar"])
        .accessible_role(gtk::AccessibleRole::Navigation)
        .build();

    let menu = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_start(10)
        .margin_end(10)
        .margin_bottom(6)
        .spacing(1)
        .build();
    let top = Section::default();
    top.append(&menu, "recent", library::Place::Recent.button(directory));
    let home = glib::home_dir();
    use glib::UserDirectory::{
        Desktop, Documents, Downloads, Music, Pictures, PublicShare, Videos,
    };
    let mut seen = std::collections::HashSet::from([home.clone()]);
    let public = glib::user_special_dir(PublicShare).unwrap_or_else(|| home.join("Public"));
    if public.is_absolute() && seen.insert(public.clone()) {
        checked_folder(
            &menu,
            directory,
            &top,
            ("shared", "Shared"),
            "finder-shared",
            public,
            Some("No public folder is configured"),
        );
    } else {
        top.append(
            &menu,
            "shared",
            unavailable("Shared", "finder-shared", "No public folder is configured"),
        );
    }

    let favorites = Section::new(&menu, "Favorites");
    checked_folder(
        &menu,
        directory,
        &favorites,
        ("applications", "Applications"),
        "finder-applications",
        "/usr/share/applications".into(),
        Some("System applications folder unavailable"),
    );
    for (kind, key, folder, icon) in [
        (Desktop, "desktop", "Desktop", "user-desktop-symbolic"),
        (
            Documents,
            "documents",
            "Documents",
            "folder-documents-symbolic",
        ),
        (
            Downloads,
            "downloads",
            "Downloads",
            "folder-download-symbolic",
        ),
        (Videos, "movies", "Videos", "folder-videos-symbolic"),
        (Music, "music", "Music", "folder-music-symbolic"),
        (Pictures, "pictures", "Pictures", "folder-pictures-symbolic"),
    ] {
        let path = glib::user_special_dir(kind).unwrap_or_else(|| home.join(folder));
        if path.is_absolute() && seen.insert(path.clone()) {
            let label = if kind == Videos { "Movies" } else { folder };
            checked_folder(&menu, directory, &favorites, (key, label), icon, path, None);
        }
    }
    favorites.append(&menu, "starred", library::Place::Starred.button(directory));
    let locations = Section::new(&menu, "Locations");
    locations.append(
        &menu,
        "home",
        folder_button(
            directory,
            "Home",
            "user-home-symbolic",
            gio::File::for_path(home),
        ),
    );
    locations.append(
        &menu,
        "filesystem",
        folder_button(
            directory,
            "File System",
            "drive-harddisk-symbolic",
            gio::File::for_path("/"),
        ),
    );
    let trash = place_button("Trash", "user-trash-symbolic");
    trash_indicator::watch(&trash);
    crate::trash_ui::install_drop(&trash, jobs);
    trash.connect_clicked(glib::clone!(
        #[weak]
        directory,
        move |_| directory.open(&gio::File::for_uri("trash:///"))
    ));
    directory.watch_folder(glib::clone!(
        #[weak]
        trash,
        move |directory| {
            if directory.is_trash() {
                trash.add_css_class("current");
            } else {
                trash.remove_css_class("current");
            }
        }
    ));
    locations.append(&menu, "trash", trash);
    locations.append(&menu, "connect", connect::button(location));
    let watch = mounts::install(&menu, location, jobs);

    bookmarks::install(&menu, location);

    let tags = section_label("Tags");
    sidebar_item(&tags, "tags");
    menu.append(&tags);
    append_tags(&menu);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&menu)
        .build();
    sidebar.append(&scroll);
    tree::install(&sidebar, &scroll, location);
    (sidebar, watch)
}

// A hidden slot preserves the configured order while each directory is checked
// independently. A slow mount cannot delay another folder or retain the sidebar.
fn checked_folder(
    menu: &gtk::Box,
    directory: &crate::Directory,
    section: &Section,
    (key, label): (&'static str, &'static str),
    icon: &'static str,
    path: std::path::PathBuf,
    missing: Option<&'static str>,
) {
    let slot = gtk::Box::builder().visible(false).build();
    menu.append(&slot);
    let file = gio::File::for_path(path);
    file.query_info_async(
        gio::FILE_ATTRIBUTE_STANDARD_TYPE,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT_IDLE,
        None::<&gio::Cancellable>,
        glib::clone!(
            #[weak]
            menu,
            #[weak]
            slot,
            #[weak]
            directory,
            #[strong]
            section,
            #[strong]
            file,
            move |result| {
                let button =
                    if result.is_ok_and(|info| info.file_type() == gio::FileType::Directory) {
                        Some(folder_button(&directory, label, icon, file))
                    } else {
                        missing.map(|message| unavailable(label, icon, message))
                    };
                if let Some(button) = button {
                    section.register(key, &button);
                    menu.insert_child_after(&button, Some(&slot));
                }
                menu.remove(&slot);
            }
        ),
    );
}

fn unavailable(label: &str, icon: &str, message: &str) -> gtk::Button {
    let button = place_button(label, icon);
    button.add_css_class("odyssey-unavailable");
    button.set_sensitive(false);
    button.set_tooltip_text(Some(message));
    button
}

fn folder_button(
    directory: &crate::Directory,
    label: &str,
    icon: &str,
    file: gio::File,
) -> gtk::Button {
    let button = place_button(label, icon);
    button.set_tooltip_text(Some(&file.parse_name()));
    button.connect_clicked(glib::clone!(
        #[weak]
        directory,
        #[strong]
        file,
        move |_| directory.open(&file)
    ));
    directory.watch_folder(glib::clone!(
        #[weak]
        button,
        move |directory| {
            if directory.file().is_some_and(|current| current.equal(&file)) {
                button.add_css_class("current");
            } else {
                button.remove_css_class("current");
            }
        }
    ));
    button
}

fn place_button(label: &str, icon: &str) -> gtk::Button {
    sidebar_button(label, &crate::finder_icons::image(icon, 18))
}

fn sidebar_button(label: &str, icon: &impl IsA<gtk::Widget>) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(icon);
    row.append(
        &gtk::Label::builder()
            .label(label)
            .xalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    gtk::Button::builder()
        .child(&row)
        .css_classes(["odyssey-place"])
        .build()
}

fn append_tags(menu: &gtk::Box) {
    for (label, color) in [
        ("Red", [255, 91, 87]),
        ("Orange", [255, 159, 48]),
        ("Yellow", [255, 207, 52]),
        ("Green", [61, 194, 93]),
        ("Blue", [46, 148, 255]),
        ("Purple", [174, 107, 220]),
        ("Gray", [143, 143, 148]),
    ] {
        let dot = gtk::DrawingArea::builder()
            .content_width(18)
            .content_height(18)
            .can_target(false)
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        dot.set_draw_func(move |_, cr, w, h| {
            let [red, green, blue] = color.map(|v| f64::from(v) / 255.);
            cr.set_source_rgb(red, green, blue);
            cr.arc(
                f64::from(w) / 2.,
                f64::from(h) / 2.,
                6.,
                0.,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        });
        let button = sidebar_button(label, &dot);
        button.set_tooltip_text(Some(&format!("Filter Starred by #{label}")));
        button.set_action_target_value(Some(&label.to_variant()));
        button.set_action_name(Some("win.starred-tag"));
        sidebar_item(&button, "tags");
        menu.append(&button);
    }
    let all = place_button("All Tags…", "finder-tags");
    all.set_tooltip_text(Some("Search all tags in Starred"));
    all.set_action_target_value(Some(&"".to_variant()));
    all.set_action_name(Some("win.starred-tag"));
    sidebar_item(&all, "tags");
    menu.append(&all);
}

#[cfg(test)]
mod tests;
