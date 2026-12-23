use super::{
    alert, describe,
    manifest::{self, Change, Pack},
    tr,
};
use gtk::{gio, glib, prelude::*};
use std::{io, rc::Rc};

pub(crate) fn manage(parent: &gtk::Window) {
    let window = parent.clone();
    glib::spawn_future_local(async move {
        if let Err(e) = run(&window).await {
            alert(&window, &tr("Action pack unavailable"), &e.to_string())
        }
    });
}

async fn worker<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    gio::spawn_blocking(f)
        .await
        .map_err(|_| io::Error::other(tr("Action pack unavailable").to_string()))?
}

fn local_source(file: gio::File) -> Option<std::path::PathBuf> {
    if file.is_native() && file.has_uri_scheme("file") {
        file.path()
    } else {
        None
    }
}

#[test]
fn only_native_file_sources_can_be_imported() {
    let path = std::path::Path::new("/tmp/a pack.action");
    assert_eq!(
        local_source(gio::File::for_path(path)).as_deref(),
        Some(path)
    );
    for uri in [
        "sftp://example.invalid/test.action",
        "trash:///test.action",
        "https://example.invalid/pack",
    ] {
        assert!(local_source(gio::File::for_uri(uri)).is_none());
    }
}

async fn run(parent: &gtk::Window) -> io::Result<()> {
    while parent.is_visible() {
        let packs = worker(|| manifest::list(&glib::user_config_dir())).await?;
        if !parent.is_visible() {
            break;
        }
        let (response, pack) = choose(parent, packs).await;
        if !parent.is_visible() {
            break;
        }
        match (response, pack) {
            (gtk::ResponseType::Accept | gtk::ResponseType::Other(3), pack) => {
                let chooser = gtk::FileChooserNative::new(
                    Some(&tr("Choose an action pack")),
                    Some(parent),
                    gtk::FileChooserAction::Open,
                    Some(&tr("Import")),
                    Some(&tr("Cancel")),
                );
                if chooser.run_future().await == gtk::ResponseType::Accept && parent.is_visible() {
                    let path = chooser
                        .file()
                        .and_then(local_source)
                        .ok_or(io::ErrorKind::Unsupported)?;
                    let incoming = worker(move || manifest::Incoming::read(&path)).await?;
                    if !parent.is_visible()
                        || !review_import(
                            parent,
                            incoming.pack(),
                            pack.as_ref()
                                .filter(|_| response == gtk::ResponseType::Other(3)),
                        )
                        .await
                    {
                        continue;
                    }
                    worker(move || {
                        let root = glib::user_config_dir();
                        if response == gtk::ResponseType::Other(3) {
                            manifest::change(
                                &root,
                                &pack.ok_or(io::ErrorKind::InvalidInput)?,
                                Change::Update(Box::new(incoming)),
                            )
                        } else {
                            manifest::import(&root, incoming)
                        }
                    })
                    .await?;
                }
            }
            (gtk::ResponseType::Other(id), Some(pack)) => {
                let change = if id == 4 {
                    Change::Restore
                } else if id == 2 {
                    Change::Remove
                } else if pack.enabled {
                    Change::Disable
                } else {
                    Change::Enable
                };
                worker(move || manifest::change(&glib::user_config_dir(), &pack, change)).await?;
            }
            _ => break,
        }
    }
    Ok(())
}

async fn review_import(parent: &gtk::Window, pack: &Pack, previous: Option<&Pack>) -> bool {
    let dialog = gtk::Dialog::builder()
        .title(tr("Review action pack"))
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(480)
        .default_height(350)
        .build();
    let area = dialog.content_area();
    for edge in ["margin-start", "margin-end", "margin-top", "margin-bottom"] {
        area.set_property(edge, 12);
    }
    area.set_spacing(10);
    let matches = previous.is_none_or(|old| old.id == pack.id);
    let notice = if matches {
        tr("This pack will stay disabled until you enable it.")
    } else {
        tr("Choose a pack with the same ID to update it.")
    };
    area.append(
        &gtk::Label::builder()
            .label(notice)
            .wrap(true)
            .xalign(0.)
            .build(),
    );
    let text = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::Char)
        .build();
    crate::accessibility::set_label(text.upcast_ref(), &tr("Review action pack"));
    let mut review = format!(
        "{}\n{}{}",
        pack.action.label,
        pack.summary(),
        describe(&pack.action, "")
    );
    if let Some(old) = previous {
        review.push_str(&format!(
            "\n—— {} ——\n{}{}",
            tr("Installed version"),
            old.summary(),
            describe(&old.action, "")
        ));
    }
    text.buffer().set_text(&review);
    area.append(
        &gtk::ScrolledWindow::builder()
            .child(&text)
            .vexpand(true)
            .build(),
    );
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog
        .add_button(&tr("Import"), gtk::ResponseType::Accept)
        .set_sensitive(matches);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let response = dialog.run_future().await;
    dialog.close();
    matches && parent.is_visible() && response == gtk::ResponseType::Accept
}

