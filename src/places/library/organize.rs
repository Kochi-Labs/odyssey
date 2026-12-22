//! Built only while Starred is visible. Filter the in-memory snapshot and
//! never resolve URIs or touch referenced documents.
mod menu;
pub(super) mod saved;
#[cfg(test)]
mod tests;
use super::{
    StarRead, View, display_component, label_for_uri,
    stars::{self, Annotation, Item},
    stars_dir,
};
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

pub(super) struct Filters {
    rows: RefCell<Vec<Row>>,
    pub(super) query: gtk::SearchEntry,
    minimum: gtk::DropDown,
    include: gtk::CheckButton,
}

struct Row {
    item: glib::BoxedAnyObject,
    terms: OnceCell<(String, String)>,
}

fn words(query: &str) -> Vec<&str> {
    // Filename words can precede a tag. Keep spaces inside the exact
    // tag, including when selected by the sidebar or a saved filter.
    let mut terms = Vec::new();
    let mut rest = query.trim();
    while !rest.is_empty() {
        if rest.starts_with('#') {
            terms.push(rest);
            break;
        }
        let (term, suffix) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        terms.push(term);
        rest = suffix.trim_start();
    }
    terms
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
            Some(tag) => !tags.is_empty() && (tag.is_empty() || tags.split(", ").any(|t| t == tag)),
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
            include: gtk::CheckButton::with_label(&tr("Include unstarred items")),
            minimum,
            rows: RefCell::default(),
        }
    }

    pub(super) fn reset(&self) {
        self.include.set_active(false);
        self.minimum.set_selected(0);
        self.query.set_text("");
    }

    pub(super) fn show_tag(&self, tag: &str) {
        self.include.set_active(true);
        self.minimum.set_selected(0);
        if tag.is_empty() {
            self.query.set_text("#");
            self.query.grab_focus();
        } else {
            self.query.set_text(&format!("#{tag}"));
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
        let words = words(&needle);
        let minimum = self.minimum.selected();
        let rows: Vec<_> = self
            .rows
            .borrow()
            .iter()
            .filter(|row| self.include.is_active() || row.item.borrow::<Item>().starred)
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
        let options = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        options.append(&self.include);
        options.append(&menu::button(view));
        content.prepend(&options);
        content.prepend(&bar);
        self.include.connect_toggled(glib::clone!(
            #[weak]
            view,
            move |_| view.refilter()
        ));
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
        edit.set_sensitive(!view.selection.selection().is_empty());
        view.selection.connect_selection_changed(glib::clone!(
            #[weak]
            edit,
            move |selection, _, _| {
                edit.set_sensitive(!selection.selection().is_empty());
            }
        ));
        edit.connect_clicked(glib::clone!(
            #[weak]
            parent,
            #[weak]
            view,
            move |_| edit_items(parent, view)
        ));
    }
}

pub(super) fn edit_items(parent: gtk::ApplicationWindow, view: Rc<View>) {
    if view.star_read.get() == StarRead::Closed {
        return;
    }
    let mut items = view.selected_items();
    match items.len() {
        0 => (),
        1 => {
            let item = items.pop().unwrap();
            glib::spawn_future_local(async move {
                if let Ok(bound) = gio::spawn_blocking(move || stars::bind_if_available(item)).await
                {
                    editor(parent, Some(view), bound).await;
                }
            });
        }
        _ => {
            glib::spawn_future_local(super::batch::edit_items(parent.upcast(), items));
        }
    }
}

pub(crate) fn annotate(parent: gtk::ApplicationWindow, file: gio::File) {
    let uri = file.uri();
    let parent = parent.downgrade();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || stars::for_edit(&stars_dir(), &uri)).await;
        let Some(parent) = parent.upgrade().filter(|w| w.is_visible()) else {
            return;
        };
        match result {
            Ok(Ok(item)) => editor(parent, None, item).await,
            other => {
                let reason = match other {
                    Ok(Err(e)) => e.to_string(),
                    _ => "The editor is unavailable.".to_owned(),
                };
                let dialog = gtk::MessageDialog::builder()
                    .transient_for(&parent)
                    .modal(true)
                    .destroy_with_parent(true)
                    .buttons(gtk::ButtonsType::Close)
                    .text("Cannot edit tags and rating")
                    .secondary_text(reason)
                    .build();
                dialog.run_future().await;
                dialog.close();
            }
        }
    });
}

