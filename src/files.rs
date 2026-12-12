mod view;
pub(super) use view::View;
#[cfg(test)]
pub(crate) use view::verify_display;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gtk::{gio, glib, prelude::*};

use crate::{
    Directory,
    scan::{SortKey, SortOrder},
};

const GUTTER: i32 = 12;
const SIZE_WIDTH: i32 = 76;
const MODIFIED_WIDTH: i32 = 128;
const DETAILS: &str = "standard::type,standard::size,standard::fast-content-type,time::modified";

struct Columns {
    row: gtk::Box,
    icon: gtk::Image,
    name: gtk::Label,
    size: gtk::Label,
    modified: gtk::Label,
}

impl Columns {
    fn new() -> Self {
        let row = gtk::Box::builder()
            .spacing(GUTTER)
            .margin_start(16)
            .margin_end(16)
            .build();
        let name = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let detail = |width| {
            gtk::Label::builder()
                .xalign(0.0)
                .single_line_mode(true)
                .width_request(width)
                .max_width_chars(1)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build()
        };
        let size = detail(SIZE_WIDTH);
        let modified = detail(MODIFIED_WIDTH);
        let icon = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .css_classes(["odyssey-file-icon"])
            .build();
        row.append(&icon);
        row.append(&name);
        row.append(&size);
        row.append(&modified);
        Self {
            row,
            icon,
            name,
            size,
            modified,
        }
    }

    fn apply_layout(&self, layout: view::Layout) {
        let margin = if layout.compact { 2 } else { 7 };
        self.row.set_margin_top(margin);
        self.row.set_margin_bottom(margin);
        self.icon.set_pixel_size(layout.icon_size());
        self.size.set_visible(!layout.compact);
        self.modified.set_visible(!layout.compact);
    }

    fn bind_details(&self, info: &gio::FileInfo) {
        let icon = &self.icon;
        if info.file_type() == gio::FileType::Directory {
            icon.set_icon_name(Some("folder-symbolic"));
            icon.add_css_class("odyssey-folder-icon");
        } else {
            icon.remove_css_class("odyssey-folder-icon");
            if let Some(content_type) =
                info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            {
                icon.set_from_gicon(&gio::content_type_get_symbolic_icon(&content_type));
            } else {
                icon.set_icon_name(Some("text-x-generic-symbolic"));
            }
        }

        let size = file_size(info);
        self.size.set_label(size.as_deref().unwrap_or("—"));
        self.size.set_tooltip_text(Some(&size.map_or_else(
            || "Size unavailable".into(),
            |value| format!("Size {value}"),
        )));

        let modified = info
            .modification_date_time()
            .and_then(|d| d.to_local().ok());
        let date = modified.as_ref().and_then(|d| d.format("%b %-d, %Y").ok());
        let date_time = modified.and_then(|d| d.format("%c").ok());
        self.modified.set_label(date.as_deref().unwrap_or("—"));
        self.modified.set_tooltip_text(Some(&date_time.map_or_else(
            || "Modification date unavailable".into(),
            |value| format!("Modified {value}"),
        )));
    }
}

fn file_size(info: &gio::FileInfo) -> Option<glib::GString> {
    if info.file_type() != gio::FileType::Regular
        || !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
    {
        return None;
    }
    u64::try_from(info.size()).ok().map(glib::format_size)
}

const HEADINGS: [(SortKey, &str, i32); 3] = [
    (SortKey::Name, "Name", -1),
    (SortKey::Size, "Size", SIZE_WIDTH),
    (SortKey::Modified, "Modified", MODIFIED_WIDTH),
];

