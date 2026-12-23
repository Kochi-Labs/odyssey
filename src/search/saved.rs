//! Explicit, in-memory filters belong to this pane's on-demand options menu.
//! No folder identity, content phrase, annotation or search history is stored.
use super::{INVALID_REGEX, SearchBar, SearchOptions, SearchQuery, options};
use crate::i18n::{mark, tr};
use gtk::{glib, prelude::*};
use std::{cell::RefCell, rc::Rc};

const LIMIT: usize = 12;
const FULL: &str = mark("Remove a saved filter before saving another.");

#[derive(Clone, PartialEq, Eq)]
struct Saved {
    name: String,
    options: SearchOptions,
}

impl Saved {
    fn capture(text: &str, options: SearchOptions) -> Result<Self, &'static str> {
        if !options.active(text) {
            return Err(mark("Enter a name or choose a type"));
        }
        if text.len() > 1024 || text.contains("://") || text.chars().any(char::is_control) {
            return Err(mark(
                "Use at most 1 KiB without URLs or control characters.",
            ));
        }
        if options.mode == crate::directory::NameMode::Regex
            && SearchQuery::new(text, options).invalid()
        {
            return Err(INVALID_REGEX);
        }
        Ok(Self {
            name: text.to_owned(),
            options,
        })
    }

    fn label(&self) -> String {
        let mode = options::MODES
            .iter()
            .find(|m| m.0 == self.options.mode)
            .unwrap()
            .1;
        let kind = options::KINDS
            .iter()
            .find(|k| k.0 == self.options.kind)
            .unwrap()
            .1;
        let mut label = format!("{} · {}", tr(mode), tr(kind));
        if self.options.case_sensitive {
            label.push_str(" · ");
            label.push_str(&tr("Match case"));
        }
        if !self.name.is_empty() {
            label = format!("{} · {label}", self.name);
        }
        label
    }

    fn apply(&self, bar: &SearchBar) {
        let Some(directory) = bar.directory.upgrade() else {
            return;
        };
        bar.syncing.set(true);
        bar.sync_settings(self.options);
        bar.fields().entry.set_text(&self.name);
        bar.syncing.set(false);
        bar.update(&directory);
        bar.fields().options.popdown();
        bar.fields().entry.grab_focus();
    }
}

pub(super) fn install(bar: &Rc<SearchBar>, content: &gtk::Box) {
    let values = Rc::new(RefCell::new(Vec::<Saved>::new()));
    let save = gtk::Button::with_label(&tr("Save name filter"));
    save.set_widget_name("odyssey-save-filter");
    save.set_tooltip_text(Some(&tr(
        "Keep up to 12 name filters until this pane closes.",
    )));
    let model = gtk::StringList::new(&[]);
    let choices = gtk::DropDown::new(Some(model.clone()), None::<gtk::Expression>);
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        item.set_child(Some(
            &gtk::Label::builder()
                .xalign(0.)
                .max_width_chars(32)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
        ));
    });
    factory.connect_bind(|_, item| {
        let value = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .unwrap()
            .string();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        label.set_label(&value);
        label.set_tooltip_text(Some(&value));
    });
    choices.set_factory(Some(&factory));
    choices.set_widget_name("odyssey-saved-filters");
    choices.set_tooltip_text(Some(&tr("Saved filters")));
    let apply = gtk::Button::with_label(&tr("Apply"));
    let remove = gtk::Button::with_label(&tr("Remove"));
    apply.set_widget_name("odyssey-apply-filter");
    remove.set_widget_name("odyssey-remove-filter");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.append(&save);
    buttons.append(&apply);
    buttons.append(&remove);
    let error = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .max_width_chars(32)
        .visible(false)
        .build();
    error.add_css_class("error");
    content.append(&choices);
    content.append(&buttons);
    content.append(&error);
    for widget in [
        apply.upcast_ref::<gtk::Widget>(),
        remove.upcast_ref(),
        choices.upcast_ref(),
    ] {
        widget.set_visible(false);
        model.connect_items_changed(glib::clone!(
            #[weak]
            widget,
            move |model, _, _, _| widget.set_visible(model.n_items() > 0)
        ));
    }
    save.connect_clicked(glib::clone!(
        #[weak]
        bar,
        #[strong]
        error,
        #[strong]
        values,
        #[strong]
        choices,
        #[strong]
        model,
        move |_| {
            let value = match Saved::capture(&bar.fields().entry.text(), bar.settings()) {
                Ok(value) => value,
                Err(message) => {
                    error.set_label(&tr(message));
                    error.set_visible(true);
                    return;
                }
            };
            error.set_visible(false);
            let existing = values.borrow().iter().position(|entry| entry == &value);
            if let Some(index) = existing {
                choices.set_selected(index as u32);
            } else if model.n_items() as usize >= LIMIT {
                error.set_label(&tr(FULL));
                error.set_visible(true);
            } else {
                let label = value.label();
                values.borrow_mut().push(value);
                model.append(&label);
                choices.set_selected(model.n_items() - 1);
            }
        }
    ));
    apply.connect_clicked(glib::clone!(
        #[weak]
        bar,
        #[strong]
        choices,
        #[strong]
        values,
        #[strong]
        error,
        move |_| {
            let value = values.borrow().get(choices.selected() as usize).cloned();
            if let Some(value) = value {
                error.set_visible(false);
                value.apply(&bar);
            }
        }
    ));
    remove.connect_clicked(move |_| {
        let index = choices.selected();
        if index < model.n_items() {
            values.borrow_mut().remove(index as usize);
            model.remove(index);
            error.set_visible(false);
        }
    });
}

#[test]
fn saved_names_reject_unsafe_or_unusable_input() {
    let default = SearchOptions::default();
    for name in ["", "path\n", "sftp://user:password@host", &"x".repeat(1025)] {
        assert!(Saved::capture(name, default).is_err());
    }
    let options = SearchOptions {
        mode: crate::directory::NameMode::Regex,
        ..default
    };
    assert!(Saved::capture("[", options).is_err());
    assert!(Saved::capture("[", default).is_ok());
    let options = SearchOptions {
        kind: crate::directory::ItemKind::Folders,
        ..default
    };
    assert!(Saved::capture("", options).is_ok());
}
