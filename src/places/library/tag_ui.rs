//! The toolbar edits the selection. Sidebar buttons only browse a tag.
use super::{
    batch,
    catalog::{self, Tag},
    stars, stars_dir,
};
use crate::i18n::{mark, tr};
use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, io};

pub(super) mod contents;

thread_local! {
    static TAGS: RefCell<Vec<Tag>> = RefCell::new(catalog::defaults());
    static SIDEBARS: RefCell<Vec<glib::WeakRef<gtk::Box>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn tags() -> Vec<Tag> {
    TAGS.with_borrow(Clone::clone)
}

pub(crate) fn watch(menu: &gtk::Box) {
    SIDEBARS.with_borrow_mut(|all| {
        all.retain(|s| s.upgrade().is_some());
        all.push(menu.downgrade());
    });
    menu.connect_map(|_| refresh());
}

pub(super) fn refresh() {
    glib::spawn_future_local(async {
        if let Ok((next, present)) =
            gio::spawn_blocking(|| (catalog::quick(), super::badges::available())).await
        {
            if let Ok(tags) = next {
                publish(tags);
            }
            if present {
                super::badges::enable();
            }
        }
    });
}

pub(super) fn publish(next: Vec<Tag>) {
    let old = TAGS.replace(next);
    if TAGS.with_borrow(|tags| *tags == old) {
        return;
    }
    SIDEBARS.with_borrow(|menus| {
        for menu in menus.iter().filter_map(|m| m.upgrade()) {
            super::super::refresh_tags(&menu);
        }
    });
}

pub(crate) fn dot(color: [u8; 3]) -> gtk::DrawingArea {
    let dot = gtk::DrawingArea::builder()
        .content_width(18)
        .content_height(18)
        .can_target(false)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    dot.set_draw_func(move |_, cr, w, h| {
        let [r, g, b] = color.map(|v| f64::from(v) / 255.);
        cr.set_source_rgb(r, g, b);
        cr.arc(
            f64::from(w) / 2.,
            f64::from(h) / 2.,
            6.,
            0.,
            std::f64::consts::TAU,
        );
        let _ = cr.fill();
    });
    dot
}

fn row(tag: &Tag) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.append(&dot(tag.color));
    row.append(
        &gtk::Label::builder()
            .label(&tag.name)
            .max_width_chars(25)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.)
            .hexpand(true)
            .build(),
    );
    row
}

pub(crate) fn alert(parent: &impl IsA<gtk::Window>, message: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .buttons(gtk::ButtonsType::Close)
        .text(message)
        .build();
    dialog.connect_response(|d, _| d.close());
    dialog.present();
}

pub(crate) fn install(
    button: &gtk::MenuButton,
    parent: &gtk::ApplicationWindow,
    directory: &crate::Directory,
    actions: &gio::SimpleActionGroup,
) {
    button.set_widget_name("odyssey-tag-toolbar");
    button.set_create_popup_func(glib::clone!(
        #[weak]
        parent,
        #[weak]
        directory,
        #[weak]
        actions,
        move |button| {
            if button.popover().is_none() {
                install_popover(button, &parent, &directory, &actions);
            }
        }
    ));
}

