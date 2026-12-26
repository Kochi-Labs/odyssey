//! Build the shortcut reference on demand, using GTK's current window bindings.
mod commands;
use gtk::{gdk, gio, glib, prelude::*};

fn label_search(search: &gtk::SearchEntry) {
    if let Some(label) = search.placeholder_text() {
        crate::accessibility::set_label(search.upcast_ref(), &label);
    }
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

pub(crate) fn empty_result(list: &gtk::ListBox, message: &str) {
    let empty = gtk::Label::builder()
        .label(message)
        .accessible_role(gtk::AccessibleRole::Status)
        .wrap(true)
        .build();
    crate::accessibility::set_label(empty.upcast_ref(), message);
    list.set_placeholder(Some(&empty));
}

// The F1 guide shares result navigation and focus semantics with the
// command and tab pickers, but must never run the highlighted command.
fn wire_navigation(
    dialog: &gtk::Dialog,
    search: &gtk::SearchEntry,
    list: &gtk::ListBox,
    scroll: &gtk::ScrolledWindow,
) {
    label_search(search);
    list.add_css_class("od-picker");
    crate::accessibility::picker_results(search, list);
    if let Some(title) = dialog.title() {
        crate::accessibility::set_label(list.upcast_ref(), &title);
    }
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
        #[weak]
        search,
        move |list, row| {
            crate::accessibility::picker_selection(&search, row);
            reveal(list, &adjustment);
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        list,
        #[weak]
        adjustment,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !(modifiers & gtk::accelerator_get_default_mod_mask()).is_empty() {
                return glib::Propagation::Proceed;
            }
            let (step, page) = match key {
                gdk::Key::Down | gdk::Key::KP_Down => (1, false),
                gdk::Key::Up | gdk::Key::KP_Up => (-1, false),
                gdk::Key::Page_Down | gdk::Key::KP_Page_Down => (1, true),
                gdk::Key::Page_Up | gdk::Key::KP_Page_Up => (-1, true),
                _ => return glib::Propagation::Proceed,
            };
            if let Some(selected) = list.selected_row() {
                let mut index = selected.index() + step;
                let mut target = None;
                let mut remaining = adjustment.page_size() as i32 - selected.allocated_height();
                while index >= 0
                    && let Some(row) = list.row_at_index(index)
                {
                    if row.get_visible() {
                        let height = row.allocated_height();
                        if target.is_some() && height > remaining {
                            break;
                        }
                        target = Some(row);
                        if !page || height <= 0 {
                            break;
                        }
                        remaining -= height;
                    }
                    index += step;
                }
                if let Some(target) = target {
                    list.select_row(Some(&target));
                }
            }
            glib::Propagation::Stop
        }
    ));
    search.add_controller(keys);
}

pub(crate) fn wire_picker(
    dialog: &gtk::Dialog,
    search: &gtk::SearchEntry,
    list: &gtk::ListBox,
    scroll: &gtk::ScrolledWindow,
) {
    wire_navigation(dialog, search, list, scroll);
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
}

pub(super) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
    commands::install(app, window);
    let guide = gio::SimpleAction::new("shortcut-guide", None);
    guide.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    window.add_action(&guide);
    app.set_accels_for_action("win.shortcut-guide", &["F1"]);
}

