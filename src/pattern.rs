//! Select positions in the current listing without creating row objects.
use std::{cell::RefCell, rc::Rc};

use crate::i18n::{plural, tr};
use gtk::{gio, glib, prelude::*};

use crate::{Directory, selection::FileSelection};

fn same(a: char, b: char, case_sensitive: bool) -> bool {
    a == b
        || !case_sensitive
            && if a.is_ascii() && b.is_ascii() {
                a.eq_ignore_ascii_case(&b)
            } else {
                a.to_lowercase().eq(b.to_lowercase())
            }
}

// Remember only the most recent star. If the next literal fails, consume one
// more Unicode character with that star and retry its suffix. This avoids
// recursive backtracking and allocating a lowercase copy of every filename.
pub(crate) fn matches(pattern: &str, name: &str, case_sensitive: bool) -> bool {
    let mut tokens = pattern.chars();
    let mut text = name.chars();
    let mut star = None;
    while !text.as_str().is_empty() {
        match tokens.next() {
            Some('*') => star = Some((tokens.clone(), text.clone())),
            Some(token)
                if token == '?' || same(token, text.clone().next().unwrap(), case_sensitive) =>
            {
                text.next();
            }
            _ => {
                let Some((suffix, start)) = &mut star else {
                    return false;
                };
                start.next();
                tokens = suffix.clone();
                text = start.clone();
            }
        }
    }
    tokens.all(|c| c == '*')
}

fn matching(directory: &Directory, pattern: &str, case_sensitive: bool) -> gtk::Bitset {
    match pattern {
        "" => gtk::Bitset::new_empty(),
        "*" => gtk::Bitset::new_range(0, directory.n_items()),
        _ => directory.matching_rows(|name| matches(pattern, name, case_sensitive)),
    }
}

fn invert(selection: &FileSelection) {
    let all = gtk::Bitset::new_range(0, selection.n_items());
    let remaining = all.copy();
    remaining.subtract(&selection.selection());
    selection.set_selection(&remaining, &all);
}

const REPLACE: gtk::ResponseType = gtk::ResponseType::Accept;
const ADD: gtk::ResponseType = gtk::ResponseType::Apply;
const SUBTRACT: gtk::ResponseType = gtk::ResponseType::Other(1);

fn match_count(n: u64) -> String {
    plural("{count} match", "{count} matches", n as usize).replace("{count}", &n.to_string())
}

fn show(window: &gtk::ApplicationWindow, directory: &Directory) {
    let dialog = gtk::Dialog::builder()
        .title(tr("Select by Pattern"))
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&tr("_Subtract"), SUBTRACT);
    dialog.add_button(&tr("_Add"), ADD);
    dialog.add_button(&tr("_Replace"), REPLACE);
    dialog.set_default_response(REPLACE);
    let content = dialog.content_area();
    content.set_spacing(10);
    for margin in ["margin-top", "margin-start", "margin-end", "margin-bottom"] {
        content.set_property(margin, 16);
    }
    let entry = gtk::Entry::builder()
        .activates_default(true)
        .placeholder_text("*.png")
        .build();
    let label = gtk::Label::with_mnemonic(&tr("_Pattern"));
    label.set_mnemonic_widget(Some(&entry));
    label.set_xalign(0.);
    let hint = gtk::Label::builder()
        .label(tr("Match the entire displayed name of each visible item. * matches any number of characters and ? matches one. All other characters are literal. Case is ignored unless you turn on Match case."))
        .xalign(0.)
        .wrap(true)
        .max_width_chars(44)
        .build();
    let case = gtk::CheckButton::with_mnemonic(&tr("_Match case"));
    let count = gtk::Label::builder()
        .xalign(0.)
        .accessible_role(gtk::AccessibleRole::Status)
        .build();
    content.append(&label);
    content.append(&entry);
    content.append(&hint);
    content.append(&case);
    content.append(&count);

    let results = Rc::new(RefCell::new(gtk::Bitset::new_empty()));
    let refresh = glib::clone!(
        #[weak]
        dialog,
        #[weak]
        directory,
        #[weak]
        entry,
        #[weak]
        case,
        #[weak]
        count,
        #[strong]
        results,
        move || {
            let hits = matching(&directory, &entry.text(), case.is_active());
            let n = hits.size();
            count.set_label(&match_count(n));
            for response in [REPLACE, ADD, SUBTRACT] {
                dialog.set_response_sensitive(response, n != 0);
            }
            results.replace(hits);
        }
    );
    refresh();
    entry.connect_changed({
        let refresh = refresh.clone();
        move |_| refresh()
    });
    case.connect_toggled({
        let refresh = refresh.clone();
        move |_| refresh()
    });
    // A monitor event, sort or filter can change all positions while the
    // dialog is open. Always commit the same bitset shown in the count.
    let updates = directory.connect_items_changed(move |_, _, _, _| refresh());
    let navigation = directory.connect_file_notify(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.response(gtk::ResponseType::Cancel)
    ));
    let directory = directory.clone();
    entry.grab_focus();
    dialog.run_async(move |dialog, response| {
        directory.disconnect(updates);
        directory.disconnect(navigation);
        let selection = directory.selection_model();
        let hits = results.borrow();
        if !hits.is_empty() {
            match response {
                REPLACE => {
                    selection.set_selection(&hits, &gtk::Bitset::new_range(0, selection.n_items()));
                }
                ADD => {
                    selection.set_selection(&hits, &hits);
                }
                SUBTRACT => {
                    selection.set_selection(&gtk::Bitset::new_empty(), &hits);
                }
                _ => {}
            }
        }
        dialog.close();
    });
}

