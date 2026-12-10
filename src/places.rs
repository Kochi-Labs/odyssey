use std::path::PathBuf;

use gtk::{gio, glib, prelude::*};

pub(super) fn sidebar(directory: &gtk::DirectoryList) -> gtk::Box {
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

    for (label, icon, path, check_directory) in places {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&gtk::Label::new(Some(label)));
        let button = gtk::Button::builder()
            .child(&row)
            .css_classes(["odyssey-place"])
            .build();
        let file = gio::File::for_path(path);
        button.set_tooltip_text(Some(&file.parse_name()));
        if check_directory {
            button.set_visible(false);
            file.query_info_async(
                gio::FILE_ATTRIBUTE_STANDARD_TYPE,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT_IDLE,
                None::<&gio::Cancellable>,
                glib::clone!(
                    #[weak]
                    button,
                    move |result| {
                        button.set_visible(
                            result.is_ok_and(|info| info.file_type() == gio::FileType::Directory),
                        );
                    }
                ),
            );
        }
        button.connect_clicked(glib::clone!(
            #[weak]
            directory,
            #[strong]
            file,
            move |_| directory.set_file(Some(&file))
        ));
        directory.connect_file_notify(glib::clone!(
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
        menu.append(&button);
    }

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&menu)
        .build();
    sidebar.append(&scroll);
    sidebar
}
