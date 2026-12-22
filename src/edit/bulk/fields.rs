use super::pattern::{Case, Number, Pattern, Position, Scope};
use gtk::prelude::*;

pub(super) struct Fields {
    pub container: gtk::Box,
    pub find: gtk::Entry,
    replace: gtk::Entry,
    scope: gtk::DropDown,
    case: gtk::DropDown,
    prefix: gtk::Entry,
    suffix: gtk::Entry,
    position: gtk::DropDown,
    start: gtk::Entry,
    step: gtk::Entry,
    width: gtk::Entry,
    separator: gtk::Entry,
}

fn labeled(row: &gtk::Box, title: &str, widget: &impl IsA<gtk::Widget>) {
    let label = gtk::Label::new(Some(title));
    label.set_mnemonic_widget(Some(widget));
    row.append(&label);
    row.append(widget);
}

fn entry(row: &gtk::Box, title: &str) -> gtk::Entry {
    let field = gtk::Entry::builder()
        .placeholder_text(title)
        .hexpand(true)
        .width_chars(8)
        .max_length(255)
        .build();
    labeled(row, title, &field);
    field
}

fn numeric(row: &gtk::Box, title: &str, digits: i32) -> gtk::Entry {
    let field = entry(row, title);
    field.set_width_chars(digits);
    field.set_max_width_chars(digits);
    field.set_hexpand(false);
    field.set_input_purpose(gtk::InputPurpose::Digits);
    field.set_text("1");
    field
}

fn dropdown(row: &gtk::Box, title: &str, options: &[&str]) -> gtk::DropDown {
    let field = gtk::DropDown::from_strings(options);
    labeled(row, title, &field);
    field
}

impl Fields {
    pub fn new() -> Self {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let row = || {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            container.append(&row);
            row
        };
        let replacement = row();
        let find = entry(&replacement, "Find");
        let replace = entry(&replacement, "Replace with");
        let rules = row();
        let scope = dropdown(
            &rules,
            "Find and case",
            &["Full name", "Name only", "Extension only"],
        );
        let case = dropdown(&rules, "Case", &["Keep case", "lowercase", "UPPERCASE"]);
        let affixes = row();
        let prefix = entry(&affixes, "Prefix");
        let suffix = entry(&affixes, "Suffix");
        let position = dropdown(
            &affixes,
            "Number",
            &["Off", "Before name", "After name", "Replace name"],
        );
        let numbering = row();
        let start = numeric(&numbering, "Start at", 9);
        let step = numeric(&numbering, "Step", 6);
        let width = numeric(&numbering, "Digits", 2);
        let separator = entry(&numbering, "Separator");
        separator.set_text("-");
        numbering.set_visible(false);
        position.connect_selected_notify({
            let separator = separator.clone();
            move |dropdown| {
                numbering.set_visible(dropdown.selected() != 0);
                separator.set_sensitive(dropdown.selected() != 3);
            }
        });
        Self {
            container,
            find,
            replace,
            scope,
            case,
            prefix,
            suffix,
            position,
            start,
            step,
            width,
            separator,
        }
    }

    pub fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        for entry in [
            &self.find,
            &self.replace,
            &self.prefix,
            &self.suffix,
            &self.start,
            &self.step,
            &self.width,
            &self.separator,
        ] {
            let changed = changed.clone();
            entry.connect_changed(move |_| changed());
        }
        for menu in [&self.scope, &self.case, &self.position] {
            let changed = changed.clone();
            menu.connect_selected_notify(move |_| changed());
        }
    }

    pub fn pattern(&self) -> Result<Pattern, &'static str> {
        let number = match self.position.selected() {
            0 => None,
            pos => {
                let parse = |entry: &gtk::Entry| {
                    let text = entry.text();
                    text.bytes()
                        .all(|b| b.is_ascii_digit())
                        .then(|| text.parse::<usize>().ok())
                        .flatten()
                };
                let start = parse(&self.start)
                    .filter(|&n| n <= 999_999_999)
                    .ok_or("Start at must be a whole number from 0 to 999999999.")?;
                let step = parse(&self.step)
                    .filter(|n| (1..=999_999).contains(n))
                    .ok_or("Step must be between 1 and 999999.")?;
                let width = parse(&self.width)
                    .filter(|n| (1..=12).contains(n))
                    .ok_or("Digits must be between 1 and 12.")?;
                Some(Number {
                    start,
                    step,
                    width,
                    position: match pos {
                        1 => Position::Before,
                        2 => Position::After,
                        _ => Position::Instead,
                    },
                    separator: self.separator.text().into(),
                })
            }
        };
        Ok(Pattern {
            find: self.find.text().into(),
            replace: self.replace.text().into(),
            scope: match self.scope.selected() {
                1 => Scope::Stem,
                2 => Scope::Extension,
                _ => Scope::Whole,
            },
            case: match self.case.selected() {
                1 => Case::Lower,
                2 => Case::Upper,
                _ => Case::Keep,
            },
            prefix: self.prefix.text().into(),
            suffix: self.suffix.text().into(),
            number,
        })
    }
}