pub(super) fn menu(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
) -> gtk::MenuButton {
    let select = gio::SimpleAction::new("select-pattern", None);
    select.connect_activate(glib::clone!(
        #[weak]
        window,
        #[weak]
        directory,
        move |_, _| show(&window, &directory)
    ));
    let inverse = gio::SimpleAction::new("invert-selection", None);
    inverse.connect_activate(glib::clone!(
        #[weak]
        directory,
        move |_, _| invert(&directory.selection_model())
    ));
    directory.watch_folder(glib::clone!(
        #[weak]
        select,
        #[weak]
        inverse,
        move |directory| {
            let available = !directory.is_library();
            select.set_enabled(available);
            inverse.set_enabled(available);
        }
    ));
    actions.add_action(&select);
    actions.add_action(&inverse);
    app.set_accels_for_action("win.select-pattern", &["<Control>s"]);
    app.set_accels_for_action("win.invert-selection", &["<Control>i"]);
    let button = gtk::MenuButton::builder()
        .label(tr("Select"))
        .margin_end(12)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    crate::menu_on_open(button, || {
        let menu = gio::Menu::new();
        menu.append(Some(&tr("Select by Pattern…")), Some("win.select-pattern"));
        menu.append(Some(&tr("Invert Selection")), Some("win.invert-selection"));
        menu
    })
}

#[cfg(test)]
pub(super) fn verify_large(directory: &Directory, selection: &FileSelection) {
    let before = selection.selection();
    // The final raw name has a long display suffix in the view fixture.
    let exact = matching(directory, "file-?????", false);
    assert_eq!(exact.size(), 99_999);
    assert!(!exact.contains(99_999));
    let all = matching(directory, "file-?????*", false);
    assert_eq!(all.size(), 100_000);
    selection.set_selection(&all, &all);
    invert(selection);
    assert!(selection.selection().is_empty());
    let last = matching(directory, "file-9999?*", true);
    assert_eq!(last.size(), 10);
    selection.set_selection(&last, &last);
    invert(selection);
    assert_eq!(selection.selection().size(), 99_990);
    assert!(selection.is_selected(99_989));
    assert!(!selection.is_selected(99_990));
    invert(selection);
    assert!(selection.selection().equals(&before));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_the_whole_name_by_character() {
        assert!(matches("*.png", "Summer photo.PNG", false));
        assert!(!matches("*.png", "Summer photo.PNG", true));
        assert!(!matches("*.png", "picture.png.bak", false));
        assert!(matches("a*?**b", "a🗂b", true));
        assert!(!matches("a*?**b", "ab", true));
        assert!(matches("a*?**b", "a\nb", true));
        assert!(matches("[A] ?? *.txt", "[a] æß résumé.txt", false));
        assert!(matches("*é*.TXT", "RÉSUMÉ.txt", false));
        assert!(!matches("*é*.TXT", "RÉSUMÉ.txt", true));
        assert!(matches("*.a*aab", "notes.aaaab", false));
        assert!(!matches("*.a*aab", "notes.aaaac", false));
    }
}
