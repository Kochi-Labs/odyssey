//! A multi-file edit is a patch against each original record. A blank field
//! preserves the individual value, including when the selection is mixed.
use super::{
    label_for_uri,
    stars::{self, Annotation, Item},
    stars_dir,
};
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use std::{
    io,
    path::{Path, PathBuf},
};

#[test]
fn patch_keeps_unrelated_values_and_reports_only_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("notes");
    let note = |name: &str| {
        let file = tmp.path().join(name);
        if !file.exists() {
            std::fs::write(&file, b"untouched").unwrap();
        }
        stars::for_edit(&store, &gio::File::for_path(file).uri()).unwrap()
    };
    for (name, rating, tags) in [
        ("a", 1, "Straße, Red"),
        ("b", 4, "Work"),
        ("c", 0, "Redwood"),
    ] {
        stars::update(
            &store,
            &note(name),
            Some(Annotation::parse(rating, tags).unwrap()),
        )
        .unwrap();
    }
    let items = [note("a"), note("b"), note("c")];
    stars::update(
        &store,
        &items[1],
        Some(Annotation::parse(2, "other writer").unwrap()),
    )
    .unwrap();
    let requested = patch(&items, "Holiday, HOLIDAY", "STRASSE, red", None).unwrap();
    let failed = apply(&store, &items, requested);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, items[1].uri);
    assert_eq!(
        note("a").annotation,
        Annotation::parse(1, "Holiday").unwrap()
    );
    assert_eq!(
        note("b").annotation,
        Annotation::parse(2, "other writer").unwrap()
    );
    assert_eq!(
        note("c").annotation,
        Annotation::parse(0, "Redwood, Holiday").unwrap()
    );
    assert!(stars::load(&store).unwrap().is_empty());
    let next = patch(&[note("a")], "", "Holiday", Some(0)).unwrap();
    assert!(apply(&store, &[note("a")], next).is_empty());
    assert_eq!(stars::all(&store).unwrap().len(), 2);
    assert!(patch(&items, "work", "WORK", None).is_err());
}

#[test]
fn batch_skips_unverified_bookmarks_without_rewriting_them() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("stars");
    let file = tmp.path().join("available");
    std::fs::write(&file, b"unchanged").unwrap();
    let uris = [&file, &tmp.path().join("missing")]
        .map(|path| gio::File::for_path(path).uri().to_string());
    for uri in &uris {
        stars::add(&store, uri).unwrap();
    }
    let items = stars::load(&store).unwrap();
    let edits = patch(&items, "Work", "", Some(3)).unwrap();
    let failures = apply(&store, &items, edits);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, uris[1]);
    let saved = stars::existing(&store, &uris[0]).unwrap().unwrap();
    assert!(saved.is_bound());
    assert_eq!(saved.annotation, Annotation::parse(3, "Work").unwrap());
    let missing = stars::existing(&store, &uris[1]).unwrap().unwrap();
    assert!(missing.starred && !missing.is_bound());
    assert_eq!(missing.annotation, Annotation::default());
    assert_eq!(std::fs::read(file).unwrap(), b"unchanged");
    assert!(!tmp.path().join("missing").exists());
}

fn patch(
    items: &[Item],
    add: &str,
    remove: &str,
    rating: Option<u8>,
) -> Result<Vec<Annotation>, &'static str> {
    let add = Annotation::parse(0, add)?.tags;
    let remove = glib::casefold(&Annotation::parse(0, remove)?.tags);
    let removing = |tag: &str| {
        if tag.is_empty() || remove.is_empty() {
            return false;
        }
        let folded = glib::casefold(tag);
        remove.split(", ").any(|r| r == folded.as_str())
    };
    if add.split(", ").any(removing) {
        return Err("A tag cannot be added and removed together.");
    }
    items
        .iter()
        .map(|item| {
            let old = &item.annotation;
            let mut tags = old
                .tags
                .split(", ")
                .filter(|tag| !removing(tag))
                .collect::<Vec<_>>();
            tags.push(&add);
            Annotation::parse(rating.unwrap_or(old.rating), &tags.join(", "))
        })
        .collect()
}

fn apply(store: &Path, items: &[Item], edits: Vec<Annotation>) -> Vec<(String, io::Error)> {
    items
        .iter()
        .zip(edits)
        .filter_map(|(item, edit)| {
            if item.annotation == edit {
                return None;
            }
            let bound;
            let item = if item.is_bound() {
                item
            } else {
                bound = stars::bind_if_available(item.clone());
                // A batch never implicitly creates a location-only note.
                // Existing legacy notes remain editable in Starred.
                if !bound.is_bound() && bound.annotation == Annotation::default() {
                    return Some((
                        item.uri.clone(),
                        io::Error::other(
                            "Could not verify this file. Its bookmark was kept unchanged.",
                        ),
                    ));
                }
                &bound
            };
            stars::update(store, item, Some(edit))
                .err()
                .map(|e| (item.uri.clone(), e))
        })
        .collect()
}

