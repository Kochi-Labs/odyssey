//! Remote edits are explicit single requests. A failed reply can arrive
//! after the server committed, so refresh on both success and failure.
use super::{copy, refresh, selection, writable};
use crate::{Directory, context_menu::FileMenu};
use gtk::{gio, glib, prelude::*};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(crate) enum Edit {
    Folder,
    Document,
    Rename,
}

fn unchanged(
    file: &gio::File,
    expected: &str,
    cancel: &gio::Cancellable,
) -> Result<gio::FileInfo, glib::Error> {
    let info = copy::info(file, cancel)?;
    if copy::revision(&info).as_deref() != Some(expected) {
        return Err(copy::error("The selected item changed."));
    }
    Ok(info)
}

pub(crate) fn prompt(
    window: &gtk::Window,
    directory: &Directory,
    list: &impl IsA<gtk::Widget>,
    hidden: &gtk::ToggleButton,
    rows: &Rc<FileMenu>,
    kind: Edit,
) {
    if !writable(directory) {
        return;
    }
    let Some(folder) = directory.file() else {
        return;
    };
    let rename = matches!(kind, Edit::Rename);
    let source = if rename {
        let Some(files) = selection(directory) else {
            return;
        };
        if files.len() != 1 {
            return;
        }
        Some(files[0].clone())
    } else {
        None
    };
    let title = match kind {
        Edit::Folder => "New Folder",
        Edit::Document => "New Document",
        Edit::Rename => "Rename",
    };
    let list = list.as_ref().downgrade();
    let directory = directory.downgrade();
    let rows = rows.clone();
    let hidden = hidden.downgrade();
    let dialog = gtk::MessageDialog::builder()
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .text(title)
        .secondary_text(folder.uri())
        .build();
    let entry = gtk::Entry::builder()
        .activates_default(true)
        .placeholder_text("Name")
        .build();
    if let Some(name) = source.as_ref().and_then(|f| f.basename()) {
        entry.set_text(&name.to_string_lossy());
    }
    dialog.content_area().append(&entry);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let ok = dialog.add_button(
        if rename { "Rename" } else { "Create" },
        gtk::ResponseType::Accept,
    );
    dialog.set_default_response(gtk::ResponseType::Accept);
    ok.set_sensitive(crate::edit::valid_name(&entry.text()));
    entry.connect_changed(move |e| ok.set_sensitive(crate::edit::valid_name(&e.text())));
    glib::spawn_future_local(async move {
        let version = if let Some(file) = &source {
            let result = file
                .query_info_future(
                    copy::ATTRS,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await;
            let Some(ver) = result
                .ok()
                .filter(|i| {
                    !i.has_attribute("access::can-rename") || i.boolean("access::can-rename")
                })
                .and_then(|m| copy::revision(&m))
            else {
                if let Some(dir) = directory.upgrade() {
                    dir.set_status_text("Cannot verify rename access or the file version.");
                }
                return;
            };
            Some(ver)
        } else {
            None
        };
        if dialog.transient_for().is_none() {
            return;
        }
        entry.grab_focus();
        let answer = dialog.run_future().await;
        dialog.close();
        let name = entry.text();
        if answer != gtk::ResponseType::Accept || !crate::edit::valid_name(&name) {
            return;
        }
        let Some(dir) = directory.upgrade() else {
            return;
        };
        if !writable(&dir) || !dir.file().is_some_and(|f| f.equal(&folder)) {
            return;
        }
        let target = folder.child(name.as_str());
        let _busy = super::Editing::start(&folder);
        let _hold = gio::Application::default().map(|app| app.hold());
        let result = gio::spawn_blocking(move || {
            let cancel = gio::Cancellable::new();
            match (source, version) {
                (Some(file), Some(version)) => {
                    unchanged(&file, &version, &cancel)?;
                    copy::publish(&file, &target)?;
                }
                _ if matches!(kind, Edit::Folder) => target.make_directory(Some(&cancel))?,
                _ => target
                    .create(gio::FileCreateFlags::NONE, Some(&cancel))?
                    .close(Some(&cancel))?,
            }
            copy::info(&target, &cancel).map(|m| m.name())
        })
        .await;
        refresh(&folder);
        if dir.file().is_some_and(|f| f.equal(&folder)) {
            match result {
                Ok(Ok(name)) => {
                    if let (Some(list), Some(hidden)) = (list.upgrade(), hidden.upgrade()) {
                        crate::edit::reveal(&dir, &list, &hidden, &rows, name);
                    }
                }
                Ok(Err(e)) if e.matches(gio::IOErrorEnum::Exists) => {
                    dir.set_status_text("That name is in use. Nothing was replaced.")
                }
                _ => dir.set_status_text(
                    "Could not confirm the edit. Check the refreshed folder before trying again.",
                ),
            }
        }
    });
}

pub(crate) fn remove(parent: &gtk::Widget, directory: &Directory) {
    if !writable(directory) {
        return;
    }
    let Some(files) = selection(directory) else {
        return;
    };
    let Some(folder) = directory.file() else {
        return;
    };
    let Some(window) = parent.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dir = directory.downgrade();
    glib::spawn_future_local(async move {
        let total = files.len();
        let Ok(checked) = gio::spawn_blocking(move || {
            let cancel = gio::Cancellable::new();
            files
                .into_iter()
                .filter_map(|f| {
                    let meta = copy::info(&f, &cancel).ok()?;
                    if !copy::identifiable(&meta) {
                        return None;
                    }
                    let version = copy::revision(&meta)?;
                    Some((
                        f,
                        version,
                        meta.boolean("access::can-trash"),
                        meta.boolean("access::can-delete"),
                    ))
                })
                .collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        let Some(dir) = dir.upgrade() else { return };
        if !writable(&dir) || !dir.file().is_some_and(|f| f.equal(&folder)) {
            return;
        }
        let can_trash = checked.len() == total && checked.iter().all(|(_, _, trash, _)| *trash);
        let can_delete = checked.len() == total && checked.iter().all(|(_, _, _, delete)| *delete);
        if !can_trash && !can_delete {
            dir.set_status_text(
                "The share does not confirm removal access and versions for every item.",
            );
            return;
        }
        let dialog = gtk::MessageDialog::builder()
            .transient_for(&window)
            .destroy_with_parent(true)
            .modal(true)
            .text(format!("Remove {total} selected items?"))
            .secondary_text(format!(
                "{}\n{}\nPermanent deletion cannot be undone.{}",
                folder.uri(),
                checked[0].0.uri(),
                if can_trash {
                    " Recover trashed files through the server’s Trash."
                } else {
                    ""
                }
            ))
            .build();
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        if can_trash {
            dialog.add_button("Move to Server Trash", gtk::ResponseType::Apply);
        }
        if can_delete {
            dialog
                .add_button("Delete Permanently", gtk::ResponseType::Accept)
                .add_css_class("destructive-action");
        }
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let answer = dialog.run_future().await;
        dialog.close();
        let trash = match answer {
            gtk::ResponseType::Apply if can_trash => true,
            gtk::ResponseType::Accept if can_delete => false,
            _ => return,
        };
        if !writable(&dir) || !dir.file().is_some_and(|f| f.equal(&folder)) {
            return;
        }
        let _busy = super::Editing::start(&folder);
        let _hold = gio::Application::default().map(|app| app.hold());
        let done = gio::spawn_blocking(move || {
            let cancel = gio::Cancellable::new();
            let mut done = 0;
            for (file, version, _, _) in checked {
                let Ok(meta) = unchanged(&file, &version, &cancel) else {
                    break;
                };
                let key = if trash {
                    "access::can-trash"
                } else {
                    "access::can-delete"
                };
                if !meta.boolean(key) {
                    break;
                }
                let result = if trash {
                    file.trash(Some(&cancel))
                } else {
                    file.delete(Some(&cancel))
                };
                if result.is_err() {
                    break;
                }
                done += 1;
            }
            done
        })
        .await
        .unwrap_or(0);
        refresh(&folder);
        if dir.file().is_some_and(|f| f.equal(&folder)) {
            dir.set_status_text(&format!(
                "Confirmed {done} of {total} removals. Check the refreshed folder."
            ));
        }
    });
}