fn install_popover(
    button: &gtk::MenuButton,
    parent: &gtk::ApplicationWindow,
    directory: &crate::Directory,
    actions: &gio::SimpleActionGroup,
) {
    const STAR: &str = mark("Add to Starred");
    const ADD: &str = mark("Add a tag");
    const SELECT: &str = mark("Select an item to tag");
    const MANAGE: &str = mark("Manage Tags…");
    let popover = gtk::Popover::new();
    popover.set_has_arrow(false);
    popover.connect_show(glib::clone!(
        #[weak]
        parent,
        #[weak]
        directory,
        #[weak]
        actions,
        move |popup| {
            let library = directory.is_library();
            let selection = directory.selection_model().selection();
            let enabled = if library {
                actions.is_action_enabled("edit-starred-selection")
            } else {
                !directory.is_trash() && !selection.is_empty()
            };
            let body = gtk::Box::new(gtk::Orientation::Vertical, 3);
            let list = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let scroll = gtk::ScrolledWindow::builder()
                .child(&list)
                .max_content_height(300)
                .propagate_natural_height(true)
                .min_content_width(220)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            let edit = gtk::Button::with_label(&tr("Tags and Rating…"));
            edit.add_css_class("flat");
            edit.set_sensitive(enabled);
            edit.connect_clicked(glib::clone!(
                #[weak]
                popup,
                #[weak]
                parent,
                #[weak]
                directory,
                #[weak]
                actions,
                move |_| {
                    popup.popdown();
                    if library {
                        actions.activate_action("edit-starred-selection", None)
                    } else {
                        edit_selected(&parent, &directory)
                    }
                }
            ));
            body.append(&edit);
            if !library {
                let star = gtk::Button::with_label(&tr(STAR));
                star.set_action_name(Some("win.star-selection"));
                star.add_css_class("flat");
                star.connect_clicked(glib::clone!(
                    #[weak]
                    popup,
                    move |_| popup.popdown()
                ));
                body.append(&star);
            }
            body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let hint = gtk::Label::new(Some(&if enabled { tr(ADD) } else { tr(SELECT) }));
            hint.add_css_class("dim-label");
            body.append(&hint);
            for tag in tags() {
                let add = gtk::Button::builder()
                    .child(&row(&tag))
                    .sensitive(enabled)
                    .build();
                add.add_css_class("flat");
                crate::accessibility::set_label(add.upcast_ref(), &tag.name);
                add.connect_clicked(glib::clone!(
                    #[weak]
                    popup,
                    #[weak]
                    parent,
                    #[weak]
                    directory,
                    #[weak]
                    actions,
                    move |_| {
                        popup.popdown();
                        if library {
                            actions
                                .activate_action("apply-starred-tag", Some(&tag.name.to_variant()))
                        } else {
                            apply(parent, selected(&directory), tag.name.clone())
                        }
                    }
                ));
                list.append(&add);
            }
            body.append(&scroll);
            let manage = gtk::Button::with_label(&tr(MANAGE));
            manage.add_css_class("flat");
            manage.connect_clicked(glib::clone!(
                #[weak]
                popup,
                #[weak]
                parent,
                move |_| {
                    popup.popdown();
                    glib::spawn_future_local(manager(parent));
                }
            ));
            body.append(&manage);
            popup.set_child(Some(&body));
        }
    ));
    button.set_popover(Some(&popover));
}

fn selected(directory: &crate::Directory) -> Vec<String> {
    let selection = directory.selection_model().selection();
    let Some((rest, first)) = gtk::BitsetIter::init_first(&selection) else {
        return vec![];
    };
    std::iter::once(first)
        .chain(rest)
        .filter_map(|i| directory.file_at(i))
        .map(|f| f.uri().to_string())
        .collect()
}

pub(crate) fn edit_selected(parent: &gtk::ApplicationWindow, directory: &crate::Directory) {
    let uris = selected(directory);
    if let [uri] = uris.as_slice() {
        super::annotate(parent.clone(), gio::File::for_uri(uri));
    } else if !uris.is_empty() {
        if uris.iter().all(|uri| uri.starts_with("file:")) {
            let paths = uris
                .iter()
                .filter_map(|u| crate::file_manager::local_uri(u))
                .collect();
            glib::spawn_future_local(super::edit_selection(parent.clone().upcast(), paths));
        } else {
            glib::spawn_future_local(batch::edit_uris(parent.clone().upcast(), uris));
        }
    }
}

pub(crate) fn apply(parent: gtk::ApplicationWindow, uris: Vec<String>, tag: String) {
    if uris.is_empty() {
        return;
    }
    contents::start(parent, uris, tag, false)
}

async fn manager(parent: gtk::ApplicationWindow) {
    let dialog = gtk::Dialog::builder()
        .title("Manage Tags")
        .transient_for(&parent)
        .modal(true)
        .destroy_with_parent(true)
        .build();
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.add_button("New Tag…", gtk::ResponseType::Accept);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    dialog.content_area().append(
        &gtk::ScrolledWindow::builder()
            .max_content_height(390)
            .propagate_natural_height(true)
            .min_content_width(320)
            .child(&list)
            .build(),
    );
    loop {
        let Ok(Ok(items)) = gio::spawn_blocking(catalog::load).await else {
            alert(
                &parent,
                "Cannot read the tag catalog. Existing tags have been kept.",
            );
            break;
        };
        if !parent.is_visible() {
            break;
        }
        publish(items.clone());
        while let Some(child) = list.first_child() {
            list.remove(&child)
        }
        for (i, tag) in items.iter().enumerate() {
            let button = gtk::Button::builder()
                .child(&row(tag))
                .tooltip_text("Rename or recolor")
                .build();
            button.add_css_class("flat");
            button.connect_clicked(glib::clone!(
                #[weak]
                dialog,
                move |_| dialog.response(gtk::ResponseType::Other(i as u16))
            ));
            list.append(&button);
        }
        let original = match dialog.run_future().await {
            gtk::ResponseType::Accept => None,
            gtk::ResponseType::Other(i) => items.get(i as usize).cloned(),
            _ => break,
        };
        edit_definition(&dialog, original, &items).await;
    }
    dialog.close();
}

