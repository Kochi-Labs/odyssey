//! Load only when opened. Applying a saved filter is entirely in memory.
use super::{
    StarRead, View,
    saved::{self, Criterion, Edit},
    tr,
};
use gtk::{gio, glib, prelude::*};
use std::rc::Rc;

pub(super) fn button(view: &Rc<View>) -> gtk::MenuButton {
    let menu = gtk::MenuButton::builder()
        .label(tr("Saved filters"))
        .build();
    let pop = gtk::Popover::new();
    pop.set_child(Some(&gtk::Spinner::new()));
    let view = Rc::downgrade(view);
    pop.connect_show(move |pop| {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let spinner = gtk::Spinner::builder().spinning(true).build();
        body.append(&spinner);
        pop.set_child(Some(&body));
        let weak = view.clone();
        let pop = pop.downgrade();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(|| saved::load(&glib::user_config_dir())).await;
            let (Some(view), Some(pop)) = (weak.upgrade(), pop.upgrade()) else {
                return;
            };
            if view.star_read.get() == StarRead::Closed || body.parent().is_none() {
                return;
            }
            body.remove(&spinner);
            if let Ok(Ok(filters)) = result {
                populate(&body, &pop, &view, filters);
            } else {
                body.append(&gtk::Label::new(Some(&tr("Could not load saved filters."))));
            }
        });
    });
    menu.set_popover(Some(&pop));
    menu
}

fn populate(body: &gtk::Box, pop: &gtk::Popover, view: &Rc<View>, filters: Vec<Criterion>) {
    let error = gtk::Label::builder()
        .wrap(true)
        .visible(false)
        .max_width_chars(34)
        .build();
    error.add_css_class("error");
    let filters = Rc::new(filters);
    if !filters.is_empty() {
        let names: Vec<_> = filters.iter().map(|f| f.name.as_str()).collect();
        let list = gtk::DropDown::from_strings(&names);
        body.append(&list);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let apply = gtk::Button::with_label(&tr("Apply"));
        let remove = gtk::Button::with_label(&tr("Remove"));
        row.append(&apply);
        row.append(&remove);
        body.append(&row);
        apply.connect_clicked(glib::clone!(
            #[weak]
            view,
            #[weak]
            pop,
            #[weak]
            list,
            #[strong]
            filters,
            move |_| {
                let Some(entry) = filters.get(list.selected() as usize) else {
                    return;
                };
                if let Some(live) = &view.filters {
                    live.include.set_active(entry.include);
                    live.minimum.set_selected(entry.minimum);
                    live.query.set_text(&entry.query());
                }
                pop.popdown();
            }
        ));
        remove.connect_clicked(glib::clone!(
            #[weak]
            pop,
            #[weak]
            list,
            #[strong]
            filters,
            #[weak]
            body,
            #[weak]
            error,
            move |_| {
                if let Some(entry) = filters.get(list.selected() as usize) {
                    write(&pop, &body, &error, Edit::Remove(entry.clone()));
                }
            }
        ));
    }
    let name = gtk::Entry::builder()
        .placeholder_text(tr("Filter name"))
        .build();
    let tag = gtk::Entry::builder()
        .placeholder_text(tr("Exact tag"))
        .build();
    let save = gtk::Button::with_label(&tr("Save"));
    body.append(&name);
    body.append(&tag);
    body.append(
        &gtk::Label::builder()
            .wrap(true)
            .max_width_chars(34)
            .label(tr(
                "Save the current rating and unstarred setting with this tag.",
            ))
            .build(),
    );
    body.append(&error);
    body.append(&save);
    let invalid = tr("Use a unique filter name and one tag of up to 64 characters each.");
    save.connect_clicked(glib::clone!(
        #[weak]
        view,
        #[weak]
        pop,
        #[weak]
        body,
        move |_| {
            let Some(live) = &view.filters else { return };
            let criterion = Criterion::new(
                &name.text(),
                &tag.text(),
                live.minimum.selected(),
                live.include.is_active(),
            );
            let Some(entry) = criterion.filter(|entry| !entry.duplicate(&filters)) else {
                error.set_label(&invalid);
                error.set_visible(true);
                return;
            };
            write(&pop, &body, &error, Edit::Add(entry));
        }
    ));
}

fn write(pop: &gtk::Popover, body: &gtk::Box, error: &gtk::Label, edit: Edit) {
    body.set_sensitive(false);
    let (body, pop, error) = (body.clone(), pop.downgrade(), error.clone());
    glib::spawn_future_local(async move {
        let result =
            gio::spawn_blocking(move || saved::update(&glib::user_config_dir(), edit)).await;
        let Some(pop) = pop.upgrade() else { return };
        if body.parent().is_none() {
            return;
        }
        if matches!(result, Ok(Ok(()))) {
            pop.popdown();
        } else {
            body.set_sensitive(true);
            error.set_label(&tr("Could not update saved filters. Reopen and try again."));
            error.set_visible(true);
        }
    });
}
