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
use crate::i18n::{mark, tr};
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

    fn reserve(&self) -> usize {
        let mut rows = self.rows.borrow_mut();
        let index = rows.len();
        rows.push(glib::WeakRef::new());
        index
    }

    fn insert(&self, menu: &gtk::Box, index: usize, key: &'static str, button: gtk::Button) {
        // A slower query can finish after later buttons are already present.
        // Keep the configured order without creating hidden placeholder widgets.
        let previous = self.rows.borrow()[..index]
            .iter()
            .rev()
            .find_map(glib::WeakRef::upgrade);
        let anchor = previous
            .as_ref()
            .map(gtk::Button::upcast_ref::<gtk::Widget>)
            .or_else(|| self.heading.as_ref().map(gtk::Label::upcast_ref));
        sidebar_item(&button, key);
        self.rows.borrow()[index].set(Some(&button));
        menu.insert_child_after(&button, anchor);
        let Some(heading) = self.heading.clone() else {
            return;
        };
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
        self.insert(menu, self.reserve(), key, button);
    }
}

pub(super) struct Sidebar {
    pub widget: gtk::Box,
    pub mounts: MountWatch,
    #[cfg(feature = "trash-animation")]
    pub trash_icon: glib::WeakRef<gtk::Widget>,
}

pub(super) fn sidebar(
    location: &Rc<Location>,
    jobs: &crate::jobs::Jobs,
    actions: &gio::SimpleActionGroup,
) -> Sidebar {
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
            ("shared", mark("Shared")),
            "finder-shared",
            public,
            Some(mark("No public folder is configured")),
        );
    } else {
        top.append(
            &menu,
            "shared",
            unavailable(
                &tr("Shared"),
                "finder-shared",
                &tr("No public folder is configured"),
            ),
        );
    }

    let favorites = Section::new(&menu, &tr("Favorites"));
    checked_folder(
        &menu,
        directory,
        &favorites,
        ("applications", mark("Applications")),
        "finder-applications",
        "/usr/share/applications".into(),
        Some(mark("System applications folder unavailable")),
    );
    for (kind, key, folder, icon) in [
        (Desktop, "desktop", mark("Desktop"), "user-desktop-symbolic"),
        (
            Documents,
            "documents",
            mark("Documents"),
            "folder-documents-symbolic",
        ),
        (
            Downloads,
            "downloads",
            mark("Downloads"),
            "folder-download-symbolic",
        ),
        (Videos, "movies", "Videos", "folder-videos-symbolic"),
        (Music, "music", mark("Music"), "folder-music-symbolic"),
        (
            Pictures,
            "pictures",
            mark("Pictures"),
            "folder-pictures-symbolic",
        ),
    ] {
        let path = glib::user_special_dir(kind).unwrap_or_else(|| home.join(folder));
        if path.is_absolute() && seen.insert(path.clone()) {
            let label = if kind == Videos {
                mark("Movies")
            } else {
                folder
            };
            checked_folder(&menu, directory, &favorites, (key, label), icon, path, None);
        }
    }
    favorites.append(&menu, "starred", library::Place::Starred.button(directory));
    let locations = Section::new(&menu, &tr("Locations"));
    locations.append(
        &menu,
        "home",
        folder_button(
            directory,
            &tr("Home"),
            "user-home-symbolic",
            gio::File::for_path(home),
        ),
    );
    locations.append(
        &menu,
        "filesystem",
        folder_button(
            directory,
            &tr("File System"),
            "drive-harddisk-symbolic",
            gio::File::for_path("/"),
        ),
    );
    let trash_icon = crate::finder_icons::image("user-trash-symbolic", 18);
    let trash = sidebar_button(&tr("Trash"), &trash_icon);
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

    let tags = section_label(&tr("Tags"));
    sidebar_item(&tags, "tags");
    menu.append(&tags);
    refresh_tags(&menu);
    library::tag_ui::watch(&menu);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&menu)
        .build();
    sidebar.append(&scroll);
    tree::install(&sidebar, &scroll, location, actions);
    Sidebar {
        widget: sidebar,
        mounts: watch,
        #[cfg(feature = "trash-animation")]
        trash_icon: trash_icon.downgrade(),
    }
}

// Independent queries keep a slow mount from blocking other folders.
fn checked_folder(
    menu: &gtk::Box,
    directory: &crate::Directory,
    section: &Section,
    (key, label): (&'static str, &'static str),
    icon: &'static str,
    path: std::path::PathBuf,
    missing: Option<&'static str>,
) {
    let index = section.reserve();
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
            directory,
            #[strong]
            section,
            #[strong]
            file,
            move |result| {
                let button =
                    if result.is_ok_and(|info| info.file_type() == gio::FileType::Directory) {
                        Some(folder_button(&directory, &tr(label), icon, file))
                    } else {
                        missing.map(|message| unavailable(&tr(label), icon, &tr(message)))
                    };
                if let Some(button) = button {
                    section.insert(&menu, index, key, button);
                }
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

fn refresh_tags(menu: &gtk::Box) {
    while let Some(child) = menu
        .last_child()
        .filter(|c| c.widget_name() == "odyssey-tag-link")
    {
        menu.remove(&child);
    }
    for tag in library::tag_ui::tags() {
        let dot = library::tag_ui::dot(tag.color);
        let button = sidebar_button(&tag.name, &dot);
        button.set_widget_name("odyssey-tag-link");
        button.set_tooltip_text(Some(
            &tr("Show items tagged {tag}").replace("{tag}", &tag.name),
        ));
        button.set_action_target_value(Some(&tag.name.to_variant()));
        button.set_action_name(Some("win.starred-tag"));
        sidebar_item(&button, "tags");
        menu.append(&button);
    }
    let all = place_button(&tr("All Tags…"), "finder-tags");
    all.set_widget_name("odyssey-tag-link");
    all.set_tooltip_text(Some(&tr("Show all tagged items")));
    all.set_action_target_value(Some(&"".to_variant()));
    all.set_action_name(Some("win.starred-tag"));
    sidebar_item(&all, "tags");
    menu.append(&all);
}

#[cfg(test)]
mod tests;
