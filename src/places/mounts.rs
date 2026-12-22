use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use super::Location;
use crate::jobs::Jobs;

// The desktop monitor outlives every sidebar. GTK can retain the widgets
// after close, so the page owns the subscription and releases it on stop.
#[must_use]
pub(crate) struct MountWatch {
    monitor: gio::VolumeMonitor,
    handlers: Vec<glib::SignalHandlerId>,
}

impl Drop for MountWatch {
    fn drop(&mut self) {
        for id in self.handlers.drain(..) {
            self.monitor.disconnect(id);
        }
    }
}

pub(super) fn install(menu: &gtk::Box, location: &Rc<Location>, jobs: &Jobs) -> MountWatch {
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
    let volumes_changed = glib::clone!(
        #[weak]
        list,
        #[weak]
        location,
        #[strong]
        jobs,
        move |monitor: &gio::VolumeMonitor, _: &gio::Volume| refresh(
            &list, &location, monitor, &jobs
        )
    );
    let inserted = monitor.connect_volume_added(volumes_changed.clone());
    let updated = monitor.connect_volume_changed(volumes_changed.clone());
    let ejected = monitor.connect_volume_removed(volumes_changed);
    let removed = monitor.connect_mount_removed(glib::clone!(
        #[weak]
        location,
        move |monitor, mount| {
            update(monitor, mount);
            location.removed(&mount.root());
        }
    ));
    refresh(&list, location, &monitor, jobs);
    MountWatch {
        monitor,
        handlers: vec![added, changed, removed, inserted, updated, ejected],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Removal {
    Unmount,
    Eject,
}

fn removal(unmount: bool, eject: bool, shared: bool) -> Option<Removal> {
    if eject && !shared {
        Some(Removal::Eject)
    } else {
        unmount.then_some(Removal::Unmount)
    }
}

fn device_action(mount: &gio::Mount) -> Option<Removal> {
    // Eject can affect sibling partitions. Limit the action to this mount
    // whenever another partition is mounted on the same physical drive.
    let shared = mount.drive().is_some_and(|drive| {
        drive
            .volumes()
            .iter()
            .filter_map(|v| v.get_mount())
            .any(|m| m != *mount)
    });
    removal(mount.can_unmount(), mount.can_eject(), shared)
}

fn mount_button(volume: gio::Volume, location: &Rc<Location>) -> gtk::Button {
    let button = super::place_button(&volume.name(), "drive-removable-media-symbolic");
    button.set_tooltip_text(Some(&format!("Mount {}", volume.name())));
    button.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |button| {
            let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let prompt = gtk::MountOperation::new(Some(&parent));
            let before = location.directory.file();
            let location = Rc::downgrade(&location);
            button.set_sensitive(false);
            let button = button.downgrade();
            let volume = volume.clone();
            glib::spawn_future_local(async move {
                let result = volume
                    .mount_future(gio::MountMountFlags::NONE, Some(&prompt))
                    .await;
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
                let Some(location) = location.upgrade() else {
                    return;
                };
                if location.directory.file() != before || !parent.is_visible() {
                    return;
                }
                if result.as_ref().is_err_and(|e| {
                    e.matches(gio::IOErrorEnum::Cancelled)
                        || e.matches(gio::IOErrorEnum::FailedHandled)
                }) {
                    return;
                }
                if (result.is_ok()
                    || result.is_err_and(|e| e.matches(gio::IOErrorEnum::AlreadyMounted)))
                    && let Some(mount) = volume.get_mount()
                {
                    location.open_file(mount.default_location());
                } else {
                    location.directory.set_status_text(
                        "Could not mount the volume. Check the device and try again.",
                    );
                }
            });
        }
    ));
    button
}

fn refresh(list: &gtk::Box, location: &Rc<Location>, monitor: &gio::VolumeMonitor, jobs: &Jobs) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for volume in monitor.volumes() {
        if volume.get_mount().is_none() && volume.can_mount() {
            list.append(&mount_button(volume, location));
        }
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
        if root.is_native() {
            let tooltip = title.clone();
            root.query_filesystem_info_async(
                "filesystem::free,filesystem::size",
                glib::Priority::DEFAULT_IDLE,
                gio::Cancellable::NONE,
                glib::clone!(
                    #[weak]
                    button,
                    move |result| {
                        if let Ok(info) = result
                            && info.has_attribute("filesystem::free")
                            && info.has_attribute("filesystem::size")
                        {
                            let free = glib::format_size(info.attribute_uint64("filesystem::free"));
                            let total =
                                glib::format_size(info.attribute_uint64("filesystem::size"));
                            button.set_tooltip_text(Some(&format!(
                                "{tooltip}\n{free} free of {total}"
                            )));
                        }
                    }
                ),
            );
        }
        button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| location.open_file(root.clone())
        ));
        let place = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        place.append(&button);
        if let Some(removal) = device_action(&mount) {
            let label = if removal == Removal::Eject {
                "Eject volume"
            } else {
                "Disconnect volume"
            };
            let action = crate::tool_button::<gtk::Button>(label, "media-eject-symbolic");
            action.set_tooltip_text(Some(&format!("{label} · {title}")));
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
    let Some(removal) = device_action(mount) else {
        return;
    };
    let verb = if removal == Removal::Eject {
        "Eject"
    } else {
        "Disconnect"
    };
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
        .text(format!("{verb} {title}?"))
        .secondary_text(format!("Open panes using this volume: {}. They will return to Home. Saved bookmarks will remain.", panes.len()))
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button(verb, gtk::ResponseType::Accept);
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
    if device_action(mount) != Some(removal) || !gio::VolumeMonitor::get().mounts().contains(mount)
    {
        directory.set_status_text("The volume changed. Review the device and try again.");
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
    let flags = gio::MountUnmountFlags::NONE;
    let result = match removal {
        Removal::Eject => {
            mount
                .eject_with_operation_future(flags, None::<&gio::MountOperation>)
                .await
        }
        Removal::Unmount => {
            mount
                .unmount_with_operation_future(flags, None::<&gio::MountOperation>)
                .await
        }
    };
    directory.set_status_text(match result {
        Ok(()) => "Volume disconnected.",
        Err(error) if error.matches(gio::IOErrorEnum::Busy) => {
            "Volume in use. Close any open files or transfers and try again."
        }
        Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => "Disconnect cancelled.",
        Err(_) => "Could not disconnect this volume. Close any open files and try again.",
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_actions_respect_capabilities_and_shared_drives() {
        assert_eq!(removal(true, true, false), Some(Removal::Eject));
        assert_eq!(removal(true, true, true), Some(Removal::Unmount));
        assert_eq!(removal(true, false, false), Some(Removal::Unmount));
        assert_eq!(removal(false, true, true), None);
        assert_eq!(removal(false, false, false), None);
    }
}