// This GTK 4.0 function is exposed by gtk4-rs only with its GTK 4.10
// Accessible interface bindings. Keep the existing runtime minimum.
fn set_sort_accessibility(button: &gtk::Button, name: &str, direction: gtk::AccessibleSort) {
    use glib::translate::IntoGlib;
    unsafe extern "C" {
        fn gtk_accessible_update_property(
            widget: *mut gtk::ffi::GtkAccessible,
            first: gtk::ffi::GtkAccessibleProperty,
            ...
        );
    }
    let name = glib::GString::from(name);
    // SAFETY: GtkButton implements GtkAccessible. Each property is followed
    // by its expected C type (NUL-terminated string or enum), then -1.
    unsafe {
        gtk_accessible_update_property(
            button.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
            name.as_ptr(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_SORT,
            direction.into_glib(),
            -1i32,
        );
    }
}

fn show_sort_order(row: &gtk::Box, order: SortOrder) {
    let children = std::iter::successors(row.first_child(), |child| child.next_sibling());
    for ((key, title, _), child) in HEADINGS.into_iter().zip(children) {
        let button = child.downcast::<gtk::Button>().expect("sort button");
        let label = button
            .child()
            .and_downcast::<gtk::Label>()
            .expect("header label");
        if key == order.key {
            let (arrow, direction, sort) = if order.descending {
                ("↓", "descending", gtk::AccessibleSort::Descending)
            } else {
                ("↑", "ascending", gtk::AccessibleSort::Ascending)
            };
            label.set_label(&format!("{title} {arrow}"));
            set_sort_accessibility(&button, &format!("{title}, {direction}"), sort);
        } else {
            label.set_label(title);
            set_sort_accessibility(&button, title, gtk::AccessibleSort::None);
        }
    }
}

fn column_headings(directory: &Directory) -> (gtk::Box, gtk::Label) {
    let mut name = None;
    let row = gtk::Box::builder()
        .spacing(GUTTER)
        .margin_start(16)
        .margin_end(16)
        .height_request(30)
        .css_classes(["odyssey-file-headings"])
        .build();
    for (key, title, width) in HEADINGS {
        let label = gtk::Label::builder().label(title).xalign(0.0).build();
        if key == SortKey::Name {
            name = Some(label.clone());
        }
        let button = gtk::Button::builder()
            .child(&label)
            .hexpand(key == SortKey::Name)
            .width_request(width)
            .has_frame(false)
            .build();
        button.connect_clicked(glib::clone!(
            #[weak]
            directory,
            #[weak]
            row,
            move |_| show_sort_order(&row, directory.sort_by(key))
        ));
        row.append(&button);
    }
    show_sort_order(&row, directory.sort_order());
    (row, name.expect("name heading"))
}

#[derive(Default)]
struct RowQuery {
    request: RefCell<Option<gio::Cancellable>>,
    loaded: Cell<bool>,
}

impl RowQuery {
    fn cancel(&self) {
        if let Some(previous) = self.request.take() {
            previous.cancel();
        }
    }

    fn load(self: &Rc<Self>, item: &gtk::ListItem, columns: &Rc<Columns>) {
        if !columns.row.is_mapped() || self.loaded.get() || self.request.borrow().is_some() {
            return;
        }
        let Some(info) = item.item().and_downcast::<gio::FileInfo>() else {
            return;
        };
        let Some(file) = info
            .attribute_object("standard::file")
            .and_downcast::<gio::File>()
        else {
            return;
        };
        let request = gio::Cancellable::new();
        self.request.replace(Some(request.clone()));
        let state = self.clone();
        // The stored name is an opaque key. Show the original location for
        // visible Trash rows so identical display names can be distinguished.
        let in_trash = file.has_uri_scheme("trash");
        let (attributes, flags) = if in_trash {
            (
                "standard::type,standard::size,standard::fast-content-type,time::modified,trash::orig-path",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            )
        } else {
            (DETAILS, gio::FileQueryInfoFlags::NONE)
        };
        file.query_info_async(
            attributes,
            flags,
            glib::Priority::DEFAULT,
            Some(&request),
            glib::clone!(
                #[weak]
                columns,
                #[strong]
                request,
                move |result| {
                    if request.is_cancelled() {
                        return;
                    }
                    state.request.take();
                    if let Ok(details) = result {
                        state.loaded.set(true);
                        columns.bind_details(&details);
                        if in_trash && let Some(path) = crate::trash::original_path(&details) {
                            columns
                                .name
                                .set_tooltip_text(Some(&glib::filename_display_name(path)));
                        }
                    }
                }
            ),
        );
    }
}

pub(super) fn entry_rows(view: &Rc<View>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let view = view.clone();
    factory.connect_setup(move |_, item| {
        let columns = Rc::new(Columns::new());
        view.track(&columns);
        columns.row.add_css_class("odyssey-file-row");
        columns.name.add_css_class("odyssey-file-name");
        columns.size.add_css_class("odyssey-file-detail");
        columns.modified.add_css_class("odyssey-file-detail");
        item.set_child(Some(&columns.row));
        let query = Rc::new(RowQuery::default());
        columns.row.connect_map(glib::clone!(
            #[weak]
            item,
            #[weak]
            columns,
            #[strong]
            query,
            move |_| query.load(&item, &columns)
        ));
        columns.row.connect_unmap(glib::clone!(
            #[strong]
            query,
            move |_| query.cancel()
        ));
        item.connect_item_notify(move |item| {
            query.cancel();
            query.loaded.set(false);
            let Some(info) = item.item().and_downcast::<gio::FileInfo>() else {
                columns.row.set_visible(false);
                return;
            };

            columns.row.set_visible(true);
            let name = info.display_name();
            columns.name.set_label(&name);
            columns.name.set_tooltip_text(Some(&name));
            columns.bind_details(&info);

            query.load(item, &columns);
        });
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_require_a_regular_file_and_known_metadata() {
        let file = gio::FileInfo::new();
        file.set_file_type(gio::FileType::Regular);
        assert!(file_size(&file).is_none());
        file.set_size(0);
        assert_eq!(file_size(&file), Some(glib::format_size(0)));
        file.set_file_type(gio::FileType::Directory);
        assert!(file_size(&file).is_none());
    }
}
