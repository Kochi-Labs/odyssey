use std::{cell::Cell, rc::Rc, sync::Arc};

use gtk::{gio, glib, prelude::*};

use super::{ENCODERS, Encoder, Path, PathBuf, Source};
use crate::{
    Directory, job_ui,
    jobs::{Jobs, Operation},
};

pub(crate) fn append_menu(menu: &gio::Menu) {
    let targets = gio::Menu::new();
    for encoder in ENCODERS {
        targets.append(
            Some(encoder.name),
            Some(&format!("convert.{}", encoder.codec)),
        );
    }
    menu.append_submenu(Some("Convert Image"), &targets);
}

pub(crate) fn install(list: &impl IsA<gtk::Widget>, directory: &Directory, jobs: &Jobs) {
    let list: &gtk::Widget = list.as_ref();
    let actions = gio::SimpleActionGroup::new();
    let holding = Rc::new(Cell::new(false));
    for &encoder in ENCODERS {
        let action = gio::SimpleAction::new(encoder.codec, None);
        action.connect_activate(glib::clone!(
            #[weak]
            list,
            #[weak]
            directory,
            #[strong]
            jobs,
            #[strong]
            holding,
            move |_, _| {
                let Some(parent) = list.root().and_downcast::<gtk::Window>() else {
                    return;
                };
                let selected = directory.selection_model().selection();
                if selected.size() != 1 || !directory.is_regular_file_at(selected.minimum()) {
                    return;
                }
                let Some(path) = directory
                    .file_at(selected.minimum())
                    .filter(|f| f.is_native())
                    .and_then(|f| f.path())
                else {
                    return;
                };
                glib::spawn_future_local(choose(
                    parent,
                    list,
                    jobs.clone(),
                    holding.clone(),
                    path,
                    encoder,
                ));
            }
        ));
        actions.add_action(&action);
    }
    directory.bind_local_actions(&actions);
    list.insert_action_group("convert", Some(&actions));
}

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(55)
        .build()
}

fn show_error(parent: &gtk::Window, error: impl ToString) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .text("Cannot convert image")
        .secondary_text(error.to_string())
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

async fn confirm(
    parent: &gtk::Dialog,
    message: &str,
    details: &str,
    action: &str,
    allow_rename: bool,
) -> gtk::ResponseType {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .text(message)
        .secondary_text(details)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    if allow_rename {
        dialog.add_button("Choose another name", gtk::ResponseType::Apply);
    }
    dialog
        .add_button(action, gtk::ResponseType::Accept)
        .add_css_class("destructive-action");
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let response = dialog.run_future().await;
    dialog.close();
    response
}

fn display(path: &Path) -> glib::GString {
    gio::File::for_path(path).parse_name()
}

async fn choose(
    parent: gtk::Window,
    list: gtk::Widget,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
    path: PathBuf,
    encoder: Encoder,
) {
    let result = gio::spawn_blocking(move || Source::open(path))
        .await
        .expect("image check panicked");
    if !parent.is_visible() {
        return;
    }
    let source = match result {
        Err(error) => return show_error(&parent, error),
        Ok(source) => Arc::new(source),
    };
    let dialog = gtk::Dialog::builder()
        .title(format!("Convert JPEG to {}", encoder.name))
        .transient_for(&parent)
        .modal(true)
        .destroy_with_parent(true)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Replace original…", gtk::ResponseType::Apply);
    dialog.add_button("Save a copy", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(10);
    for margin in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        content.set_property(margin, 16);
    }
    content.append(&label(&format!(
        "JPEG image\n{}",
        display(&source.original)
    )));
    content.append(&label("PNG preserves the displayed orientation and dimensions without adding quality loss. The image stays opaque. Camera, location and other embedded metadata are discarded."));
    let suggested = encoder.suggested(&source.original);
    let suggested_name = suggested.file_name().unwrap();
    let initial = glib::filename_display_name(suggested_name);
    let entry = gtk::Entry::builder()
        .text(initial.as_str())
        .activates_default(true)
        .placeholder_text("Output filename")
        .build();
    content.append(&entry);
    let preview = label(&display(&suggested));
    content.append(&preview);
    let output = |text: &str| {
        if text == initial.as_str() {
            PathBuf::from(suggested_name)
        } else {
            PathBuf::from(text)
        }
    };
    let folder = source.original.parent().unwrap().to_owned();
    entry.connect_changed(glib::clone!(
        #[weak]
        preview,
        #[strong]
        suggested,
        #[strong]
        initial,
        move |entry| {
            let text = entry.text();
            let name = if text == initial {
                suggested.file_name().unwrap()
            } else {
                std::ffi::OsStr::new(text.as_str())
            };
            if encoder.accepts(Path::new(name)) {
                preview.set_label(&display(&folder.join(name)));
            } else {
                preview.set_label("Choose one filename ending in .png.");
            }
        }
    ));
    loop {
        let response = dialog.run_future().await;
        if !matches!(
            response,
            gtk::ResponseType::Accept | gtk::ResponseType::Apply
        ) {
            break;
        }
        let replace = response == gtk::ResponseType::Apply;
        let name = output(&entry.text());
        let check = source.clone();
        dialog.set_sensitive(false);
        let result = gio::spawn_blocking(move || check.destination(name, encoder))
            .await
            .expect("output check panicked");
        if !dialog.is_visible() {
            return;
        }
        dialog.set_sensitive(true);
        let target = match result {
            Ok(target) => target,
            Err(error) => {
                preview.set_label(&error.to_string());
                entry.grab_focus();
                continue;
            }
        };
        let destination = source.original.with_file_name(&target.name);
        if target.existing.is_some() {
            match confirm(
                &dialog,
                "Overwrite this existing file?",
                &display(&destination),
                "Overwrite",
                true,
            )
            .await
            {
                gtk::ResponseType::Accept => (),
                gtk::ResponseType::Apply => {
                    entry.grab_focus();
                    continue;
                }
                _ => break,
            }
        }
        if replace
            && confirm(
                &dialog,
                "Replace the original image?",
                &format!(
                    "Save the verified PNG at\n{}\n\nThen move this original to Trash\n{}",
                    display(&destination),
                    display(&source.original)
                ),
                "Replace original",
                false,
            )
            .await
                != gtk::ResponseType::Accept
        {
            break;
        }
        let job = jobs.enqueue_operation(
            Operation::ConvertTo(destination.into()),
            [source.original.clone()],
            move |_, cancel, progress| source.convert(&target, replace, cancel, progress),
        );
        match job {
            Ok(_) => {
                if let Some(app) = parent.application() {
                    job_ui::track(&app, &jobs, &holding);
                }
                dialog.close();
                let _ = list.activate_action("win.operations", None);
                return;
            }
            Err(error) => show_error(&parent, error),
        }
        break;
    }
    dialog.close();
}
