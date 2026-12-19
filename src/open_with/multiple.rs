//! Snapshot the raw file identities before any prompt, directory refresh or
//! application launch can move the selected rows.
use gtk::{gio, glib, prelude::*};

use crate::Directory;

const CONFIRM_ABOVE: usize = 5;
const MAX_DOCUMENTS: u64 = 100;

pub(crate) enum Documents {
    Mixed,
    Denied,
    TooMany,
    Files(Vec<gio::File>),
}

impl Documents {
    pub(crate) fn selected(directory: &Directory, selected: &gtk::Bitset) -> Option<Self> {
        let count = selected.size();
        if count < 2 || directory.is_trash() {
            return None;
        }
        let (iter, first) = gtk::BitsetIter::init_first(selected)?;
        let mut files = Vec::new();
        for position in std::iter::once(first).chain(iter) {
            if !directory.may_open(position) {
                return Some(Self::Denied);
            }
            if !directory.is_regular_file_at(position) {
                return Some(Self::Mixed);
            }
            // Select All in a large directory must not create a GFile per row.
            if count <= MAX_DOCUMENTS {
                files.push(directory.file_at(position)?);
            }
        }
        Some(if count > MAX_DOCUMENTS {
            Self::TooMany
        } else {
            Self::Files(files)
        })
    }

    pub(crate) fn open(&self, list: &gtk::Widget) {
        let Some(parent) = list.root().and_downcast::<gtk::Window>() else {
            return;
        };
        match self {
            Self::Denied => report(
                &parent,
                "Permission denied. One or more selected files cannot be read.",
            ),
            Self::Mixed => report(
                &parent,
                "Select only regular files to open several documents.",
            ),
            Self::TooMany => report(
                &parent,
                &format!("Select at most {MAX_DOCUMENTS} documents at a time."),
            ),
            Self::Files(files) => {
                glib::spawn_future_local(open_documents(parent, files.clone()));
            }
        }
    }
}

async fn open_documents(parent: gtk::Window, files: Vec<gio::File>) {
    let mut originals = Vec::with_capacity(files.len());
    for file in &files {
        if !parent.is_visible() {
            return;
        }
        originals.push(super::regular_file(file).await);
    }
    if !parent.is_visible() {
        return;
    }
    if files.len() > CONFIRM_ABOVE {
        let dialog = gtk::MessageDialog::builder()
            .transient_for(&parent)
            .destroy_with_parent(true)
            .modal(true)
            .text(format!("Open {} documents?", files.len()))
            .secondary_text("Your desktop may open a separate window for each document.")
            .build();
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        dialog.add_button("Open", gtk::ResponseType::Accept);
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let response = dialog.run_future().await;
        dialog.close();
        if response != gtk::ResponseType::Accept {
            return;
        }
    }

    let context = gtk::prelude::WidgetExt::display(&parent).app_launch_context();
    let mut failures = Vec::new();
    for (file, original) in files.into_iter().zip(originals) {
        if !parent.is_visible() {
            return;
        }
        let result = async {
            let original = original?;
            let app = file
                .query_default_handler_future(glib::Priority::DEFAULT)
                .await?;
            if !file.is_native() && !app.supports_uris() {
                return super::download(&parent, &file, &original, Some(&app)).await;
            }
            super::launch(&file, &original, &app, context.upcast_ref()).await
        }
        .await;
        if let Err(error) = result {
            failures.push(format!("{}\n{error}", file.parse_name()));
        }
    }
    if !failures.is_empty() && parent.is_visible() {
        report(&parent, &failures.join("\n\n"));
    }
}

fn report(parent: &gtk::Window, details: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text("Could not open documents")
        .buttons(gtk::ButtonsType::Close)
        .build();
    let label = gtk::Label::builder()
        .label(details)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .xalign(0.0)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(360)
        .max_content_height(280)
        .propagate_natural_height(true)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(12)
        .child(&label)
        .build();
    dialog.content_area().append(&scroll);
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}
