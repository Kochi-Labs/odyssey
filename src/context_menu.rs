use crate::i18n::tr;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gtk::{gdk, gio, glib, prelude::*};
use odyssey_core::backend::{Action, Backend};

use crate::{Directory, open_with::multiple::Documents};

// ListItem positions can change during rebinding. Resolve them at the time of
// the gesture, using only the widgets GTK has actually created.
#[derive(Default)]
pub(super) struct FileMenu {
    // GTK tears down a whole page of items when switching views. Use the
    // object's address only as an identity key for its setup/teardown pair.
    // The weak value keeps this registry from owning the row.
    rows: RefCell<HashMap<*mut gtk::ffi::GtkListItem, glib::WeakRef<gtk::ListItem>>>,
    popup: RefCell<Option<(glib::WeakRef<gtk::PopoverMenu>, gtk::Bitset)>>,
}

impl FileMenu {
    /// Never materialize model items just to decorate a Trash operation.
    #[cfg(feature = "trash-animation")]
    pub(super) fn matching_icons(
        &self,
        matches: impl Fn(&gtk::ListItem) -> bool,
        mut visit: impl FnMut(u32, gtk::Image),
    ) {
        // The registry also contains GTK's overscan buffer, in hash order.
        // Cap widget inspection *after* matching positions, or even the
        // single focused selection can be missed in a long list.
        let rows = self.rows.borrow();
        for item in rows
            .values()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|item| item.position() != gtk::INVALID_LIST_POSITION && matches(item))
            .take(64)
        {
            if let Some(row) = item.child()
                && !row.has_css_class("odyssey-group-heading")
                && let Some(icon) = row.first_child().and_downcast::<gtk::Image>()
                && icon.has_css_class("odyssey-file-icon")
                && icon.is_mapped()
            {
                visit(item.position(), icon);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn tracked_rows(&self) -> usize {
        self.rows.borrow().len()
    }

    pub(super) fn row_at(&self, widget: &gtk::Widget) -> Option<(u32, gtk::Widget)> {
        // Treat a heading like the background for context menus and transfers.
        if widget.has_css_class("odyssey-group-heading") {
            return None;
        }
        self.rows.borrow().values().find_map(|row| {
            let item = row.upgrade()?;
            let parent = item.child()?.parent()?;
            (item.position() != gtk::INVALID_LIST_POSITION
                && (&parent == widget || widget.is_ancestor(&parent)))
            .then(|| (item.position(), parent))
        })
    }

    pub(super) fn focused_position(&self, list: &impl IsA<gtk::Widget>) -> Option<u32> {
        self.row_at(&list.focus_child()?)
            .map(|(position, _)| position)
    }

    pub(super) fn bound_row(&self, position: u32) -> Option<gtk::Widget> {
        self.rows
            .borrow()
            .values()
            .filter_map(glib::WeakRef::upgrade)
            .find(|item| item.position() == position)?
            .child()?
            .parent()
    }

    // Resolve against bound widgets only, even in a very large folder.
    pub(super) fn viewport_anchor(
        &self,
        list: &gtk::Widget,
        model: &crate::selection::FileSelection,
        activated: Option<u32>,
    ) -> Option<(u32, f32, bool)> {
        let focus = list
            .focus_child()
            .and_then(|w| self.row_at(&w))
            .map(|r| r.0);
        let horizontal = crate::files::is_filmstrip(list);
        let mut best = None;
        for item in self
            .rows
            .borrow()
            .values()
            .filter_map(glib::WeakRef::upgrade)
        {
            let pos = item.position();
            if pos == gtk::INVALID_LIST_POSITION {
                continue;
            }
            let Some(row) = item.child().and_then(|child| child.parent()) else {
                continue;
            };
            if !row.is_mapped() {
                continue;
            }
            let Some(bounds) = row.compute_bounds(list) else {
                continue;
            };
            let (start, size, viewport) = if horizontal {
                (bounds.x(), bounds.width(), list.width())
            } else {
                (bounds.y(), bounds.height(), list.height())
            };
            if start + size <= 0. || start >= viewport as f32 {
                continue;
            }
            let priority = if activated == Some(pos) {
                3
            } else if focus == Some(pos) {
                2
            } else if model.is_selected(pos) {
                1
            } else {
                0
            };
            if best
                .is_none_or(|(rank, index, _)| priority > rank || priority == rank && pos < index)
            {
                best = Some((priority, pos, start));
            }
        }
        if let Some(pos) = activated
            && best.is_none_or(|(rank, _, _)| rank != 3)
        {
            return Some((pos, 0., true));
        }
        best.map(|(rank, pos, offset)| (pos, offset, rank > 0))
            .or_else(|| {
                // Selection can precede the first frame after a model change.
                let selected = model.selection();
                (!selected.is_empty()).then(|| (selected.minimum(), 0., true))
            })
    }

    // GTK 4.0 has a scroll action, but no ListView::scroll_to with FOCUS.
    // Resolve the bound row only after GTK has scrolled it into view.
    pub(super) fn focus_position(self: &Rc<Self>, list: &impl IsA<gtk::Widget>, position: u32) {
        let _ = list.activate_action("list.scroll-to-item", Some(&position.to_variant()));
        let rows = self.clone();
        let frames = std::cell::Cell::new(0);
        list.add_tick_callback(move |list, _| {
            if let Some(row) = rows.bound_row(position)
                && row.is_mapped()
            {
                // The filmstrip needs its keyboard cursor as soon as the
                // preview appears, even before the first size allocation.
                row.grab_focus();
                if row.width() > 0 && row.height() > 0 {
                    return glib::ControlFlow::Break;
                }
            }
            // GTK 4.14 can map a recycled row before allocating the new
            // grid. A scroll at zero size leaves the focused row offscreen.
            if list.width() > 0 && list.height() > 0 {
                let _ = list.activate_action("list.scroll-to-item", Some(&position.to_variant()));
            }
            frames.set(frames.get() + 1);
            if frames.get() >= 5 {
                list.grab_focus();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn dismiss(&self) {
        if let Some((previous, _)) = self.popup.take()
            && let Some(menu) = previous.upgrade()
        {
            menu.popdown();
        }
    }

    fn items_changed(&self, position: u32, removed: u32, added: u32) {
        let affected = self.popup.borrow().as_ref().is_some_and(|(_, targets)| {
            if targets.is_empty() {
                return removed != added;
            }
            if removed == added {
                removed > 0 && targets.size_in_range(position, position + removed - 1) > 0
            } else {
                position <= targets.maximum()
            }
        });
        if affected {
            self.dismiss();
        }
    }

    fn show(
        &self,
        list: &gtk::Widget,
        directory: &Directory,
        hidden: &gtk::ToggleButton,
        target: Option<u32>,
        anchor: gdk::Rectangle,
    ) {
        self.dismiss();
        let model = directory.selection_model();
        if let Some(pos) = target {
            if !model.is_selected(pos) {
                model.select_item(pos, true);
            }
        } else {
            model.unselect_all();
        }
        let selected = model.selection();
        let targets = selected.clone();
        let access = directory.capabilities();
        let local = access.backend == Backend::Native;
        let remote = access.backend == Backend::Remote && access.allows(Action::Copy);
        let writable = access.allows(Action::Modify);
        // Keep the same groups in every location. Skip empty sections when
        // permissions or the current selection rule out their commands.
        let open = gio::Menu::new();
        let info = gio::Menu::new();
        let edit = gio::Menu::new();
        let clipboard = gio::Menu::new();
        let quick = gio::Menu::new();
        let tools = gio::Menu::new();
        let actions = gio::SimpleActionGroup::new();
        if local && !directory.is_trash() {
            if target.is_none() {
                info.append(Some("Customize This Folder…"), Some("win.customize-folder"));
            } else if let Some(folders) = crate::folder_style::selection(directory, &selected) {
                add_action(
                    &actions,
                    &info,
                    "customize-folders",
                    if folders.len() == 1 {
                        "Customize Folder…"
                    } else {
                        "Customize Folders…"
                    },
                    glib::clone!(
                        #[weak]
                        list,
                        move || crate::folder_style::show(&list, &folders)
                    ),
                );
            }
        }
        if selected.size() == 1 && !directory.is_trash() {
            let pos = selected.minimum();
            let kind = model
                .item(pos)
                .and_downcast::<gio::FileInfo>()
                .map(|info| info.file_type());
            if writable {
                edit.append(Some("Rename…"), Some("win.rename"));
            }
            if directory.may_open(pos)
                && matches!(
                    kind,
                    Some(gio::FileType::Directory | gio::FileType::Regular)
                )
            {
                let item = gio::MenuItem::new(Some("Open"), None);
                item.set_action_and_target_value(
                    Some("list.activate-item"),
                    Some(&pos.to_variant()),
                );
                open.append_item(&item);
                if kind == Some(gio::FileType::Directory) {
                    open.append(Some("Open in New Tab"), Some("win.open-folder-tab"));
                    let destinations = gio::Menu::new();
                    destinations.append(
                        Some("Open in Background Tab"),
                        Some("win.open-background-tab"),
                    );
                    destinations.append(
                        Some("Open Folder in Other Pane"),
                        Some("win.open-folder-other-pane"),
                    );
                    destinations.append(
                        Some("Open Folder in New Window"),
                        Some("win.open-folder-window"),
                    );
                    open.append_submenu(Some("Open In"), &destinations);
                }
                if !directory.is_symlink_at(pos)
                    && let Some(file) = directory.file_at(pos)
                {
                    if crate::places::library::can_save(&file.uri()) {
                        if local || remote {
                            add_action(
                                &actions,
                                &quick,
                                "annotate",
                                &tr("Tags and Rating…"),
                                glib::clone!(
                                    #[weak]
                                    list,
                                    #[strong]
                                    file,
                                    move || {
                                        if let Some(parent) =
                                            list.root().and_downcast::<gtk::ApplicationWindow>()
                                        {
                                            crate::places::library::annotate(parent, file.clone());
                                        }
                                    }
                                ),
                            );
                        }
                        add_action(
                            &actions,
                            &quick,
                            "star",
                            if kind == Some(gio::FileType::Directory) {
                                "Star Folder"
                            } else {
                                "Star File"
                            },
                            glib::clone!(
                                #[weak]
                                directory,
                                #[strong]
                                file,
                                move || crate::places::library::star(&directory, &file)
                            ),
                        );
                    }
                    if directory.is_regular_file_at(pos) {
                        add_action(
                            &actions,
                            &open,
                            "open-with",
                            "Open With…",
                            glib::clone!(
                                #[weak]
                                list,
                                move || crate::open_with::choose(&list, file.clone())
                            ),
                        );
                    }
                }
            }
        } else if let Some(documents) = Documents::selected(directory, &selected)
            && !matches!(documents, Documents::Mixed | Documents::Denied)
        {
            add_action(
                &actions,
                &open,
                "open-documents",
                "Open",
                glib::clone!(
                    #[weak]
                    list,
                    move || documents.open(&list)
                ),
            );
        }
        if remote
            && target.is_some()
            && gtk::BitsetIter::init_first(&selected).is_some_and(|(iter, first)| {
                std::iter::once(first)
                    .chain(iter)
                    .all(|pos| directory.may_open(pos) && !directory.is_symlink_at(pos))
            })
        {
            clipboard.append(Some("Copy"), Some("transfer.copy"));
            crate::transfer_ui::append_destinations(&clipboard, writable);
            if writable {
                clipboard.append(Some("Cut"), Some("transfer.cut"));
                add_action(
                    &actions,
                    &edit,
                    "remove-remote",
                    "Remove from Share…",
                    glib::clone!(
                        #[weak]
                        list,
                        #[weak]
                        directory,
                        move || crate::network::edit::remove(&list, &directory)
                    ),
                );
            }
        }
        if (local || remote) && target.is_some() && selected.size() > 1 {
            add_action(
                &actions,
                &quick,
                "annotate",
                &tr("Tags and Rating…"),
                glib::clone!(
                    #[weak]
                    list,
                    #[weak]
                    directory,
                    move || {
                        if let Some(parent) = list.root().and_downcast::<gtk::ApplicationWindow>() {
                            crate::places::library::tag_ui::edit_selected(&parent, &directory);
                        }
                    }
                ),
            );
        }
        if local && target.is_some() {
            if selected.size() > 1 {
                edit.append(Some("Bulk Rename…"), Some("win.rename"));
            }
            clipboard.append(Some("Copy"), Some("transfer.copy"));
            if writable {
                clipboard.append(Some("Cut"), Some("transfer.cut"));
            }
            if directory.can_duplicate(&selected) {
                crate::transfer_ui::append_destinations(&clipboard, writable);
                edit.append(Some("Duplicate"), Some("siblings.duplicate"));
                edit.append(Some("Create Symbolic Link"), Some("siblings.link"));
            }
            if selected.size() == 1 && directory.is_symlink_at(selected.minimum()) {
                open.append(Some("Show Target"), Some("siblings.show-target"));
            }
        }
        if writable {
            clipboard.append(Some(&tr("Paste")), Some("transfer.paste"));
            if selected.size() == 1 && directory.child_folder(selected.minimum()).is_some() {
                clipboard.append(Some(&tr("Paste Into Folder")), Some("transfer.paste-into"));
            }
            if local
                && target.is_none()
                && let Some(folder) = directory.file().and_then(|file| file.path())
            {
                crate::clipboard_file::offer(&actions, &clipboard, list, folder);
            }
        }
        if target.is_none()
            && directory
                .file()
                .is_some_and(|f| f.has_uri_scheme("trash") && f.parent().is_none())
        {
            edit.append(Some("Empty Trash…"), Some("win.empty-trash"));
        }
        if target.is_some() {
            if let Some(folder) = directory.file() {
                if folder.has_uri_scheme("trash") {
                    if folder.parent().is_none() {
                        open.append(Some("Restore"), Some("win.restore-trash"));
                        if selected.size() == 1 {
                            open.append(Some("Restore To…"), Some("win.restore-trash-to"));
                        }
                        edit.append(Some("Delete Permanently…"), Some("win.discard-trash"));
                    }
                } else if local {
                    quick.append(Some("Compress Selection…"), Some("win.compress"));
                    if selected.size() > 0
                        && crate::archive::can_browse(directory, selected.minimum())
                    {
                        if selected.size() == 1 {
                            open.append(Some("Browse Archive"), Some("win.browse-archive"));
                        }
                        quick.append(Some("Extract Here"), Some("win.extract-here"));
                        quick.append(Some("Extract to Folder…"), Some("win.extract"));
                    }
                    crate::custom_actions::offer(&actions, &quick, list, directory, &selected);
                    edit.append(Some("Move to Trash"), Some("win.move-to-trash"));
                }
            }
            if local {
                let label = if selected.size() == 1 {
                    "Copy Path"
                } else {
                    "Copy Paths"
                };
                add_action(
                    &actions,
                    &clipboard,
                    "copy-paths",
                    label,
                    glib::clone!(
                        #[weak]
                        list,
                        #[weak]
                        directory,
                        #[strong]
                        selected,
                        move || copy_paths(&list, &directory, &selected)
                    ),
                );
            }
            let label = if selected.size() == 1 {
                "Copy Location (URI)"
            } else {
                "Copy Locations (URIs)"
            };
            add_action(
                &actions,
                &clipboard,
                "copy-locations",
                label,
                glib::clone!(
                    #[weak]
                    list,
                    #[weak]
                    directory,
                    move || {
                        let Some((iter, first)) = gtk::BitsetIter::init_first(&selected) else {
                            return;
                        };
                        let mut locations = String::new();
                        for position in std::iter::once(first).chain(iter) {
                            if let Some(file) = directory.file_at(position) {
                                if !locations.is_empty() {
                                    locations.push('\n');
                                }
                                locations.push_str(&file.uri());
                            }
                        }
                        list.clipboard().set_text(&locations);
                    }
                ),
            );
            if targets.size() == 1 {
                if local && directory.is_regular_file_at(targets.minimum()) {
                    crate::convert::append_menu(&quick);
                }
                if access.allows(Action::Preview)
                    && (local
                        || (directory.may_open(targets.minimum())
                            && directory.is_regular_file_at(targets.minimum())))
                {
                    info.append(Some("Preview"), Some("inspect.preview"));
                }
                info.append(Some("Properties"), Some("inspect.properties"));
            }
            tools.append(Some("Clear Selection"), Some("list.unselect-all"));
        } else if !directory.is_trash() {
            if writable {
                open.append(Some("New Folder…"), Some("win.new-folder"));
                open.append(Some("New Document…"), Some("document.new"));
            }
            if local {
                tools.append(Some("Find Identical Files…"), Some("win.find-duplicates"));
            }
            let label = if hidden.is_active() {
                "Hide Hidden Files"
            } else {
                "Show Hidden Files"
            };
            add_action(
                &actions,
                &tools,
                "hidden",
                label,
                glib::clone!(
                    #[weak]
                    hidden,
                    move || hidden.set_active(!hidden.is_active())
                ),
            );
        }
        let terminal_folder = if target.is_none() {
            directory.file()
        } else if targets.size() == 1
            && model
                .item(targets.minimum())
                .and_downcast::<gio::FileInfo>()
                .is_some_and(|info| info.file_type() == gio::FileType::Directory)
        {
            directory.file_at(targets.minimum())
        } else {
            None
        };
        if local && let Some(folder) = terminal_folder {
            add_action(
                &actions,
                if target.is_some() { &quick } else { &tools },
                "terminal",
                "Open in Terminal",
                glib::clone!(
                    #[weak]
                    list,
                    move || crate::terminal::open(&list, &folder)
                ),
            );
        }
        if targets.size() < u64::from(model.n_items()) {
            tools.append(Some("Select All"), Some("list.select-all"));
        }

        if quick.n_items() > 0 {
            tools.prepend_submenu(Some("Quick Actions"), &quick);
        }
        let menu = gio::Menu::new();
        for section in [&open, &info, &edit, &clipboard, &tools] {
            if section.n_items() > 0 {
                menu.append_section(None, section);
            }
        }
        let popup = gtk::PopoverMenu::from_model_full(&menu, gtk::PopoverMenuFlags::NESTED);
        configure_flyouts(popup.upcast_ref());
        popup.set_halign(gtk::Align::Start);
        popup.insert_action_group("files", Some(&actions));
        self.popup.replace(Some((popup.downgrade(), targets)));
        present_context_menu(list, &popup, anchor);
    }
}

// A submenu that grabs the pointer dismisses the non-grabbing parent.
// Keep GTK's hover timing and edge placement, with one outside-click
// handler for the entire menu tree.
fn configure_flyouts(widget: &gtk::Widget) {
    if let Some(popup) = widget.downcast_ref::<gtk::PopoverMenu>()
        && let Some(row) = popup.parent()
    {
        popup.set_autohide(false);
        crate::accessibility::submenu(&row, popup);
        // GTK 4.22 can clear the active item on pointer leave, then try to
        // focus that missing item on Left. Focus the owning row directly.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.set_propagation_limit(gtk::PropagationLimit::None);
        let flyout = popup.downgrade();
        keys.connect_key_pressed(move |keys, key, _, modifiers| {
            if (modifiers & gtk::accelerator_get_default_mod_mask()).is_empty()
                && let Some(flyout) = flyout.upgrade()
                && let Some(row) = keys.widget()
            {
                let rtl = row.direction() == gtk::TextDirection::Rtl;
                let forward = match key {
                    gdk::Key::Left | gdk::Key::KP_Left => rtl,
                    gdk::Key::Right | gdk::Key::KP_Right => !rtl,
                    gdk::Key::Escape => false,
                    _ => return glib::Propagation::Proceed,
                };
                if !forward && flyout.is_visible() {
                    flyout.popdown();
                    row.grab_focus();
                    return glib::Propagation::Stop;
                }
                if forward && !flyout.is_visible() {
                    row.activate();
                    flyout.child_focus(gtk::DirectionType::TabForward);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        row.add_controller(keys);
    }
    for child in std::iter::successors(widget.first_child(), |child| child.next_sibling()) {
        configure_flyouts(&child);
    }
}

// GTK can expose a model button as an unnamed AT-SPI menu item with only
// a presentation container beneath it. Use the rendered text (including
// translations), skipping the separate accelerator label. This menu is a
// static snapshot rebuilt on each invocation.
fn label_menu_items(widget: &gtk::Widget) {
    fn text(widget: &gtk::Widget) -> Option<glib::GString> {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return Some(label.text()).filter(|name| !name.is_empty());
        }
        std::iter::successors(widget.first_child(), |child| child.next_sibling())
            .find_map(|child| text(&child))
    }
    if widget.property::<gtk::AccessibleRole>("accessible-role") == gtk::AccessibleRole::MenuItem
        && let Some(name) = text(widget)
    {
        crate::accessibility::set_menu_label(widget, &name);
    }
    for child in std::iter::successors(widget.first_child(), |child| child.next_sibling()) {
        label_menu_items(&child);
    }
}

// Validate the entire selection before replacing the clipboard. Line breaks
// would turn one pathname into several in the newline-delimited format.
fn plain_paths(
    paths: impl IntoIterator<Item = std::path::PathBuf>,
) -> Result<String, &'static str> {
    let mut text = String::new();
    for path in paths {
        let path = path.to_str().ok_or("A path contains non-UTF-8 bytes.")?;
        if path.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
            return Err("A path contains a line break.");
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(path);
    }
    Ok(text)
}

fn copy_paths(list: &gtk::Widget, directory: &Directory, selected: &gtk::Bitset) {
    let result = directory
        .selected_paths(selected)
        .ok_or("The selected paths are unavailable.")
        .and_then(plain_paths);
    match result {
        Ok(text) => list.clipboard().set_text(&text),
        Err(reason) => {
            let Some(window) = list.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let alternative = if selected.size() == 1 {
                "Copy Location (URI)"
            } else {
                "Copy Locations (URIs)"
            };
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .destroy_with_parent(true)
                .modal(true)
                .text("Could not copy paths")
                .secondary_text(format!(
                    "{reason} The clipboard is unchanged. Use {alternative} to preserve each name."
                ))
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
    }
}

fn add_action(
    group: &gio::SimpleActionGroup,
    menu: &gio::Menu,
    name: &str,
    label: &str,
    run: impl Fn() + 'static,
) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| run());
    group.add_action(&action);
    menu.append(Some(label), Some(&format!("files.{name}")));
}

fn is_background(view: &gtk::Widget, hit: &gtk::Widget) -> bool {
    // GtkGridView allocates a wrapper around each tile, including its gutter.
    hit == view || (view.is::<gtk::GridView>() && hit.parent().as_ref() == Some(view))
}

fn unmodified(click: &gtk::GestureClick) -> bool {
    !click
        .current_event_state()
        .intersects(gtk::accelerator_get_default_mod_mask())
}

pub(crate) fn present_context_menu(
    view: &gtk::Widget,
    popup: &gtk::PopoverMenu,
    anchor: gdk::Rectangle,
) {
    let Some(window) = view.root().and_downcast::<gtk::Window>() else {
        return;
    };
    popup.set_autohide(false);
    popup.set_has_arrow(false);
    popup.set_parent(view);
    popup.set_pointing_to(Some(&anchor));
    // GTK's autohide grab swallows the outside press. Watch the parent
    // surface for the lifetime of the menu so a blank click can also clear
    // selection. Keep other outside clicks from activating controls below.
    let outside = gtk::GestureClick::new();
    outside.set_button(0);
    outside.set_propagation_limit(gtk::PropagationLimit::SameNative);
    outside.set_propagation_phase(gtk::PropagationPhase::Capture);
    outside.connect_pressed(glib::clone!(
        #[weak]
        popup,
        #[weak]
        view,
        move |click, _, x, y| {
            let background = click.current_button() == gdk::BUTTON_PRIMARY
                && unmodified(click)
                && click
                    .widget()
                    .and_then(|w| w.pick(x, y, gtk::PickFlags::DEFAULT))
                    .is_some_and(|hit| is_background(&view, &hit));
            click.set_state(gtk::EventSequenceState::Claimed);
            popup.popdown();
            if background {
                clear_selection(&view);
            }
        }
    ));
    window.add_controller(outside.clone());
    let active = window.connect_is_active_notify(glib::clone!(
        #[weak]
        popup,
        move |window| if !window.is_active() {
            popup.popdown();
        }
    ));
    let active = RefCell::new(Some(active));
    popup.connect_closed(glib::clone!(
        #[weak]
        window,
        move |popup| {
            window.remove_controller(&outside);
            if let Some(id) = active.take() {
                window.disconnect(id);
            }
            // GTK closes a menu before dispatching its chosen action. Keep
            // the action group and widget ancestry alive through dispatch.
            let popup = popup.clone();
            glib::idle_add_local_once(move || {
                if popup.parent().is_some() {
                    popup.unparent();
                }
            });
        }
    ));
    // Both directory and library menus are static snapshots. Set their names
    // before the first focus event, including rows in unopened flyouts.
    label_menu_items(popup.upcast_ref());
    popup.popup();
    popup.child_focus(gtk::DirectionType::TabForward);
}

// The selection belongs to the active model. The grid releases its model
// while hidden and Starred shares one between its list and grid.
fn clear_selection(view: &gtk::Widget) {
    if let Some(model) = view.property::<Option<gtk::SelectionModel>>("model") {
        model.unselect_all();
    }
}

pub(crate) fn install_background_click(view: &gtk::Widget) {
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(|gesture, _, x, y| {
        let Some(view) = gesture.widget() else { return };
        let Some(hit) = view.pick(x, y, gtk::PickFlags::DEFAULT) else {
            return;
        };
        if hit.has_css_class("odyssey-group-heading") {
            // The heading shares a row with the first file in its group.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            return;
        }
        if unmodified(gesture) && hit == view {
            clear_selection(&view);
        }
    });
    if view.is::<gtk::GridView>() {
        // A press in the gutter can start a marquee. Claim just the click
        // on release, before GTK selects the tile underneath it.
        click.connect_released(|gesture, _, x, y| {
            let Some(view) = gesture.widget() else { return };
            let Some(hit) = view.pick(x, y, gtk::PickFlags::DEFAULT) else {
                return;
            };
            if unmodified(gesture) && hit != view && is_background(&view, &hit) {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                clear_selection(&view);
            }
        });
    }
    view.add_controller(click);
}

pub(super) fn install(
    list: &impl IsA<gtk::Widget>,
    factory: &gtk::SignalListItemFactory,
    directory: &Directory,
    hidden: &gtk::ToggleButton,
    jobs: &crate::jobs::Jobs,
) -> Rc<FileMenu> {
    let list: &gtk::Widget = list.as_ref();
    let menu = Rc::new(FileMenu::default());
    crate::document::install(list, directory, hidden, &menu);
    factory.connect_setup(glib::clone!(
        #[strong]
        menu,
        move |_, item| {
            menu.rows
                .borrow_mut()
                .insert(item.as_ptr(), item.downgrade());
        }
    ));
    factory.connect_teardown(glib::clone!(
        #[strong]
        menu,
        move |_, item| {
            menu.rows.borrow_mut().remove(&item.as_ptr());
        }
    ));
    crate::transfer_ui::install(list, directory, jobs, {
        let menu = menu.clone();
        move |widget| menu.row_at(widget).map(|row| row.0)
    });
    install_background_click(list);
    // Capture the secondary button before GtkListView changes its selection.
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[weak]
        hidden,
        #[strong]
        menu,
        move |click, _, x, y| {
            let target = list
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .and_then(|widget| menu.row_at(&widget));
            click.set_state(gtk::EventSequenceState::Claimed);
            if let Some((_, row)) = &target {
                row.grab_focus();
            }
            menu.show(
                &list,
                &directory,
                &hidden,
                target.map(|r| r.0),
                gdk::Rectangle::new(x as i32, y as i32, 1, 1),
            );
        }
    ));
    list.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[weak]
        hidden,
        #[strong]
        menu,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if menu
                .popup
                .borrow()
                .as_ref()
                .and_then(|(popup, _)| popup.upgrade())
                .is_some_and(|popup| popup.is_visible())
            {
                return glib::Propagation::Proceed;
            }
            if key == gdk::Key::Escape
                && !directory.is_filtered()
                && directory.filter_options() == Default::default()
            {
                directory.selection_model().unselect_all();
                return glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && (modifiers & gtk::accelerator_get_default_mod_mask()).is_empty()
                && let Some(documents) =
                    Documents::selected(&directory, &directory.selection_model().selection())
            {
                documents.open(&list);
                return glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete)
                && (modifiers & gtk::accelerator_get_default_mod_mask()).is_empty()
                && directory.is_local()
                && !directory.selection_model().selection().is_empty()
            {
                let _ = list.activate_action("win.move-to-trash", None);
                return glib::Propagation::Stop;
            }
            if key != gdk::Key::Menu
                && !(key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK))
            {
                return glib::Propagation::Proceed;
            }
            let row = list.focus_child().and_then(|child| menu.row_at(&child));
            // After a modal dialog GTK can focus a list child that is not a
            // bound file row. The keyboard menu still belongs to the user's
            // selection. Pointer clicks on the background keep their own path.
            let target = row.as_ref().map(|(pos, _)| *pos).or_else(|| {
                let selected = directory.selection_model().selection();
                (!selected.is_empty()).then(|| selected.minimum())
            });
            let anchor = row
                .map(|(_, widget)| widget)
                .or_else(|| target.and_then(|pos| menu.bound_row(pos)))
                .and_then(|widget| widget.compute_bounds(&list))
                .map(|r| gdk::Rectangle::new(r.x() as i32 + 8, (r.y() + r.height()) as i32, 1, 1))
                .unwrap_or(gdk::Rectangle::new(8, 8, 1, 1));
            menu.show(&list, &directory, &hidden, target, anchor);
            glib::Propagation::Stop
        }
    ));
    list.add_controller(keys);
    let model = directory.selection_model();
    model.connect_selection_changed(glib::clone!(
        #[strong]
        menu,
        move |_, _, _| menu.dismiss()
    ));
    model.connect_items_changed(glib::clone!(
        #[strong]
        menu,
        move |_, pos, removed, added| menu.items_changed(pos, removed, added)
    ));
    list.connect_unrealize({
        let menu = menu.clone();
        move |_| menu.dismiss()
    });
    menu
}

#[cfg(test)]
mod tests {
    use super::plain_paths;
    use gtk::{gdk, gio, glib, prelude::*};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

    fn gesture(view: &gtk::Widget, button: u32) -> gtk::GestureClick {
        view.observe_controllers()
            .iter::<glib::Object>()
            .flatten()
            .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
            .find(|c| {
                c.button() == button && c.propagation_phase() == gtk::PropagationPhase::Capture
            })
            .expect("view click handler")
    }

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn blank_click_clears_selection_and_context_menu_in_both_views() {
        use crate::tests::{find, in_private_trash_session, wait_for};
        in_private_trash_session(
            "context_menu::tests::blank_click_clears_selection_and_context_menu_in_both_views",
            |home| {
                gtk::init().unwrap();
                let app = gtk::Application::builder()
                    .application_id("io.github.kochi_labs.Odyssey.BackgroundTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                let root = home.join("folder");
                std::fs::create_dir(&root).unwrap();
                for name in ["Alpha", "Beta"] {
                    std::fs::create_dir(root.join(name)).unwrap();
                }
                let dir = crate::Directory::for_folder(&gio::File::for_path(&root));
                let _tabs = crate::show_browser(&app, dir.clone(), &crate::jobs::Jobs::default());
                let main = app.active_window().unwrap();
                let model = dir.selection_model();
                wait_for(|| dir.is_ready() && main.is_mapped() && model.n_items() == 2);
                for mode in ["details", "icons"] {
                    gtk::prelude::WidgetExt::activate_action(
                        &main,
                        "win.view",
                        Some(&mode.to_variant()),
                    )
                    .unwrap();
                    let view = || {
                        find(main.upcast_ref(), &|w: &gtk::Widget| {
                            w.is_mapped()
                                && w.height() > 180
                                && if mode == "details" {
                                    w.is::<gtk::ListView>()
                                } else {
                                    w.is::<gtk::GridView>()
                                }
                        })
                    };
                    wait_for(|| view().is_some());
                    let view = view().unwrap();
                    let label = || {
                        find(&view, &|l: &gtk::Label| {
                            l.text() == "Alpha" && l.is_mapped() && l.width() > 0
                        })
                    };
                    wait_for(|| label().is_some());
                    let bounds = label().unwrap().compute_bounds(&view).unwrap();
                    let (x, y) = (
                        f64::from(bounds.x() + 6.),
                        f64::from(bounds.y() + bounds.height() / 2.),
                    );
                    let (a, b) = (f64::from(view.width() - 30), f64::from(view.height() - 20));
                    assert_eq!(
                        view.pick(a, b, gtk::PickFlags::DEFAULT).as_ref(),
                        Some(&view)
                    );
                    let left = gesture(&view, gdk::BUTTON_PRIMARY);
                    let press =
                        |x: f64, y: f64| left.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
                    model.select_all();
                    press(x, y);
                    assert_eq!(model.selection().size(), 2, "leave file clicks to GTK");
                    press(a, b);
                    assert!(model.selection().is_empty(), "{mode} background");
                    if mode == "icons" {
                        // Exercise the gap between the file content and its tile edge.
                        let gap = (0..x as i32)
                            .map(f64::from)
                            .find(|&px| {
                                view.pick(px, y, gtk::PickFlags::DEFAULT)
                                    .is_some_and(|hit| hit.parent().as_ref() == Some(&view))
                            })
                            .expect("grid gutter");
                        model.select_all();
                        press(gap, y);
                        left.emit_by_name::<()>("released", &[&1i32, &gap, &y]);
                        assert!(model.selection().is_empty(), "click in the gutter");
                    }
                    model.select_item(0, true);
                    gesture(&view, gdk::BUTTON_SECONDARY)
                        .emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
                    let menu = find(&view, &|p: &gtk::PopoverMenu| p.is_visible()).unwrap();
                    assert!(!menu.is_autohide(), "GTK must not swallow outside presses");
                    let menu_item = |name: &str| {
                        let label = find(menu.upcast_ref(), &|l: &gtk::Label| l.text() == name)
                            .unwrap_or_else(|| panic!("missing menu item {name}"));
                        let item = std::iter::successors(label.parent(), |w| w.parent())
                            .find(|w| {
                                w.property::<gtk::AccessibleRole>("accessible-role")
                                    == gtk::AccessibleRole::MenuItem
                            })
                            .unwrap();
                        assert!(crate::accessibility::has_direct_label(&item));
                        item
                    };
                    menu_item("Customize Folder…");
                    for name in [
                        "Copy Files To…",
                        "Move Files To…",
                        "Paste",
                        "Paste Into Folder",
                    ] {
                        assert!(menu_item(name).is_sensitive(), "{name} in {mode}");
                    }
                    let outside = gesture(main.upcast_ref(), 0);
                    for name in ["Open In", "Quick Actions"] {
                        let item = menu_item(name);
                        let flyout = find(&item, &|_: &gtk::PopoverMenu| true)
                            .expect("submenu must open beside the parent");
                        assert!(!flyout.is_autohide(), "avoid a second pointer grab");
                        crate::accessibility::assert_submenu(&item, false);
                        assert!(item.activate());
                        wait_for(|| flyout.is_mapped());
                        crate::accessibility::assert_submenu(&item, true);
                        let keys = item
                            .observe_controllers()
                            .iter::<glib::Object>()
                            .flatten()
                            .filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok())
                            .find(|c| {
                                c.propagation_phase() == gtk::PropagationPhase::Capture
                                    && c.propagation_limit() == gtk::PropagationLimit::None
                            })
                            .unwrap();
                        let arrow = |key: gdk::Key| {
                            assert!(keys.emit_by_name::<bool>(
                                "key-pressed",
                                &[&key, &0u32, &gdk::ModifierType::empty(),]
                            ));
                        };
                        arrow(gdk::Key::Left);
                        wait_for(|| !flyout.is_mapped() && item.has_focus());
                        crate::accessibility::assert_submenu(&item, false);
                        arrow(gdk::Key::Right);
                        wait_for(|| flyout.is_mapped());
                        arrow(gdk::Key::Left);
                        wait_for(|| !flyout.is_mapped());
                        item.set_direction(gtk::TextDirection::Rtl);
                        arrow(gdk::Key::Left);
                        wait_for(|| flyout.is_mapped());
                        arrow(gdk::Key::Escape);
                        wait_for(|| !flyout.is_mapped() && item.has_focus());
                        crate::accessibility::assert_submenu(&item, false);
                        item.set_direction(gtk::TextDirection::Ltr);
                        assert!(menu.is_visible());
                    }
                    press(a, b);
                    wait_for(|| menu.parent().is_none());
                    assert!(outside.widget().is_none(), "remove the temporary handler");
                    assert!(model.selection().is_empty());
                    assert_eq!(dir.file().unwrap().path().as_deref(), Some(root.as_path()));
                }
                main.close();
            },
        );
    }

    #[test]
    fn path_text_rejects_ambiguous_or_lossy_selections() {
        for invalid in [b"/a\nb".as_slice(), b"/a\rb", b"/raw-\xff"] {
            let paths = [PathBuf::from("/valid"), OsStr::from_bytes(invalid).into()];
            assert!(plain_paths(paths).is_err());
        }
        assert_eq!(
            plain_paths(["/100% #1".into(), "/résumé".into()]).unwrap(),
            "/100% #1\n/résumé"
        );
    }
}
