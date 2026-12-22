mod bookmarks;
mod breadcrumbs;
mod connect;
pub(crate) mod library;
mod location;
mod mounts;
mod tree;

pub(crate) use location::{Location, remote_folder};
use std::{path::PathBuf, rc::Rc};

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

pub(super) fn sidebar(location: &Rc<Location>, jobs: &crate::jobs::Jobs) -> gtk::Box {
    let directory = &location.directory;
    let sidebar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(184)
        .css_classes(["odyssey-sidebar"])
        .accessible_role(gtk::AccessibleRole::Navigation)
        .build();

    let menu = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(20)
        .margin_start(10)
        .margin_end(10)
        .margin_bottom(10)
        .spacing(2)
        .build();
    let heading = gtk::Label::builder()
        .label("Places")
        .xalign(0.0)
        .margin_start(10)
        .margin_bottom(6)
        .css_classes(["odyssey-section-label"])
        .build();
    menu.append(&heading);

    let home = glib::home_dir();
    let mut places = vec![("Home", "user-home-symbolic", home.clone(), false)];
    use glib::UserDirectory::{Documents, Downloads, Music, Pictures, Videos};
    for (kind, label, icon) in [
        (Documents, "Documents", "folder-documents-symbolic"),
        (Downloads, "Downloads", "folder-download-symbolic"),
        (Pictures, "Pictures", "folder-pictures-symbolic"),
        (Music, "Music", "folder-music-symbolic"),
        (Videos, "Videos", "folder-videos-symbolic"),
    ] {
        let path = glib::user_special_dir(kind).unwrap_or_else(|| home.join(label));
        if path.is_absolute() && !places.iter().any(|(_, _, existing, _)| *existing == path) {
            places.push((label, icon, path, true));
        }
    }
    places.push((
        "File System",
        "drive-harddisk-symbolic",
        PathBuf::from("/"),
        false,
    ));

    // Independent queries can complete in any order. Keep a weak slot for
    // each place so a slow mount cannot delay another folder or retain its UI.
    let slots: Rc<[_]> = (0..places.len())
        .map(|_| glib::WeakRef::<gtk::Button>::new())
        .collect();
    for (index, (label, icon, path, check_directory)) in places.into_iter().enumerate() {
        let file = gio::File::for_path(path);
        if !check_directory {
            let button = folder_button(directory, label, icon, file);
            menu.append(&button);
            slots[index].set(Some(&button));
            continue;
        }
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
                slots,
                #[strong]
                file,
                move |result| {
                    if result.is_ok_and(|info| info.file_type() == gio::FileType::Directory) {
                        let button = folder_button(&directory, label, icon, file);
                        let previous = slots[..index].iter().rev().find_map(glib::WeakRef::upgrade);
                        menu.insert_child_after(&button, previous.as_ref());
                        slots[index].set(Some(&button));
                    }
                }
            ),
        );
    }

    let trash = place_button("Trash", "user-trash-symbolic");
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
    library::append_buttons(&menu, directory);
    menu.append(&trash);
    connect::install(&menu, location);
    mounts::install(&menu, location, jobs);
    bookmarks::install(&menu, location);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&menu)
        .build();
    sidebar.append(&scroll);
    tree::install(&sidebar, &scroll, location);
    sidebar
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
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&gtk::Image::from_icon_name(icon));
    row.append(&gtk::Label::new(Some(label)));
    gtk::Button::builder()
        .child(&row)
        .css_classes(["odyssey-place"])
        .build()
}

#[cfg(test)]
mod tests;
