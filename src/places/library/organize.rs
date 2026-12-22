//! Built only while Starred is visible. Filter the in-memory snapshot and
//! never resolve URIs or touch referenced documents.
use super::{
    StarRead, View, display_component, label_for_uri,
    stars::{self, Annotation, Item},
    stars_dir,
};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

pub(super) struct Filters {
    rows: RefCell<Vec<Row>>,
    query: gtk::SearchEntry,
    minimum: gtk::DropDown,
}

struct Row {
    item: glib::BoxedAnyObject,
    terms: OnceCell<(String, String)>,
}

impl Row {
    fn matches(&self, words: &[&str], minimum: u32) -> bool {
        let item = self.item.borrow::<Item>();
        if u32::from(item.annotation.rating) < minimum {
            return false;
        }
        if words.is_empty() {
            return true;
        }
        let (name, tags) = self.terms.get_or_init(|| {
            let name = display_component(item.uri.rsplit('/').next().unwrap_or_default());
            (
                glib::casefold(&name).into(),
                glib::casefold(&item.annotation.tags).into(),
            )
        });
        words.iter().all(|word| match word.strip_prefix('#') {
            Some(tag) => !tags.is_empty() && tags.contains(tag),
            None => name.contains(*word) || tags.contains(*word),
        })
    }
}

impl Filters {
    pub(super) fn new() -> Self {
        let query = gtk::SearchEntry::builder()
            .placeholder_text("Name or #tag")
            .tooltip_text("Filter Starred by file name or tag. Use # for tags only.")
            .width_chars(6)
            .hexpand(true)
            .build();
        let minimum = gtk::DropDown::from_strings(&[
            "Any rating",
            "1 ★ or more",
            "2 ★ or more",
            "3 ★ or more",
            "4 ★ or more",
            "5 ★",
        ]);
        minimum.set_tooltip_text(Some("Minimum rating"));
        query.set_widget_name("odyssey-star-search");
        minimum.set_widget_name("odyssey-star-minimum");
        Self {
            query,
            minimum,
            rows: RefCell::default(),
        }
    }

    pub(super) fn load(&self, items: Vec<glib::BoxedAnyObject>) {
        self.rows.replace(
            items
                .into_iter()
                .map(|item| Row {
                    item,
                    terms: OnceCell::new(),
                })
                .collect(),
        );
    }

    pub(super) fn show(&self, view: &View) {
        let needle = glib::casefold(self.query.text().as_str());
        let words: Vec<_> = needle.split_whitespace().collect();
        let minimum = self.minimum.selected();
        let rows: Vec<_> = self
            .rows
            .borrow()
            .iter()
            .filter(|row| row.matches(&words, minimum))
            .map(|row| row.item.clone())
            .collect();
        view.show_rows(&rows, !words.is_empty() || minimum > 0);
    }

    pub(super) fn install(
        &self,
        parent: &gtk::ApplicationWindow,
        view: &Rc<View>,
        content: &gtk::Box,
    ) {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let edit = gtk::Button::with_label("Tags & Rating…");
        bar.append(&self.query);
        bar.append(&self.minimum);
        bar.append(&edit);
        content.prepend(&bar);
        self.query.connect_changed(glib::clone!(
            #[weak]
            view,
            move |_| view.refilter()
        ));
        self.query.connect_stop_search(glib::clone!(
            #[weak(rename_to = minimum)]
            self.minimum,
            move |entry| {
                entry.set_text("");
                minimum.set_selected(0);
            }
        ));
        self.minimum.connect_selected_notify(glib::clone!(
            #[weak]
            view,
            move |_| view.refilter()
        ));
        view.selection
            .bind_property("selected-item", &edit, "sensitive")
            .transform_to(|_, item: Option<glib::Object>| Some(item.is_some()))
            .sync_create()
            .build();
        edit.connect_clicked(glib::clone!(
            #[weak]
            parent,
            #[weak]
            view,
            move |_| {
                if view.star_read.get() != StarRead::Closed
                    && let Some(item) = view.selected_item()
                {
                    glib::spawn_future_local(editor(parent, view, item));
                }
            }
        ));
    }
}

async fn editor(parent: gtk::ApplicationWindow, view: Rc<View>, item: Item) {
    if view.star_read.get() == StarRead::Closed {
        return;
    }
    if let Some(dialog) = view.confirmation.borrow().as_ref() {
        dialog.present();
        return;
    }
    let dialog = gtk::Dialog::builder()
        .title("Tags & Rating")
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    view.confirmation.replace(Some(dialog.clone()));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog
        .add_button("Save", gtk::ResponseType::Accept)
        .add_css_class("suggested-action");
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    for property in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        content.set_property(property, 16);
    }
    let title = gtk::Label::builder()
        .label(label_for_uri(&item.uri))
        .xalign(0.)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(44)
        .build();
    title.add_css_class("heading");
    content.append(&title);
    let tags = gtk::Entry::builder()
        .activates_default(true)
        .width_chars(36)
        .placeholder_text("Work, travel, receipts")
        .text(&item.annotation.tags)
        .build();
    let rating =
        gtk::DropDown::from_strings(&["Unrated", "1 ★", "2 ★★", "3 ★★★", "4 ★★★★", "5 ★★★★★"]);
    rating.set_selected(item.annotation.rating.into());
    for (caption, field) in [
        (
            "_Tags, separated by commas",
            tags.upcast_ref::<gtk::Widget>(),
        ),
        ("_Rating", rating.upcast_ref()),
    ] {
        let label = gtk::Label::with_mnemonic(caption);
        label.set_mnemonic_widget(Some(field));
        label.set_xalign(0.);
        content.append(&label);
        content.append(field);
    }
    let note = gtk::Label::builder()
        .label("Saved in Odyssey only. Unstar removes tags and rating.")
        .wrap(true)
        .max_width_chars(42)
        .xalign(0.)
        .build();
    note.add_css_class("dim-label");
    content.append(&note);
    loop {
        if dialog.run_future().await != gtk::ResponseType::Accept
            || view.star_read.get() == StarRead::Closed
        {
            break;
        }
        let error = match Annotation::parse(rating.selected() as u8, tags.text().as_str()) {
            Ok(edit) => {
                // Keep the original revision for all retries. A different
                // window's changes must never become an implicit overwrite.
                let expected = item.clone();
                dialog.set_sensitive(false);
                dialog.set_deletable(false);
                let result =
                    gio::spawn_blocking(move || stars::update(&stars_dir(), &expected, Some(edit)))
                        .await;
                dialog.set_deletable(true);
                dialog.set_sensitive(true);
                if view.star_read.get() == StarRead::Closed {
                    break;
                }
                match result {
                    Ok(Ok(())) => {
                        view.reload();
                        break;
                    }
                    Ok(Err(e)) => format!("Could not save tags and rating: {e}"),
                    Err(_) => "Could not save tags and rating".into(),
                }
            }
            Err(message) => message.to_owned(),
        };
        note.remove_css_class("dim-label");
        note.add_css_class("error");
        note.set_label(&error);
        tags.grab_focus();
    }
    view.confirmation.take();
    dialog.close();
}