async fn choose(parent: &gtk::Window, packs: Vec<Pack>) -> (gtk::ResponseType, Option<Pack>) {
    let dialog = gtk::Dialog::builder()
        .title(tr("Action packs"))
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(if packs.is_empty() { 360 } else { 520 })
        .default_height(if packs.is_empty() { -1 } else { 360 })
        .build();
    let area = dialog.content_area();
    area.set_spacing(10);
    for edge in ["margin-start", "margin-end", "margin-top", "margin-bottom"] {
        area.set_property(edge, 12);
    }
    let packs = Rc::new(packs);
    let names: Vec<_> = packs.iter().map(Pack::label).collect();
    let choices = super::selector(&names);
    crate::accessibility::set_label(choices.upcast_ref(), &tr("Action packs"));
    dialog.add_button(&tr("Import…"), gtk::ResponseType::Accept);
    if packs.is_empty() {
        let empty = gtk::Label::new(Some(&tr("No action packs installed.")));
        empty.set_margin_top(10);
        empty.set_margin_bottom(10);
        empty.set_wrap(true);
        area.append(&empty);
    } else {
        let toggle = dialog
            .add_button(&tr("Enable"), gtk::ResponseType::Other(1))
            .downcast::<gtk::Button>()
            .unwrap();
        dialog.add_button(&tr("Remove"), gtk::ResponseType::Other(2));
        let options = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let update = gtk::Button::with_label(&tr("Update…"));
        let restore = gtk::Button::with_label(&tr("Restore previous"));
        for (button, code) in [(&update, 3), (&restore, 4)] {
            let dialog = dialog.downgrade();
            button.connect_clicked(move |_| {
                if let Some(d) = dialog.upgrade() {
                    d.response(gtk::ResponseType::Other(code))
                }
            });
            options.append(button);
        }
        area.append(&choices);
        area.append(&options);
        area.append(&gtk::Label::builder().label(tr("Review the command carefully. External programs run with your permissions. Odyssey cannot undo their changes.")).wrap(true).xalign(0.).build());
        let text = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::Char)
            .build();
        crate::accessibility::set_label(text.upcast_ref(), &tr("Action packs"));
        area.append(
            &gtk::ScrolledWindow::builder()
                .vexpand(true)
                .child(&text)
                .build(),
        );
        let items = packs.clone();
        let refresh = move |choices: &gtk::DropDown| {
            if let Some(p) = items.get(choices.selected() as usize) {
                restore.set_sensitive(p.previous().is_some());
                toggle.set_label(&if p.enabled {
                    tr("Disable")
                } else {
                    tr("Enable")
                });
                let mut details = format!("{}{}", p.summary(), describe(&p.action, ""));
                if let Some(saved) = p.previous() {
                    details.push_str(&format!(
                        "\n—— {} ——\n{}{}",
                        tr("Restore previous"),
                        saved.summary(),
                        describe(&saved.action, "")
                    ));
                }
                text.buffer().set_text(&details);
                text.scroll_to_iter(&mut text.buffer().start_iter(), 0., true, 0., 0.);
            }
        };
        refresh(&choices);
        choices.connect_selected_notify(refresh);
    }
    dialog.add_button(&tr("Close"), gtk::ResponseType::Close);
    dialog.set_default_response(gtk::ResponseType::Close);
    let response = dialog.run_future().await;
    let pack = packs.get(choices.selected() as usize).cloned();
    dialog.close();
    (response, pack)
}