async fn edit_definition(parent: &gtk::Dialog, original: Option<Tag>, items: &[Tag]) {
    let dialog = gtk::Dialog::builder()
        .title(if original.is_none() {
            "New Tag"
        } else {
            "Edit Tag"
        })
        .modal(true)
        .destroy_with_parent(true)
        .transient_for(parent)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Save", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let entry = gtk::Entry::builder()
        .placeholder_text("Tag name")
        .max_length(64)
        .activates_default(true)
        .build();
    if let Some(old) = &original {
        entry.set_text(&old.name)
    }
    let [r, g, b] = original
        .as_ref()
        .map_or([46, 148, 255], |t| t.color)
        .map(|v| f32::from(v) / 255.);
    let color = gtk::ColorButton::with_rgba(&gtk::gdk::RGBA::new(r, g, b, 1.));
    color.set_use_alpha(false);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.append(&color);
    line.append(&entry);
    dialog.content_area().append(&line);
    let error = gtk::Label::new(None);
    error.add_css_class("error");
    error.set_wrap(true);
    dialog.content_area().append(&error);
    while dialog.run_future().await == gtk::ResponseType::Accept {
        let name = entry.text().trim().to_owned();
        let c = color.rgba();
        let rgb = [c.red(), c.green(), c.blue()].map(|x| (x * 255.).round() as u8);
        let target = items
            .iter()
            .find(|t| {
                glib::casefold(&t.name) == glib::casefold(&name) && Some(*t) != original.as_ref()
            })
            .cloned();
        if let Some(existing) = &target {
            let Some(old) = &original else {
                error.set_label("This tag already exists.");
                continue;
            };
            let confirm=gtk::MessageDialog::builder().transient_for(&dialog).modal(true).destroy_with_parent(true)
                .text(format!("Merge “{}” into “{}”?",old.name,existing.name))
                .secondary_text("Keep the destination name and color. Items and saved searches for both tags will use the merged tag.").build();
            confirm.add_button("Cancel", gtk::ResponseType::Cancel);
            confirm.add_button("Merge", gtk::ResponseType::Accept);
            let result = confirm.run_future().await;
            confirm.close();
            if result != gtk::ResponseType::Accept {
                continue;
            }
        }
        let old = original.clone();
        dialog.set_sensitive(false);
        let result =
            gio::spawn_blocking(move || catalog::save(old.as_ref(), &name, rgb, target.as_ref()))
                .await;
        dialog.set_sensitive(true);
        match result {
            Ok(Ok(_)) => break,
            Ok(Err(e)) => error.set_label(&e.to_string()),
            Err(_) => error.set_label("Could not save tag."),
        }
    }
    dialog.close();
}

fn set_tag(entry: &gtk::Entry, name: &str, active: bool) {
    let text = entry.text();
    let mut names: Vec<_> = text
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && glib::casefold(s) != glib::casefold(name))
        .collect();
    if active {
        names.push(name)
    }
    entry.set_text(&names.join(", "));
}