fn accelerator_labels(app: &gtk::Application, action: &str) -> String {
    app.accels_for_action(&format!("win.{action}"))
        .iter()
        .filter_map(|key| gtk::accelerator_parse(key.as_str()))
        .map(|(key, mods)| gtk::accelerator_get_label(key, mods).to_string())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn guide_rows(window: &gtk::ApplicationWindow) -> Vec<(String, String)> {
    let app = window.application().expect("browser window");
    let mut rows = Vec::new();
    for action in window.list_actions() {
        let keys = accelerator_labels(&app, &action);
        if keys.is_empty() {
            continue;
        }
        let name = match action.as_str() {
            "commands" => "Find a command".into(),
            "toggle-places" => "Toggle Places sidebar".into(),
            "open-terminal" => "Open in Terminal".into(),
            "up" => "Up to parent folder".into(),
            "refresh" => "Refresh folder".into(),
            "show-hidden" => "Show hidden files".into(),
            "shortcut-guide" => "Keyboard shortcuts".into(),
            "filter" => "Filter current folder".into(),
            "location" => "Enter folder location".into(),
            "search-tabs" => "Search open tabs and panes".into(),
            "open-folder-other-pane" => "Open folder in other pane".into(),
            other => {
                let mut title = other.replace('-', " ");
                title[..1].make_ascii_uppercase();
                title
            }
        };
        rows.push((name, keys));
    }
    // Numbered actions have targets, so the unparameterized window
    // action above doesn't carry the bindings.
    rows.push(("Jump to tab 1–8".into(), "Alt+1–8".into()));
    rows.push(("Jump to last tab".into(), "Alt+9".into()));
    // These commands are handled by key controllers, outside text editors.
    for (name, keys) in [
        ("Undo file operation (review)", "Ctrl+Z"),
        ("Redo file operation (review)", "Ctrl+Shift+Z"),
        ("Search options in search field", "Alt+Down"),
        ("Copy selected files", "Ctrl+C"),
        ("Cut selected files", "Ctrl+X"),
        ("Paste files", "Ctrl+V"),
        ("Duplicate selected files", "Ctrl+D"),
        ("Select all files", "Ctrl+A"),
        ("Clear filter or selection", "Escape"),
        ("Open file actions", "Shift+F10 / Menu"),
        ("Open selected file or folder", "Enter"),
        ("Move selected files to Trash", "Delete"),
        ("New document", "Ctrl+Alt+N"),
        ("File properties", "Alt+Enter"),
        ("File preview", "Alt+P"),
    ] {
        rows.push((name.into(), keys.into()));
    }
    rows.sort_unstable();
    rows
}

fn show(window: &gtk::ApplicationWindow) {
    let return_to = gtk::prelude::RootExt::focus(window).map(|widget| widget.downgrade());
    let dialog = gtk::Dialog::builder()
        .title("Keyboard Shortcuts")
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(460)
        .default_height(440)
        .build();
    dialog.add_button("Close", gtk::ResponseType::Close);
    let content = dialog.content_area();
    content.set_spacing(8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search commands or keys")
        .build();
    content.append(&search);
    let list = gtk::ListBox::new();
    empty_result(&list, "No matching shortcuts");
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    content.append(&scroll);
    wire_navigation(&dialog, &search, &list, &scroll);
    let mut entries = Vec::new();
    for (name, keys) in guide_rows(window) {
        let row = gtk::ListBoxRow::builder().activatable(false).build();
        let labels = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let command = gtk::Label::builder()
            .label(&name)
            .xalign(0.)
            .hexpand(true)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        labels.append(&command);
        let shortcuts = gtk::Label::new(Some(&keys));
        shortcuts.set_wrap(true);
        shortcuts.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        shortcuts.set_xalign(1.);
        labels.append(&shortcuts);
        row.set_child(Some(&labels));
        let text = format!("{name} {keys}");
        crate::accessibility::set_label(row.upcast_ref(), &text);
        list.append(&row);
        entries.push((row, glib::casefold(text)));
    }
    list.select_row(list.row_at_index(0).as_ref());
    search.connect_changed(move |entry| {
        let query = glib::casefold(entry.text().trim());
        let mut first = None;
        for (row, text) in &entries {
            let visible = query.split_whitespace().all(|word| text.contains(word));
            row.set_visible(visible);
            if visible && first.is_none() {
                first = Some(row);
            }
        }
        list.select_row(first);
    });
    search.connect_stop_search(glib::clone!(
        #[weak]
        dialog,
        move |entry| {
            if entry.text().is_empty() {
                dialog.close();
            } else {
                entry.set_text("");
            }
        }
    ));
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.connect_hide(move |_| {
        if let Some(target) = return_to.as_ref().and_then(|weak| weak.upgrade())
            && target.is_mapped()
        {
            target.grab_focus();
        }
    });
    gtk::prelude::GtkWindowExt::set_focus(&dialog, Some(&search));
    dialog.present();
}

#[cfg(test)]
mod tests;