fn alert(parent: &gtk::Window, text: &str) {
    if !parent.is_visible() {
        return;
    }
    let dialog = gtk::MessageDialog::builder()
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .buttons(gtk::ButtonsType::Close)
        .text(tr("Tags and Rating…"))
        .secondary_text(text)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

pub(crate) async fn edit_selection(parent: gtk::Window, paths: Vec<PathBuf>) {
    edit_uris(
        parent,
        paths
            .iter()
            .map(|p| gio::File::for_path(p).uri().to_string())
            .collect(),
    )
    .await;
}

pub(super) async fn edit_uris(parent: gtk::Window, uris: Vec<String>) {
    let loaded = gio::spawn_blocking(move || {
        let store = stars_dir();
        uris.iter()
            .map(|uri| stars::for_edit(&store, uri))
            .collect::<io::Result<Vec<_>>>()
    })
    .await;
    if !parent.is_visible() {
        return;
    }
    let items = match loaded {
        Ok(Ok(items)) => items,
        Ok(Err(e)) => return alert(&parent, &e.to_string()),
        Err(_) => return alert(&parent, &tr("Could not load the selected notes.")),
    };
    edit_items(parent, items).await;
}

pub(super) async fn edit_items(parent: gtk::Window, items: Vec<Item>) {
    if let Ok(Ok(tags)) = gio::spawn_blocking(super::catalog::load).await {
        super::tag_ui::publish(tags);
    }
    let dialog = gtk::Dialog::builder()
        .modal(true)
        .transient_for(&parent)
        .destroy_with_parent(true)
        .title(tr("Tags and Rating…"))
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&tr("Save"), gtk::ResponseType::Accept);
    let area = dialog.content_area();
    area.set_spacing(8);
    for property in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        area.set_property(property, 16);
    }
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for item in items.iter().take(64) {
        let label = gtk::Label::builder()
            .label(item.label())
            .xalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(46)
            .build();
        label.set_tooltip_text(Some(&label_for_uri(&item.uri)));
        list.append(&label);
    }
    if items.len() > 64 {
        area.append(&gtk::Label::new(Some(&format!(
            "Showing 64 of {} selected items",
            items.len()
        ))));
    }
    area.append(
        &gtk::ScrolledWindow::builder()
            .propagate_natural_height(true)
            .max_content_height(160)
            .min_content_width(360)
            .child(&list)
            .build(),
    );
    let add = gtk::Entry::new();
    let remove = gtk::Entry::new();
    let keep = tr("Keep each rating");
    let unrated = tr("Unrated");
    let rating = gtk::DropDown::from_strings(&[&keep, &unrated, "1 ★", "2 ★", "3 ★", "4 ★", "5 ★"]);
    for (name, field) in [
        (tr("Add tags"), add.upcast_ref::<gtk::Widget>()),
        (tr("Remove tags"), remove.upcast_ref()),
        (tr("Rating"), rating.upcast_ref()),
    ] {
        let label = gtk::Label::new(Some(&name));
        label.set_xalign(0.);
        label.set_mnemonic_widget(Some(field));
        area.append(&label);
        area.append(field);
    }
    super::tag_ui::choices(&area, &add, Some(&remove), &items);
    let error = gtk::Label::new(None);
    error.add_css_class("error");
    error.set_wrap(true);
    area.append(&error);
    while dialog.run_future().await == gtk::ResponseType::Accept {
        let selected = rating.selected().checked_sub(1).map(|v| v as u8);
        match patch(&items, &add.text(), &remove.text(), selected) {
            Err(reason) => error.set_label(reason),
            Ok(edits) => {
                dialog.close();
                let result = gio::spawn_blocking(move || apply(&stars_dir(), &items, edits)).await;
                match result {
                    Ok(failed) if !failed.is_empty() => {
                        let text = failed
                            .into_iter()
                            .map(|(uri, e)| format!("{} — {e}", label_for_uri(&uri)))
                            .collect::<Vec<_>>()
                            .join("\n");
                        alert(&parent, &text);
                    }
                    Err(_) => alert(&parent, &tr("Check the selected notes before retrying.")),
                    _ => (),
                }
                return;
            }
        }
    }
    dialog.close();
}
