//! One configuration drives the chooser, header, recycled rows and GIO fields.
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};

use super::{GUTTER, ROW_INSET, SortKey, View};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Size,
    Modified,
    Type,
    Deleted,
    Original,
}

pub(super) const FIELDS: [Field; 5] = [
    Field::Size,
    Field::Modified,
    Field::Type,
    Field::Deleted,
    Field::Original,
];

impl Field {
    pub fn title(self) -> &'static str {
        // The locale is set at startup. Avoid a gettext lookup per recycled cell.
        static TITLES: std::sync::LazyLock<[glib::GString; FIELDS.len()]> =
            std::sync::LazyLock::new(|| {
                [
                    tr("Size"),
                    tr("Modified"),
                    tr("Type"),
                    tr("Date Deleted"),
                    tr("Original Location"),
                ]
            });
        &TITLES[self as usize]
    }

    pub fn key(self) -> Option<SortKey> {
        match self {
            Self::Size => Some(SortKey::Size),
            Self::Modified => Some(SortKey::Modified),
            Self::Deleted => Some(SortKey::Deleted),
            _ => None,
        }
    }

    pub fn allowed(self, trash: bool) -> bool {
        trash || !matches!(self, Self::Deleted | Self::Original)
    }

    pub fn default_width(self) -> i32 {
        match self {
            Self::Size => 76,
            Self::Type | Self::Modified => 128,
            Self::Deleted => 150,
            Self::Original => 190,
        }
    }

    pub fn format(self, info: &gio::FileInfo) -> (Option<glib::GString>, String) {
        static UNAVAILABLE: std::sync::LazyLock<glib::GString> =
            std::sync::LazyLock::new(|| tr("unavailable"));
        let tooltip = |text: Option<&str>| {
            format!("{} {}", self.title(), text.unwrap_or_else(|| &UNAVAILABLE))
        };
        let value = match self {
            Self::Size => super::file_size(info),
            Self::Type if info.file_type() == gio::FileType::Directory => Some(tr("Folder")),
            Self::Type => info
                .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
                .map(|ty| gio::content_type_get_description(&ty)),
            Self::Modified => {
                let local = info
                    .modification_date_time()
                    .and_then(|d| d.to_local().ok());
                let date = |pattern: &str| local.as_ref()?.format(pattern).ok();
                return (date("%b %-d, %Y"), tooltip(date("%c").as_deref()));
            }
            Self::Deleted => info
                .deletion_date()
                .and_then(|d| d.to_local().ok())
                .and_then(|d| d.format("%b %-d, %Y %H:%M").ok()),
            Self::Original => crate::trash::original_path(info)
                .and_then(|path| path.parent().map(glib::filename_display_name)),
        };
        let tooltip = tooltip(value.as_deref());
        (value, tooltip)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Widths(pub [i32; FIELDS.len()]);

impl Widths {
    pub const NONE: Self = Self([0; FIELDS.len()]);
    pub fn defaults(trash: bool) -> Self {
        Self(FIELDS.map(|field| {
            if matches!(
                (field, trash),
                (Field::Size | Field::Modified, false) | (Field::Deleted | Field::Original, true)
            ) {
                field.default_width()
            } else {
                0
            }
        }))
    }

    // Convert the available space to ordinary text units before fitting.
    // Keep the user's widths unchanged when hiding a column for larger text.
    pub fn fit_for_text(self, width: i32, icon: i32, digit: i32) -> Self {
        const BASE: i32 = 10;
        if width == 0 || digit <= BASE {
            return self.fit(width, icon);
        }
        let fixed = 2 * ROW_INSET + icon + GUTTER;
        let available = (width - fixed).max(0) * BASE / digit + fixed;
        let fitted = self.fit(available, icon);
        Self(fitted.0.map(|value| value * digit / BASE))
    }

    // Reserve room for a filename and extension. Keep details in display
    // order while they fit, shrinking wider preferences proportionally.
    pub fn fit(self, width: i32, icon: i32) -> Self {
        const NAME_SPACE: i32 = 208;
        if width == 0 {
            return self;
        }
        let mut fitted = Self::NONE;
        let mut budget = width - 2 * ROW_INSET - icon - GUTTER - NAME_SPACE;
        let mut extra = 0;
        for field in FIELDS {
            let index = field as usize;
            let requested = self.0[index];
            let minimum = requested.min(match field {
                Field::Size => 60,
                Field::Modified | Field::Type => 96,
                Field::Deleted => 128,
                Field::Original => 112,
            });
            if minimum > 0 && budget >= GUTTER + minimum {
                budget -= GUTTER + minimum;
                fitted.0[index] = minimum;
                extra += requested - minimum;
            }
        }
        if extra > 0 {
            for (w, requested) in fitted.0.iter_mut().zip(self.0) {
                if *w > 0 {
                    *w += (requested - *w) * budget.min(extra) / extra;
                }
            }
        }
        fitted
    }

    pub fn visible(self, field: Field) -> bool {
        self.0[field as usize] > 0
    }

    pub fn attributes(self, trash: bool) -> String {
        // The themed icon always needs the fast content type, even if the
        // optional text description is hidden.
        let mut attributes = String::from("standard::type,standard::fast-content-type");
        for (field, suffix) in [
            (Field::Size, ",standard::size"),
            (Field::Modified, ",time::modified"),
            (Field::Deleted, ",trash::deletion-date"),
            (Field::Original, ",trash::orig-path"),
        ] {
            if field.allowed(trash) && self.visible(field) {
                attributes.push_str(suffix);
            }
        }
        attributes
    }
}

pub(super) fn choose(view: &Rc<View>, parent: &gtk::Window, trash: bool, widths: Widths) {
    let dialog = gtk::Dialog::builder()
        .title(tr("Details Columns"))
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&tr("Apply"), gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    let description = gtk::Label::new(Some(&tr(
        "Name uses the remaining space. Widths are in pixels.",
    )));
    description.set_wrap(true);
    content.append(&description);
    let mut choices = Vec::new();
    for field in FIELDS.into_iter().filter(|field| field.allowed(trash)) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let check = gtk::CheckButton::with_label(field.title());
        check.set_active(widths.visible(field));
        check.set_hexpand(true);
        let spin = gtk::SpinButton::with_range(60., 480., 4.);
        let width = if widths.visible(field) {
            widths.0[field as usize]
        } else {
            field.default_width()
        };
        spin.set_value(f64::from(width));
        let label = gtk::Label::with_mnemonic(&tr("_Width"));
        label.set_mnemonic_widget(Some(&spin));
        spin.set_tooltip_text(Some(
            &tr("{field} width in pixels").replace("{field}", field.title()),
        ));
        check
            .bind_property("active", &spin, "sensitive")
            .sync_create()
            .build();
        row.append(&check);
        row.append(&label);
        row.append(&spin);
        content.append(&row);
        choices.push((field, check, spin));
    }
    let view = view.clone();
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Accept {
            let mut next = Widths::NONE;
            for (field, check, spin) in &choices {
                spin.update();
                if check.is_active() {
                    next.0[*field as usize] = spin.value_as_int();
                }
            }
            view.set_widths(trash, next);
        }
        dialog.close();
    });
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_panes_keep_names_readable_before_showing_more_details() {
        let normal = Widths::defaults(false);
        assert_eq!(normal.fit(260, 20), Widths::NONE);
        assert_eq!(normal.fit(432, 20), Widths([76, 0, 0, 0, 0]));
        assert_eq!(normal.fit(512, 20), normal);
        assert_eq!(normal.fit_for_text(512, 20, 8), normal);
        assert_eq!(normal.fit_for_text(680, 20, 20), Widths([152, 0, 0, 0, 0]));
        assert_eq!(
            normal.fit_for_text(1200, 20, 20),
            Widths([152, 256, 0, 0, 0])
        );
        let custom = Widths([0, 140, 100, 0, 0]);
        let reviewed = Widths([0, 128, 100, 0, 0]).fit_for_text(545, 20, 11);
        assert!(reviewed.visible(Field::Type) && reviewed.visible(Field::Modified));
        assert_eq!(custom.fit(432, 20), Widths([0, 140, 0, 0, 0]));
        assert_eq!(custom.fit(680, 20), custom);
    }

    #[test]
    fn queries_follow_visible_columns_and_keep_trash_attributes_local_to_trash() {
        let narrow = Widths::defaults(false).fit(260, 20);
        assert!(narrow.0.iter().sum::<i32>() <= 96);
        for trash in [false, true] {
            let minimal = Widths::NONE.attributes(trash);
            assert!(
                !minimal.contains("size")
                    && !minimal.contains("modified")
                    && !minimal.contains("trash::")
            );
        }
        let all = Widths([160; 5]);
        assert!(!all.attributes(false).contains("trash::"));
        let fields = all.attributes(true);
        assert!(fields.contains("trash::orig-path") && fields.contains("trash::deletion-date"));
        assert!(
            !Widths::defaults(true)
                .attributes(true)
                .contains("time::modified")
        );
    }

    #[test]
    fn translated_column_titles_leave_original_folders_unchanged() {
        crate::i18n::tests::with_catalog("de", || {
            let info = gio::FileInfo::new();
            info.set_attribute_byte_string("trash::orig-path", "/Home/Downloads/report");
            let (value, tooltip) = Field::Original.format(&info);
            assert_eq!(value.as_deref(), Some("/Home/Downloads"));
            assert_eq!(tooltip, "Ursprünglicher Ort /Home/Downloads");
        });
    }

    #[test]
    fn modified_label_and_tooltip_show_short_and_full_local_time() {
        let info = gio::FileInfo::new();
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED, 1_700_000_123);
        let local = glib::DateTime::from_unix_local(1_700_000_123).unwrap();
        let (label, tooltip) = Field::Modified.format(&info);
        assert_eq!(label.unwrap(), local.format("%b %-d, %Y").unwrap());
        assert_eq!(tooltip, format!("Modified {}", local.format("%c").unwrap()));
    }

    #[test]
    fn missing_metadata_and_duplicate_original_names() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        for field in FIELDS {
            assert_eq!(
                field.format(&info),
                (None, format!("{} unavailable", field.title()))
            );
        }
        for location in ["/first", "/second"] {
            info.set_attribute_byte_string("trash::orig-path", &format!("{location}/file.txt"));
            let (label, tooltip) = Field::Original.format(&info);
            assert_eq!(label.as_deref(), Some(location));
            assert_eq!(tooltip, format!("Original Location {location}"));
        }
        info.set_attribute_string("trash::deletion-date", "2026-01-01T12:00:00");
        assert!(Field::Deleted.format(&info).0.is_some());
    }
}
