//! Save external clipboard content only on an explicit folder-background action.
mod data;
use std::{cell::Cell, io, path::PathBuf, rc::Rc};

use futures_channel::oneshot;
use gtk::{gdk, gio, glib, prelude::*};

use crate::{
    edit::valid_name,
    transfer_ui::{COPIED, URIS},
};
use data::{Pending, writable};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    Text,
    Png,
}

impl Format {
    fn offered(formats: &gdk::ContentFormats) -> Option<Self> {
        let formats = formats.clone().union_serialize_mime_types();
        if formats.contain_mime_type(COPIED) || formats.contain_mime_type(URIS) {
            return None;
        }
        [Self::Png, Self::Text]
            .into_iter()
            .find(|f| f.mimes().iter().any(|mime| formats.contain_mime_type(mime)))
    }

    fn mimes(self) -> &'static [&'static str] {
        match self {
            Self::Text => &["text/plain;charset=utf-8", "text/plain"],
            Self::Png => &["image/png"],
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Text => "UTF-8 text",
            Self::Png => "PNG image",
        }
    }

    fn filename(self) -> &'static str {
        match self {
            Self::Text => "Clipboard.txt",
            Self::Png => "Clipboard.png",
        }
    }
}

pub(super) fn offer(
    actions: &gio::SimpleActionGroup,
    menu: &gio::Menu,
    list: &gtk::Widget,
    path: PathBuf,
) {
    let clipboard = list.clipboard();
    let Some(format) = Format::offered(&clipboard.formats()) else {
        return;
    };
    let window = list.root().and_downcast::<gtk::Window>();
    let Some(window) = window else { return };
    let actions = actions.downgrade();
    let menu = menu.downgrade();
    glib::spawn_future_local(async move {
        let Ok(Ok(folder)) = gio::spawn_blocking(move || writable(&path)).await else {
            return;
        };
        let (Some(actions), Some(menu)) = (actions.upgrade(), menu.upgrade()) else {
            return;
        };
        let action = gio::SimpleAction::new("paste-new-file", None);
        let folder = Rc::new(folder);
        action.connect_activate(move |_, _| {
            prompt(&window, clipboard.clone(), format, folder.clone());
        });
        actions.add_action(&action);
        menu.append(Some("Paste as New File…"), Some("files.paste-new-file"));
    });
}

async fn save(
    clipboard: &gdk::Clipboard,
    format: Format,
    folder: std::fs::File,
    name: String,
    cancel: &gio::Cancellable,
) -> io::Result<()> {
    let pending = gio::spawn_blocking(move || Pending::new(folder, &name))
        .await
        .map_err(|_| io::Error::other("Could not prepare the file."))??;
    let (send, recv) = oneshot::channel();
    clipboard.read_async(
        format.mimes(),
        glib::Priority::DEFAULT,
        Some(cancel),
        move |result| {
            let _ = send.send(result);
        },
    );
    let (input, _) = recv
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    let output = gio::WriteOutputStream::new(pending.file.try_clone()?);
    let (send, recv) = oneshot::channel();
    output.splice_async(
        &input,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
        Some(cancel),
        move |result| {
            let _ = send.send(result);
        },
    );
    recv.await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    let cancel = cancel.clone();
    gio::spawn_blocking(move || pending.finish(format, &cancel))
        .await
        .map_err(|_| io::Error::other("Could not finish the file."))?
}

fn prompt(
    window: &gtk::Window,
    clipboard: gdk::Clipboard,
    format: Format,
    folder: Rc<std::fs::File>,
) {
    let dialog = gtk::Dialog::builder()
        .title("Paste as New File")
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    let cancel = gio::Cancellable::new();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let save_button = dialog.add_button("Save", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    for prop in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        content.set_property(prop, 16);
    }
    let label = gtk::Label::with_mnemonic(&format!("_File name ({})", format.description()));
    let entry = gtk::Entry::builder()
        .activates_default(true)
        .width_chars(36)
        .text(format.filename())
        .build();
    label.set_mnemonic_widget(Some(&entry));
    label.set_xalign(0.);
    let status = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .max_width_chars(48)
        .build();
    content.append(&label);
    content.append(&entry);
    content.append(&status);
    let busy = Rc::new(Cell::new(false));
    entry.connect_changed(glib::clone!(
        #[weak]
        save_button,
        #[strong]
        cancel,
        move |entry| save_button.set_sensitive(!cancel.is_cancelled() && valid_name(&entry.text()))
    ));
    let changed = clipboard.connect_changed(glib::clone!(
        #[strong]
        cancel,
        #[weak]
        save_button,
        #[weak]
        status,
        move |_| {
            cancel.cancel();
            save_button.set_sensitive(false);
            status.set_label("The clipboard changed. Reopen Paste as New File.");
        }
    ));
    let changed = Cell::new(Some(changed));
    dialog.connect_unmap(glib::clone!(
        #[strong]
        cancel,
        #[strong]
        clipboard,
        move |_| {
            cancel.cancel();
            if let Some(id) = changed.take() {
                clipboard.disconnect(id);
            }
        }
    ));
    if Format::offered(&clipboard.formats()) != Some(format) {
        cancel.cancel();
        save_button.set_sensitive(false);
        status.set_label("The clipboard changed. Reopen Paste as New File.");
    }
    entry.grab_focus();
    entry.select_region(0, -1);
    dialog.connect_response(move |dialog, response| {
        if response != gtk::ResponseType::Accept {
            cancel.cancel();
            dialog.close();
            return;
        }
        if cancel.is_cancelled() || busy.get() || !valid_name(&entry.text()) {
            return;
        }
        let file = match folder.try_clone() {
            Ok(file) => file,
            Err(e) => {
                status.set_label(&e.to_string());
                return;
            }
        };
        let name = entry.text().to_string();
        busy.set(true);
        entry.set_sensitive(false);
        save_button.set_sensitive(false);
        status.set_label("Saving clipboard contents…");
        glib::spawn_future_local(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            clipboard,
            #[strong]
            cancel,
            #[strong]
            status,
            #[strong]
            busy,
            #[strong]
            entry,
            #[strong]
            save_button,
            async move {
                let result = save(&clipboard, format, file, name, &cancel).await;
                if cancel.is_cancelled() {
                    return;
                }
                match result {
                    Ok(()) => dialog.close(),
                    Err(e) => {
                        busy.set(false);
                        entry.set_sensitive(true);
                        save_button.set_sensitive(true);
                        if e.kind() == io::ErrorKind::AlreadyExists {
                            status.set_label("That name already exists. Choose another name.");
                        } else {
                            status.set_label(&format!("Could not save clipboard data: {e}"));
                        }
                    }
                }
            }
        ));
    });
    dialog.present();
}

#[cfg(test)]
mod tests;
