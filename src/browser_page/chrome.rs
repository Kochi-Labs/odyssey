//! Window controls and file actions shared by single and multi-pane toolbars.
use super::{PageSetup, tool_button};
use gtk::{gio, glib, prelude::*};

pub(super) fn handle(child: &gtk::Box) -> gtk::WindowHandle {
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(child));
    handle.set_hexpand(true);
    handle
}

fn traffic_lights(window: &gtk::ApplicationWindow) -> gtk::Box {
    let group = gtk::Box::builder()
        .spacing(2)
        .valign(gtk::Align::Center)
        .css_classes(["od-window-buttons"])
        .build();
    for (title, style, mark) in [
        ("Close window", "close", "×"),
        ("Minimize window", "minimize", "−"),
        ("Maximize or restore window", "maximize", "+"),
    ] {
        let button = super::named_button::<gtk::Button>(title);
        button.set_tooltip_text(Some(title));
        button.set_css_classes(&["flat", "od-window-control", style]);
        let dot = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .label(mark)
            .css_classes(["od-dot"])
            .build();
        button.set_child(Some(&dot));
        button.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| match style {
                "close" => window.close(),
                "minimize" => window.minimize(),
                _ if window.is_maximized() => window.unmaximize(),
                _ => window.maximize(),
            }
        ));
        group.append(&button);
    }
    group
}

pub(super) fn install_controls(
    window: &gtk::ApplicationWindow,
    sidebar: &gtk::Box,
    places: &gtk::ToggleButton,
    controls: &gtk::Box,
) {
    let rail = gtk::Box::builder().css_classes(["od-rail-header"]).build();
    let lights = traffic_lights(window);
    lights.set_hexpand(true);
    lights.set_halign(gtk::Align::Start);
    rail.append(&lights);
    let collapse: gtk::Button = tool_button("Hide sidebar (F9)", "finder-sidebar");
    collapse.set_hexpand(true);
    collapse.set_halign(gtk::Align::End);
    collapse.set_action_name(Some("win.toggle-places"));
    rail.append(&collapse);
    sidebar.set_hexpand(false);
    sidebar.prepend(&handle(&rail));

    // Split panes share a single visible toolbar and don't normally have a rail.
    let compact = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    compact.append(places);
    // A split pane's sidebar may outlive its turn as the active toolbar.
    // Do not expose a second set of window controls on the inactive rail.
    controls.connect_map(glib::clone!(
        #[weak]
        lights,
        move |_| lights.set_visible(true)
    ));
    controls.connect_unmap(glib::clone!(
        #[weak]
        lights,
        move |_| lights.set_visible(false)
    ));
    // Reuse the same accessible buttons when the sidebar is collapsed.
    places.connect_toggled(glib::clone!(
        #[weak]
        rail,
        #[weak]
        compact,
        #[weak]
        lights,
        move |places| {
            let (from, to) = if places.is_active() {
                (&compact, &rail)
            } else {
                (&rail, &compact)
            };
            if lights.parent().as_ref() == Some(from.upcast_ref()) {
                from.remove(&lights);
                lights.set_hexpand(places.is_active());
                to.prepend(&lights);
            }
        }
    ));
    places
        .bind_property("active", &compact, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    controls.append(&compact);
}

impl PageSetup<'_> {
    pub(super) fn file_actions(&self, buttons: &gtk::Box) {
        let create: gtk::Button = tool_button("New folder (Ctrl+Shift+N)", "finder-new-folder");
        create.set_action_name(Some("win.new-folder"));
        buttons.append(&create);

        let share = crate::icon_menu("Share", "finder-share", "document-send-symbolic");
        let tags = crate::icon_menu("Tags", "finder-tags", "tag-symbolic");
        let copy = gio::SimpleAction::new("copy-location", None);
        let star = gio::SimpleAction::new("star-selection", None);
        self.actions.add_action(&copy);
        self.actions.add_action(&star);
        let directory = &self.directory;
        let selection = &self.selection;
        let target = glib::clone!(
            #[weak]
            directory,
            #[weak]
            selection,
            #[upgrade_or]
            None,
            move || {
                if !directory.is_local() {
                    return None;
                }
                let selected = selection.selection();
                match selected.size() {
                    0 => directory.file(),
                    1 => directory.file_at(selected.minimum()),
                    _ => None,
                }
            }
        );
        let update = glib::clone!(
            #[weak]
            directory,
            #[weak]
            copy,
            #[weak]
            star,
            #[weak]
            selection,
            #[strong]
            target,
            move || {
                let file = target();
                copy.set_enabled(file.is_some());
                let selected = selection.selection();
                star.set_enabled(
                    selected.size() == 1
                        && directory.is_regular_file_at(selected.minimum())
                        && file.is_some_and(|f| crate::places::library::can_save(&f.uri())),
                );
            }
        );
        directory.watch_folder({
            let update = update.clone();
            move |_| update()
        });
        selection.connect_selection_changed(move |_, _, _| update());
        copy.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self.window,
            #[strong]
            target,
            move |_, _| {
                if let Some(file) = target() {
                    let text = file
                        .path()
                        .and_then(|path| path.into_os_string().into_string().ok())
                        .unwrap_or_else(|| file.uri().into());
                    window.clipboard().set_text(&text);
                }
            }
        ));
        star.connect_activate(glib::clone!(
            #[weak]
            directory,
            move |_, _| {
                if let Some(file) = target() {
                    crate::places::library::star(&directory, &file);
                }
            }
        ));
        buttons.append(&crate::menu_on_open(share, || {
            let menu = gio::Menu::new();
            menu.append(Some("Copy Path"), Some("win.copy-location"));
            menu.append(Some("Copy Files To…"), Some("win.copy-files-to"));
            menu
        }));
        buttons.append(&crate::menu_on_open(tags, || {
            let menu = gio::Menu::new();
            menu.append(Some("Add to Starred"), Some("win.star-selection"));
            let tags = gio::Menu::new();
            for color in ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Gray"] {
                tags.append(Some(color), Some(&format!("win.starred-tag::{color}")));
            }
            menu.append_section(Some("Filter Starred by tag"), &tags);
            menu.append(Some("Manage Tags in Starred"), Some("win.starred-files"));
            menu
        }));
    }
}
