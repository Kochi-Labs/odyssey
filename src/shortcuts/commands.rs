//! Instantiate command rows only on demand. Treat window actions as the
//! source of availability, including the active pane and its current view.
use crate::i18n::{context, mark, tr};
use gtk::{gio, glib, prelude::*};

pub(super) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
    let action = gio::SimpleAction::new("commands", None);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    window.add_action(&action);
    app.set_accels_for_action("win.commands", &["<Control><Shift>p"]);
}

// Explicitly opt commands in. Enter must never start a destructive operation.
const COMMANDS: &[(&str, &str)] = &[
    ("location", mark("Enter folder location")),
    ("filter", mark("Filter current folder")),
    ("search-subfolders", mark("Search subfolders")),
    ("search-tabs", mark("Search open tabs and panes")),
    ("show-hidden", mark("Toggle hidden files")),
    ("toggle-places", mark("Toggle Places sidebar")),
    ("folder-tree", mark("Folder Tree")),
    ("plugins", mark("Plugins…")),
    ("open-terminal", mark("Open in Terminal")),
    #[cfg(feature = "terminal-panel")]
    ("terminal-panel", mark("Terminal Panel")),
    ("new-tab", mark("New tab")),
    ("next-tab", mark("Next tab")),
    ("previous-tab", mark("Previous tab")),
    ("reopen-tab", mark("Reopen closed tab")),
    ("new-window", mark("New window")),
    ("split-view", mark("Toggle split view")),
    ("compare-folders", mark("Compare Folders…")),
    ("sync-folders", mark("Synchronize Folders…")),
    ("column-view", mark("Toggle column view")),
    ("switch-pane", mark("Switch to other pane")),
    ("refresh", mark("Refresh folder")),
    ("back", mark("Go back")),
    ("forward", mark("Go forward")),
    ("up", mark("Go to parent folder")),
    ("recent-files", mark("Recent files")),
    ("starred-files", mark("Starred files")),
    ("new-folder", mark("New folder…")),
    ("select-pattern", mark("Select by pattern…")),
    ("invert-selection", mark("Invert selection")),
    ("find-duplicates", mark("Find identical files…")),
    ("operations", mark("File operations and transfer recovery")),
    ("columns", mark("Details columns…")),
    ("thumbnails", mark("Toggle local image thumbnails")),
    ("zoom-in", mark("Zoom in")),
    ("zoom-out", mark("Zoom out")),
    ("zoom-reset", mark("Reset zoom")),
    ("appearance", mark("Appearance…")),
    ("icon-layout", mark("Icon Layout…")),
    ("customize-toolbar", mark("Customize Toolbar…")),
    ("customize-sidebar", mark("Customize Sidebar…")),
    ("desktop-integration", mark("Desktop Integration…")),
    ("shortcut-guide", mark("Keyboard shortcuts")),
    ("support", mark("About Odyssey and support")),
];

struct Entry {
    action: gio::Action,
    value: Option<glib::Variant>,
    text: glib::GString,
}

fn show(window: &gtk::ApplicationWindow) {
    let Some(app) = window.application() else {
        return;
    };
    let dialog = gtk::Dialog::builder()
        .title(tr("Find a Command"))
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(510)
        .default_height(440)
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&context("command", "Run"), gtk::ResponseType::Accept);
    let area = dialog.content_area();
    area.set_margin_start(12);
    area.set_margin_end(12);
    area.set_margin_top(12);
    area.set_margin_bottom(12);
    area.set_spacing(8);
    let search = gtk::SearchEntry::builder()
        .placeholder_text(tr("Search commands and shortcuts"))
        .build();
    area.append(&search);
    let list = gtk::ListBox::new();
    list.set_placeholder(Some(&gtk::Label::new(Some(&tr("No matching commands")))));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    area.append(&scroll);
    super::wire_picker(&dialog, &search, &list, &scroll);
    let mut commands = Vec::new();
    let mut add = |id: &str, title: &str, value: Option<glib::Variant>| {
        let Some(action) = window.lookup_action(id).filter(|a| a.is_enabled()) else {
            return;
        };
        if action.parameter_type().as_deref() != value.as_ref().map(|v| v.type_()) {
            return;
        }
        let key = super::accelerator_labels(&app, id);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(10);
        line.set_margin_end(10);
        line.append(
            &gtk::Label::builder()
                .label(title)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .xalign(0.)
                .hexpand(true)
                .build(),
        );
        let key_label = gtk::Label::new(Some(&key));
        key_label.set_wrap(true);
        key_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        key_label.set_xalign(1.);
        key_label.add_css_class("dim-label");
        line.append(&key_label);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        let name = format!("{title} {key}");
        crate::accessibility::set_label(row.upcast_ref(), name.trim_end());
        list.append(&row);
        commands.push(Entry {
            action,
            value,
            text: glib::casefold(format!("{title} {id} {key}")),
        });
    };
    for &(id, title) in COMMANDS {
        add(id, &tr(title), None);
    }
    for (key, title) in crate::files::view_modes() {
        add("view", &format!("View as {title}"), Some(key.to_variant()));
    }
    list.select_row(list.row_at_index(0).as_ref());
    let commands = std::rc::Rc::new(commands);
    search.connect_changed(glib::clone!(
        #[weak]
        list,
        #[weak]
        dialog,
        #[strong]
        commands,
        move |input| {
            let query = glib::casefold(input.text());
            let mut first = None;
            for (i, cmd) in commands.iter().enumerate() {
                let Some(row) = list.row_at_index(i as i32) else {
                    continue;
                };
                let visible = query.split_whitespace().all(|word| cmd.text.contains(word));
                row.set_visible(visible);
                if visible && first.is_none() {
                    first = Some(row);
                }
            }
            list.select_row(first.as_ref());
            dialog.set_response_sensitive(gtk::ResponseType::Accept, first.is_some());
        }
    ));
    // End the search entry's input session before another command opens
    // a window. Wayland can deliver text input events during the handoff.
    dialog.connect_close_request(|dialog| {
        gtk::prelude::GtkWindowExt::set_focus(dialog, gtk::Widget::NONE);
        glib::Propagation::Proceed
    });
    dialog.connect_response(glib::clone!(
        #[weak]
        window,
        #[weak]
        list,
        move |dialog, response| {
            if response != gtk::ResponseType::Accept {
                dialog.close();
                return;
            }
            let Some(row) = list.selected_row().filter(|r| r.get_visible()) else {
                return;
            };
            let cmd = &commands[row.index() as usize];
            dialog.close();
            // The pane may have changed, e.g. after a mount disappears.
            if cmd.action.is_enabled()
                && window.lookup_action(&cmd.action.name()).as_ref() == Some(&cmd.action)
            {
                cmd.action.activate(cmd.value.as_ref());
            }
        }
    ));
    gtk::prelude::GtkWindowExt::set_focus(&dialog, Some(&search));
    dialog.present();
}
