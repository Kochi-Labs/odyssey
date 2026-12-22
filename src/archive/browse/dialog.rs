use super::{Action, Listing, scan};
use gtk::{gio, glib, prelude::*};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// A filename must not be able to add fake rows or reverse the size label.
fn display(path: &Path) -> String {
    glib::filename_display_name(path)
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}

fn rows(listing: Listing) -> (Vec<String>, u64) {
    let rows = listing
        .entries
        .into_iter()
        .map(|(path, size)| {
            let kind = size.map_or_else(
                || "Folder".into(),
                |n| format!("File · {}", glib::format_size(n)),
            );
            format!("{}\t{kind}", display(&path))
        })
        .collect();
    (rows, listing.total)
}

fn show_rows(content: &gtk::Box, status: &gtk::Label, rows: Vec<String>, total: u64) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Filter paths, types or sizes")
        .build();
    let store = gtk::StringList::new(&rows.iter().map(String::as_str).collect::<Vec<_>>());
    let filter = gtk::StringFilter::new(Some(gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    filter.set_ignore_case(true);
    let model = gtk::FilterListModel::new(Some(store), Some(filter.clone()));
    let count = rows.len();
    let total = glib::format_size(total);
    let restriction = Listing::ACCESS
        .check(Action::Modify)
        .err()
        .map(|reason| format!(" · {reason}"))
        .unwrap_or_default();
    let update = glib::clone!(
        #[weak]
        status,
        move |model: &gtk::FilterListModel| {
            status.set_label(&format!(
                "{} of {count} entries · {total} total{restriction}",
                model.n_items()
            ));
        }
    );
    update(&model);
    model.connect_items_changed(move |model, _, _, _| update(model));
    search.connect_search_changed(move |s| filter.set_search(Some(&s.text())));
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        let path = gtk::Label::builder()
            .xalign(0.)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let details = gtk::Label::new(None);
        details.add_css_class("dim-label");
        row.append(&path);
        row.append(&details);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let data = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .unwrap()
            .string();
        let (path, details) = data.split_once('\t').unwrap();
        let row = item.child().unwrap();
        row.first_child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .set_label(path);
        row.last_child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .set_label(details);
        row.set_tooltip_text(Some(path));
    });
    let list = gtk::ListView::new(Some(gtk::SingleSelection::new(Some(model))), Some(factory));
    content.append(&search);
    content.append(
        &gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build(),
    );
    search.grab_focus();
}

pub(super) fn show(window: &gtk::ApplicationWindow, source: PathBuf) {
    let dialog = gtk::Dialog::builder()
        .title("Browse Archive")
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(600)
        .default_height(460)
        .build();
    let close = dialog
        .add_button("Cancel", gtk::ResponseType::Close)
        .downcast::<gtk::Button>()
        .unwrap();
    let content = dialog.content_area();
    content.set_spacing(8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let title = gtk::Label::builder()
        .label(display(&source))
        .xalign(0.)
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    title.add_css_class("heading");
    content.append(&title);
    let status = gtk::Label::builder()
        .label("Reading archive…")
        .xalign(0.)
        .wrap(true)
        .build();
    content.append(&status);
    let spinner = gtk::Spinner::builder().spinning(true).vexpand(true).build();
    content.append(&spinner);
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = cancel.clone();
    dialog.connect_response(|d, _| d.close());
    dialog.connect_hide(move |_| cancel.store(true, Ordering::Relaxed));
    dialog.present();
    let task = gio::spawn_blocking(move || scan(&source, &worker).map(rows));
    glib::spawn_future_local(async move {
        let result = task.await;
        if !dialog.is_visible() {
            return;
        }
        content.remove(&spinner);
        close.set_label("Close");
        match result {
            Ok(Ok((rows, total))) => show_rows(&content, &status, rows, total),
            Ok(Err(e)) => status.set_label(&format!("Could not read archive. {e}")),
            Err(_) => status.set_label("Could not read archive."),
        }
    });
}

#[test]
fn control_characters_cannot_inject_fake_rows_or_columns() {
    assert_eq!(display(Path::new("a\nb\t\u{202e}c")), "a�b��c");
}
