//! The search index exists only while the switcher is open. Locations are
//! display strings, never identities: two panes may show the same directory.
use super::{Page, Tab, Tabs};
use crate::places::library;
use gtk::{gdk, gio, glib, prelude::*};
use std::rc::{Rc, Weak};

const TITLE: &str = "Search Open Tabs";

struct Target {
    tab: Weak<Tab>,
    page: Weak<Page>,
    text: glib::GString,
    active_number: Option<usize>,
}

impl Target {
    fn activate(&self, tabs: &Tabs) {
        let (Some(tab), Some(page)) = (self.tab.upgrade(), self.page.upgrade()) else {
            return;
        };
        // Resolve the current notebook position, not the old result number.
        if let Some(index) = tabs.book.page_num(&tab.content) {
            tabs.switch(index);
            tab.focus(&page);
        }
    }
}

fn labels(folder: &gio::File, title: &str) -> (String, String) {
    if folder.is_native() {
        return (title.into(), folder.parse_name().into());
    }
    // The normal title may fall back to the original URI at a remote root.
    // Derive both labels from the public address in that case.
    let location = library::label_for_uri(&folder.uri());
    let name = if let Some(name) = library::title(folder) {
        name.into()
    } else if folder.has_uri_scheme("trash") {
        "Trash".into()
    } else {
        let last = location
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("");
        // A remote filename can contain bytes that GTK cannot display.
        // In that case keep its escaped spelling, including encoded NULs.
        glib::Uri::unescape_bytes(last, Some("/"))
            .ok()
            .and_then(|bytes| {
                std::str::from_utf8(&bytes)
                    .ok()
                    .filter(|text| !text.contains('\0'))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| last.into())
    };
    (name, location)
}

fn populate(tabs: &Tabs, list: &gtk::ListBox) -> Vec<Target> {
    let current = tabs.book.current_page();
    let mut targets = Vec::new();
    for (i, tab) in tabs.pages.borrow().iter().enumerate() {
        let active = tab.active();
        let mut add = |page: &Rc<Page>, side: &str| {
            let selected = current == Some(i as u32) && Rc::ptr_eq(&active, page);
            let marker = if selected { " · Current" } else { "" };
            let tag = format!("Tab {}{side}{marker}", i + 1);
            let (title, location) = page.directory.file().map_or_else(
                || ("Loading…".into(), String::new()),
                |folder| labels(&folder, &page.title.text()),
            );
            let row = gtk::ListBoxRow::new();
            let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
            lines.set_margin_top(6);
            lines.set_margin_bottom(6);
            lines.set_margin_start(10);
            lines.set_margin_end(10);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let label = |text: &str| {
                gtk::Label::builder()
                    .label(text)
                    .single_line_mode(true)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .xalign(0.)
                    .hexpand(true)
                    .build()
            };
            line.append(&label(&title));
            line.append(&gtk::Label::new(Some(&tag)));
            lines.append(&line);
            let detail = label(&location);
            detail.add_css_class("dim-label");
            lines.append(&detail);
            row.set_child(Some(&lines));
            list.append(&row);
            if selected {
                list.select_row(Some(&row));
            }
            targets.push(Target {
                tab: Rc::downgrade(tab),
                page: Rc::downgrade(page),
                active_number: Rc::ptr_eq(page, &active).then_some(i + 1),
                text: glib::casefold(format!("{tag} {title} {location}")),
            });
        };
        if let Some([left, right]) = tab.split_pages() {
            add(&left, " · Left pane");
            add(&right, " · Right pane");
        } else {
            add(&active, "");
        }
    }
    targets
}

// Keyboard selection keeps text focus in the entry, so GTK won't scroll the
// list for us. Recheck the selected row when filtering changes its allocation.
fn reveal(list: &gtk::ListBox, adjustment: &gtk::Adjustment) {
    if let Some(row) = list.selected_row()
        && let Some(bounds) = row.compute_bounds(list)
    {
        adjustment.clamp_page(bounds.y().into(), (bounds.y() + bounds.height()).into());
    }
}

pub(super) fn show(tabs: &Rc<Tabs>, window: &gtk::ApplicationWindow) {
    if let Some(open) = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
        .find(|d| {
            d.transient_for().as_ref() == Some(window.upcast_ref())
                && d.title().as_deref() == Some(TITLE)
        })
    {
        open.present();
        return;
    }
    let dialog = gtk::Dialog::builder()
        .title(TITLE)
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(520)
        .default_height(400)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Switch", gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search by folder, path or tab number")
        .build();
    content.append(&search);
    let list = gtk::ListBox::new();
    list.set_placeholder(Some(&gtk::Label::new(Some("No matching tabs"))));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .build();
    content.append(&scroll);
    let adjustment = scroll.vadjustment();
    adjustment.connect_changed(glib::clone!(
        #[weak]
        list,
        move |adj| reveal(&list, adj)
    ));
    // A numeric query may change only the selection, not the list height.
    list.connect_row_selected(glib::clone!(
        #[weak]
        adjustment,
        move |list, _| reveal(list, &adjustment)
    ));
    let targets = Rc::new(populate(tabs, &list));
    let initial = list.selected_row().map(|row| row.index());
    search.connect_changed(glib::clone!(
        #[weak]
        list,
        #[weak]
        dialog,
        #[strong]
        targets,
        move |entry| {
            let query = glib::casefold(entry.text().trim());
            // A bare tab number takes precedence over digits inside paths.
            let number = query.parse::<usize>().ok();
            let mut first = None;
            for (index, target) in targets.iter().enumerate() {
                let Some(row) = list.row_at_index(index as i32) else {
                    break;
                };
                let exact = number.is_some() && target.active_number == number;
                let visible = exact || target.text.contains(query.as_str());
                row.set_visible(visible);
                if visible
                    && (exact
                        || first.is_none()
                        || query.is_empty() && initial == Some(row.index()))
                {
                    first = Some(row);
                }
            }
            list.select_row(first.as_ref());
            dialog.set_response_sensitive(gtk::ResponseType::Accept, first.is_some());
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        list,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            let step = match key {
                gdk::Key::Down | gdk::Key::KP_Down => 1,
                gdk::Key::Up | gdk::Key::KP_Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            if let Some(selected) = list.selected_row() {
                let mut index = selected.index() + step;
                while index >= 0
                    && let Some(row) = list.row_at_index(index)
                {
                    if row.get_visible() {
                        list.select_row(Some(&row));
                        break;
                    }
                    index += step;
                }
            }
            glib::Propagation::Stop
        }
    ));
    search.add_controller(keys);
    search.connect_activate(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.response(gtk::ResponseType::Accept)
    ));
    search.connect_stop_search(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.response(gtk::ResponseType::Cancel)
    ));
    list.connect_row_activated(glib::clone!(
        #[weak]
        dialog,
        move |list, row| {
            list.select_row(Some(row));
            dialog.response(gtk::ResponseType::Accept);
        }
    ));
    let tabs = Rc::downgrade(tabs);
    dialog.connect_response(glib::clone!(
        #[weak]
        list,
        move |dialog, response| {
            if response == gtk::ResponseType::Accept {
                let Some(row) = list.selected_row().filter(|row| row.get_visible()) else {
                    return;
                };
                let target = &targets[row.index() as usize];
                dialog.close();
                if let Some(tabs) = tabs.upgrade() {
                    target.activate(&tabs);
                }
            } else {
                dialog.close();
            }
        }
    ));
    gtk::prelude::GtkWindowExt::set_focus(&dialog, Some(&search));
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names_keep_unrepresentable_bytes_escaped() {
        for (encoded, expected) in [("%FF", "%FF"), ("a%00b", "a%00b"), ("a%20b", "a b")] {
            let uri = format!("odyssey-private://offline.invalid/{encoded}");
            assert_eq!(labels(&gio::File::for_uri(&uri), &uri).0, expected);
        }
    }

    #[test]
    fn remote_titles_and_locations_hide_private_uri_fields() {
        let uri = "odyssey-private://fake-user:fake-secret@offline.invalid/report?key=fake-key#fake-fragment";
        let (title, location) = labels(&gio::File::for_uri(uri), uri);
        assert_eq!(title, "report");
        assert_eq!(location, "odyssey-private://offline.invalid/report");
    }
}
