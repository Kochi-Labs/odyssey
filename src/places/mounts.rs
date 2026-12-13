use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use super::Location;

pub(super) fn install(menu: &gtk::Box, location: &Rc<Location>) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.append(&list);
    let monitor = gio::VolumeMonitor::get();
    let update = glib::clone!(
        #[weak]
        list,
        #[weak]
        location,
        move |monitor: &gio::VolumeMonitor, _: &gio::Mount| refresh(&list, &location, monitor)
    );
    let added = monitor.connect_mount_added(update.clone());
    let changed = monitor.connect_mount_changed(update.clone());
    let removed = monitor.connect_mount_removed(glib::clone!(
        #[weak]
        location,
        move |monitor, mount| {
            update(monitor, mount);
            location.removed(&mount.root());
        }
    ));
    refresh(&list, location, &monitor);
    // The desktop monitor is shared by every tab and outlives each sidebar.
    list.add_weak_ref_notify_local(move || {
        for id in [added, changed, removed] {
            monitor.disconnect(id);
        }
    });
}

fn refresh(list: &gtk::Box, location: &Rc<Location>, monitor: &gio::VolumeMonitor) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for mount in monitor.mounts() {
        if mount.is_shadowed() {
            continue;
        }
        let root = mount.root();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_gicon(&mount.symbolic_icon()));
        row.append(
            &gtk::Label::builder()
                .label(mount.name())
                .single_line_mode(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(16)
                .build(),
        );
        let button = gtk::Button::builder()
            .child(&row)
            .tooltip_text(root.parse_name())
            .css_classes(["odyssey-place"])
            .build();
        button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| location.open_file(root.clone())
        ));
        list.append(&button);
    }
}