pub(super) fn choices(
    area: &gtk::Box,
    add: &gtk::Entry,
    remove: Option<&gtk::Entry>,
    items: &[stars::Item],
) {
    let grid = gtk::Grid::builder()
        .column_spacing(8)
        .row_spacing(3)
        .build();
    for (i, tag) in tags().into_iter().enumerate() {
        let check = gtk::CheckButton::with_label(&tag.name);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        line.append(&dot(tag.color));
        line.append(&check);
        check.set_tooltip_text(Some(&tag.name));
        let name = tag.name;
        let key = glib::casefold(&name);
        let count = items
            .iter()
            .filter(|item| {
                item.annotation
                    .tags
                    .split(", ")
                    .any(|s| glib::casefold(s) == key)
            })
            .count();
        let all = count == items.len();
        let mixed = count != 0 && !all;
        check.set_active(all);
        check.set_inconsistent(mixed);
        // Keep free-form edits and toggles synchronized without rewriting
        // an entry (and moving its cursor) during a keystroke.
        let updating = std::rc::Rc::new(std::cell::Cell::new(false));
        let removal = remove.map(|entry| entry.downgrade());
        for field in std::iter::once(add).chain(remove) {
            field.connect_changed(glib::clone!(
                #[weak]
                check,
                #[weak]
                add,
                #[strong]
                removal,
                #[strong]
                key,
                #[strong]
                updating,
                move |_| {
                    if updating.replace(true) {
                        return;
                    }
                    let contains = |entry: &gtk::Entry| {
                        entry
                            .text()
                            .split(',')
                            .any(|s| glib::casefold(s.trim()) == key)
                    };
                    let added = contains(&add);
                    let removed = removal
                        .as_ref()
                        .and_then(|r| r.upgrade())
                        .is_some_and(|e| contains(&e));
                    check.set_inconsistent(!added && !removed && mixed && removal.is_some());
                    check.set_active(!removed && (added || (removal.is_some() && all)));
                    updating.set(false);
                }
            ));
        }
        check.connect_toggled(glib::clone!(
            #[weak]
            add,
            move |check| {
                if updating.replace(true) {
                    return;
                }
                check.set_inconsistent(false);
                set_tag(&add, &name, check.is_active());
                if let Some(entry) = removal.as_ref().and_then(|r| r.upgrade()) {
                    set_tag(&entry, &name, !check.is_active())
                }
                updating.set(false);
            }
        ));
        grid.attach(&line, (i % 2) as i32, (i / 2) as i32, 1, 1);
    }
    area.append(
        &gtk::ScrolledWindow::builder()
            .child(&grid)
            .max_content_height(150)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{find, in_private_trash_session, wait_for};
    use std::fs;

    #[test]
    #[ignore = "private GTK display and D-Bus"]
    fn toolbar_applies_tag_in_place_and_folder_contents_are_opt_in() {
        in_private_trash_session(
            "places::library::tag_ui::tests::toolbar_applies_tag_in_place_and_folder_contents_are_opt_in",
            |home| {
                gtk::init().unwrap();
                let app = gtk::Application::builder()
                    .application_id("io.github.kochi_labs.Odyssey.ToolbarTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                let mut tagged = stars::Item::recent("file:///a".into());
                tagged.annotation.tags = "Red".into();
                let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let add = gtk::Entry::new();
                let remove = gtk::Entry::new();
                choices(
                    &area,
                    &add,
                    Some(&remove),
                    &[tagged, stars::Item::recent("file:///b".into())],
                );
                let red = find(area.upcast_ref(), &|b: &gtk::CheckButton| {
                    b.label().as_deref() == Some("Red")
                })
                .unwrap();
                assert!(red.is_inconsistent());
                red.set_active(true);
                assert_eq!(add.text(), "Red");
                assert!(!red.is_inconsistent());
                red.set_active(false);
                assert_eq!(remove.text(), "Red");
                assert!(add.text().is_empty());
                remove.set_text("");
                assert!(red.is_inconsistent());
                add.set_text("work, RED");
                assert!(red.is_active() && !red.is_inconsistent());
                assert_eq!(add.text(), "work, RED");
                let folder = home.join("papers");
                fs::create_dir(&folder).unwrap();
                let nested = folder.join("report.pdf");
                fs::write(&nested, b"original").unwrap();
                std::os::unix::fs::symlink(home, folder.join("cycle")).unwrap();
                let dir = crate::Directory::for_folder(&gio::File::for_path(home));
                let _tabs = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default());
                let main = app.active_window().unwrap();
                main.set_default_size(1280, 720);
                wait_for(|| dir.is_ready() && main.is_mapped());
                let selected = dir
                    .find_child(std::path::Path::new("papers"))
                    .unwrap()
                    .1
                    .unwrap();
                dir.selection_model().select_item(selected, true);
                let tags = find(main.upcast_ref(), &|b: &gtk::MenuButton| {
                    b.widget_name() == "odyssey-tag-toolbar"
                })
                .unwrap();
                wait_for(|| tags.is_mapped());
                assert!(
                    tags.popover().is_none(),
                    "tag menu allocated before first use"
                );
                tags.popup();
                let pop = tags.popover().unwrap();
                wait_for(|| pop.is_visible());
                let blue = find(pop.upcast_ref(), &|b: &gtk::Button| {
                    find(b.upcast_ref(), &|l: &gtk::Label| l.text() == "Blue").is_some()
                })
                .unwrap();
                blue.emit_clicked();
                let uri = gio::File::for_path(&folder).uri().to_string();
                wait_for(|| {
                    stars::existing(&stars_dir(), &uri)
                        .ok()
                        .flatten()
                        .is_some_and(|n| !n.starred && n.annotation.tags == "Blue")
                });
                assert_eq!(dir.file().unwrap().path().unwrap(), home);
                assert_eq!(stars::all(&stars_dir()).unwrap().len(), 1);
                wait_for(|| {
                    find(main.upcast_ref(), &|l: &gtk::Label| {
                        l.widget_name() == "odyssey-tag-badge"
                            && l.tooltip_text().as_deref() == Some("Blue")
                    })
                    .is_some()
                });
                contents::start(
                    main.clone().downcast().unwrap(),
                    vec![uri],
                    "Blue".into(),
                    true,
                );
                wait_for(|| stars::all(&stars_dir()).unwrap().len() == 2);
                assert_eq!(fs::read(&nested).unwrap(), b"original");
                assert!(
                    stars::all(&stars_dir())
                        .unwrap()
                        .iter()
                        .all(|i| i.annotation.tags == "Blue")
                );
                main.close();
            },
        )
    }
}
