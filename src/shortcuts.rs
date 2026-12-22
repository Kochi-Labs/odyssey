//! Build the shortcut reference on demand, using GTK's current window bindings.
use gtk::{gio, glib, prelude::*};

pub(super) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
    let guide = gio::SimpleAction::new("shortcut-guide", None);
    guide.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    window.add_action(&guide);
    app.set_accels_for_action("win.shortcut-guide", &["F1"]);
}

fn guide_rows(window: &gtk::ApplicationWindow) -> Vec<(String, String)> {
    let app = window.application().expect("browser window");
    let mut rows = Vec::new();
    for action in window.list_actions() {
        let keys = app.accels_for_action(&format!("win.{action}"));
        if keys.is_empty() {
            continue;
        }
        let keys = keys
            .iter()
            .filter_map(|key| {
                let (key, mods) = gtk::accelerator_parse(key.as_str())?;
                Some(gtk::accelerator_get_label(key, mods).to_string())
            })
            .collect::<Vec<_>>()
            .join(" / ");
        let name = match action.as_str() {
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
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    let empty = gtk::Label::new(Some("No matching shortcuts"));
    list.set_placeholder(Some(&empty));
    let mut entries = Vec::new();
    for (name, keys) in guide_rows(window) {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .build();
        let labels = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let command = gtk::Label::builder()
            .label(&name)
            .xalign(0.)
            .hexpand(true)
            .wrap(true)
            .build();
        labels.append(&command);
        labels.append(&gtk::Label::new(Some(&keys)));
        row.set_child(Some(&labels));
        list.append(&row);
        entries.push((row, format!("{name} {keys}").to_lowercase()));
    }
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build(),
    );
    search.connect_changed(move |entry| {
        let query = entry.text().trim().to_lowercase();
        for (row, text) in &entries {
            row.set_visible(text.contains(&query));
        }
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
