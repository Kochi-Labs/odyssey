//! Build the filter controls only when requested. The bar remains the single
//! source of truth even when options change while the popover is closed.
use std::rc::Rc;

use gtk::{glib, prelude::*};

use super::SearchBar;
use crate::directory::{ItemKind, NameMode, SearchOptions};

const MODES: [(NameMode, &str, &str); 6] = [
    (NameMode::Contains, "Contains", "Search by name"),
    (NameMode::StartsWith, "Starts with", "Name starts with"),
    (NameMode::EndsWith, "Ends with", "Name ends with"),
    (NameMode::Exact, "Exact name", "Enter the full name"),
    (
        NameMode::Pattern,
        "Wildcard pattern",
        "Pattern, e.g. photo-??.png",
    ),
    (
        NameMode::Extension,
        "Extension",
        "Extensions, e.g. jpg, png",
    ),
];
const KINDS: [(ItemKind, &str); 4] = [
    (ItemKind::Any, "All items"),
    (ItemKind::Files, "Files"),
    (ItemKind::Folders, "Folders"),
    (ItemKind::Links, "Symbolic links"),
];

pub(super) struct Controls {
    mode: gtk::DropDown,
    kind: gtk::DropDown,
    case: gtk::CheckButton,
    hint: gtk::Label,
    reset: gtk::Button,
}

pub(super) fn button() -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("preferences-system-symbolic")
        .tooltip_text("Search options")
        .has_frame(false)
        .build();
    button.set_widget_name("odyssey-search-options");
    button
}

pub(super) fn install(bar: &Rc<SearchBar>) {
    bar.options.set_create_popup_func(glib::clone!(
        #[weak]
        bar,
        move |button| {
            if button.popover().is_none() {
                bar.option_controls.get_or_init(|| build(&bar));
                sync(&bar);
            }
        }
    ));
}

fn build(bar: &Rc<SearchBar>) -> Controls {
    let popover = gtk::Popover::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    for edge in ["margin-start", "margin-end", "margin-top", "margin-bottom"] {
        content.set_property(edge, 8);
    }
    popover.set_child(Some(&content));
    let title = gtk::Label::new(Some("Search options"));
    title.add_css_class("heading");
    title.set_xalign(0.);
    content.append(&title);

    let fields = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .build();
    let field = |row, caption, id, choices: &[&str]| {
        let label = gtk::Label::with_mnemonic(caption);
        label.set_xalign(0.);
        let menu = gtk::DropDown::from_strings(choices);
        menu.set_widget_name(id);
        menu.set_hexpand(true);
        label.set_mnemonic_widget(Some(&menu));
        fields.attach(&label, 0, row, 1, 1);
        fields.attach(&menu, 1, row, 1, 1);
        menu
    };
    let mode = field(0, "_Name", "odyssey-search-mode", &MODES.map(|m| m.1));
    let kind = field(1, "_Type", "odyssey-search-kind", &KINDS.map(|k| k.1));
    content.append(&fields);
    let case = gtk::CheckButton::with_label("Match case");
    content.append(&case);
    let hint = gtk::Label::builder()
        .wrap(true)
        .max_width_chars(32)
        .xalign(0.)
        .build();
    hint.add_css_class("dim-label");
    content.append(&hint);
    let reset = gtk::Button::with_label("Reset options");
    reset.set_tooltip_text(Some("Keep the search text and restore default options"));
    content.append(&reset);

    // Read only the changed field. Programmatic updates therefore cannot
    // feed other controls' old values back into a new search.
    mode.connect_selected_notify(glib::clone!(
        #[weak]
        bar,
        move |dropdown| {
            let old = bar.settings();
            if let Some(&(mode, _, _)) = MODES.get(dropdown.selected() as usize)
                && mode != old.mode
            {
                bar.set_settings(SearchOptions { mode, ..old });
            }
        }
    ));
    kind.connect_selected_notify(glib::clone!(
        #[weak]
        bar,
        move |dropdown| {
            let old = bar.settings();
            if let Some(&(kind, _)) = KINDS.get(dropdown.selected() as usize)
                && kind != old.kind
            {
                bar.set_settings(SearchOptions { kind, ..old });
            }
        }
    ));
    case.connect_toggled(glib::clone!(
        #[weak]
        bar,
        move |button| {
            let old = bar.settings();
            if button.is_active() != old.case_sensitive {
                bar.set_settings(SearchOptions {
                    case_sensitive: button.is_active(),
                    ..old
                });
            }
        }
    ));
    reset.connect_clicked(glib::clone!(
        #[weak]
        bar,
        move |_| bar.set_settings(SearchOptions::default())
    ));
    bar.options.set_popover(Some(&popover));
    Controls {
        mode,
        kind,
        case,
        hint,
        reset,
    }
}

pub(super) fn sync(bar: &SearchBar) {
    let options = bar.settings();
    let active = options != SearchOptions::default();
    let mode = MODES.iter().position(|m| m.0 == options.mode).unwrap();
    let kind = KINDS.iter().position(|k| k.0 == options.kind).unwrap();
    bar.entry.set_placeholder_text(Some(MODES[mode].2));
    bar.options.set_has_frame(active);
    if active {
        let case = if options.case_sensitive {
            " · Match case"
        } else {
            ""
        };
        bar.options.set_tooltip_text(Some(&format!(
            "Search options · {} · {}{case}",
            MODES[mode].1, KINDS[kind].1
        )));
        bar.options.add_css_class("suggested-action");
    } else {
        bar.options.set_tooltip_text(Some("Search options"));
        bar.options.remove_css_class("suggested-action");
    }
    if let Some(controls) = bar.option_controls.get() {
        controls.mode.set_selected(mode as u32);
        controls.kind.set_selected(kind as u32);
        controls.case.set_active(options.case_sensitive);
        controls.reset.set_sensitive(active);
        controls.hint.set_label(match options.mode {
            NameMode::Pattern => {
                "Match the full name. Use * for any number of characters or ? for one."
            }
            NameMode::Extension => {
                "Separate extensions with commas, e.g. jpg, png. Leading dots are optional."
            }
            _ => "Leave the name blank to filter by type alone.",
        });
    }
}
