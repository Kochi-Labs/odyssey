use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use super::Location;
use crate::jobs::Jobs;

pub(super) fn install(menu: &gtk::Box, location: &Rc<Location>, jobs: &Jobs) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.append(&list);
    let monitor = gio::VolumeMonitor::get();
    let update = glib::clone!(
        #[weak]
        list,
        #[weak]
        location,
        #[strong]
        jobs,
        move |monitor: &gio::VolumeMonitor, _: &gio::Mount| refresh(
            &list, &location, monitor, &jobs
        )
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
    refresh(&list, location, &monitor, jobs);
    // The desktop monitor is shared by every tab and outlives each sidebar.
    list.add_weak_ref_notify_local(move || {
        for id in [added, changed, removed] {
            monitor.disconnect(id);
        }
    });
}

fn refresh(list: &gtk::Box, location: &Rc<Location>, monitor: &gio::VolumeMonitor, jobs: &Jobs) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for mount in monitor.mounts() {
        if mount.is_shadowed() {
            continue;
        }
        let root = mount.root();
        let title = if root.is_native() {
            root.parse_name()
        } else {
            let uri = root.uri();
            if super::location::remote_uri(&uri).is_ok() {
                uri
            } else {
                mount.name()
            }
        };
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
            .tooltip_text(title.as_str())
            .hexpand(true)
            .css_classes(["odyssey-place"])
            .build();
        button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| location.open_file(root.clone())
        ));
        let place = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        place.append(&button);
        if mount.can_unmount() {
            let action =
                crate::tool_button::<gtk::Button>("Disconnect volume", "media-eject-symbolic");
            action.set_tooltip_text(Some(&format!("Disconnect {title}")));
            action.connect_clicked(glib::clone!(
                #[weak]
                location,
                #[strong]
                jobs,
                move |button| {
                    let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
                        return;
                    };
                    let directory = location.directory.clone();
                    let jobs = jobs.clone();
                    let mount = mount.clone();
                    let title = title.clone();
                    let button = button.clone();
                    button.set_sensitive(false);
                    glib::spawn_future_local(async move {
                        disconnect(&parent, &directory, &mount, &title, &jobs).await;
                        button.set_sensitive(true);
                    });
                }
            ));
            place.append(&action);
        }
        list.append(&place);
    }
}

async fn disconnect(
    parent: &gtk::Window,
    directory: &crate::Directory,
    mount: &gio::Mount,
    title: &str,
    jobs: &Jobs,
) {
    let root = mount.root();
    // Another window can start work while the confirmation is open.
    // Keep cancellation in Operations so the user chooses exactly which
    // job to stop. An edit is not cancellable from that panel.
    let blocked = || {
        if !crate::network::busy(&root) && (!root.is_native() || jobs.is_idle()) {
            return false;
        }
        if crate::network::editing(&root) {
            directory
                .set_status_text("Volume in use. Wait for the edit to finish, then try again.");
        } else {
            directory.set_status_text(
                "Volume in use. Wait for transfers or cancel them in Operations, then try again.",
            );
            let _ = parent.activate_action("win.operations", None);
        }
        true
    };
    if blocked() {
        return;
    }
    let panes = crate::network::panes_on(&root);
    let dialog = gtk::MessageDialog::builder()
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .text(format!("Disconnect {title}?"))
        .secondary_text(format!("Open panes using this volume: {}. They will return to Home. Saved bookmarks will remain.", panes.len()))
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Disconnect", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let response = dialog.run_future().await;
    dialog.close();
    if response != gtk::ResponseType::Accept {
        directory.set_status_text("Disconnect cancelled.");
        return;
    }
    if blocked() {
        return;
    }
    if crate::network::panes_on(&root)
        .iter()
        .any(|pane| !panes.contains(pane))
    {
        directory.set_status_text("Another pane now uses this volume. Review them and try again.");
        return;
    }
    directory.set_status_text("Disconnecting volume…");
    // No force flag or backend force-unmount prompt. The monitor's removal
    // event reconciles matching panes including those in other windows.
    let result = mount
        .unmount_with_operation_future(gio::MountUnmountFlags::NONE, None::<&gio::MountOperation>)
        .await;
    directory.set_status_text(match result {
        Ok(()) => "Volume disconnected.",
        Err(error) if error.matches(gio::IOErrorEnum::Busy) => {
            "Volume in use. Close any open files or transfers and try again."
        }
        Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => "Disconnect cancelled.",
        Err(_) => "Could not disconnect this volume. Close any open files and try again.",
    });
}