async fn editor(parent: gtk::ApplicationWindow, view: Option<Rc<View>>, item: Item) {
    let closed = || {
        view.as_ref()
            .is_some_and(|view| view.star_read.get() == StarRead::Closed)
    };
    if closed() {
        return;
    }
    if let Some(view) = &view
        && let Some(dialog) = view.confirmation.borrow().as_ref()
    {
        dialog.present();
        return;
    }
    if let Ok(Ok(tags)) = gio::spawn_blocking(super::catalog::load).await {
        super::tag_ui::publish(tags);
    }
    let dialog = gtk::Dialog::builder()
        .title("Tags & Rating")
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    if let Some(view) = &view {
        view.confirmation.replace(Some(dialog.clone()));
    }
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
    let uri = item.uri.clone();
    let folder = gio::spawn_blocking(move || {
        let file = gio::File::for_uri(&uri);
        file.query_file_type(
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        ) == gio::FileType::Directory
    })
    .await
    .unwrap_or(false);
    let recursive = gtk::CheckButton::with_label("Apply to Contents");
    recursive.set_tooltip_text(Some(
        "Add these tags to existing files and subfolders. Other tags and ratings are kept.",
    ));
    if folder {
        content.append(&recursive);
    }
    super::tag_ui::choices(&content, &tags, None, std::slice::from_ref(&item));
    let note = gtk::Label::builder()
        .label("Saved in Odyssey only. Unstarring keeps these details. Clear tags and choose Unrated to remove them.")
        .wrap(true)
        .max_width_chars(42)
        .xalign(0.)
        .build();
    note.add_css_class("dim-label");
    content.append(&note);
    loop {
        if dialog.run_future().await != gtk::ResponseType::Accept || closed() {
            break;
        }
        let error = match Annotation::parse(rating.selected() as u8, tags.text().as_str()) {
            Ok(edit) => {
                // Keep the original revision for all retries. A different
                // window's changes must never become an implicit overwrite.
                let expected = item.clone();
                let children = recursive
                    .is_active()
                    .then(|| edit.tags.clone())
                    .filter(|s| !s.is_empty());
                dialog.set_sensitive(false);
                dialog.set_deletable(false);
                let result =
                    gio::spawn_blocking(move || stars::update(&stars_dir(), &expected, Some(edit)))
                        .await;
                dialog.set_deletable(true);
                dialog.set_sensitive(true);
                if closed() {
                    break;
                }
                match result {
                    Ok(Ok(())) => {
                        if let Some(tags) = children {
                            super::tag_ui::contents::start(
                                parent.clone(),
                                vec![item.uri.clone()],
                                tags,
                                true,
                            );
                        }
                        if let Some(view) = &view {
                            view.reload();
                        }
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
    if let Some(view) = &view {
        view.confirmation.take();
    }
    dialog.close();
}

#[test]
#[ignore = "set ODYSSEY_NOTES_BENCH=1 for 10,000 in-memory annotations"]
fn filter_ten_thousand_notes() {
    if std::env::var("ODYSSEY_NOTES_BENCH").as_deref() != Ok("1") {
        return;
    }
    let rows: Vec<_> = (0..10_000)
        .map(|i| {
            let mut item = Item::recent(format!("file:///folder/report-{i}"));
            item.annotation = Annotation::parse(
                4,
                if i % 4 == 0 {
                    "Work, Red"
                } else {
                    "Work, Redwood"
                },
            )
            .unwrap();
            Row {
                item: glib::BoxedAnyObject::new(item),
                terms: OnceCell::new(),
            }
        })
        .collect();
    let mut samples = Vec::new();
    for _ in 0..101 {
        let start = std::time::Instant::now();
        assert_eq!(
            rows.iter()
                .filter(|r| r.matches(&["report", "#red"], 4))
                .count(),
            2500
        );
        samples.push(start.elapsed());
    }
    let first = samples.remove(0);
    samples.sort_unstable();
    println!(
        "10k filters first {first:.2?} warm median {:.2?} p95 {:.2?}",
        samples[49], samples[94]
    );
}
