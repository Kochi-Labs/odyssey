//! Route actions and shortcuts to this page, including its search and library views.
use super::{Controls, Layout, PageSetup};
use crate::{
    Directory, context_menu::FileMenu, duplicates, edit, job_ui, places, search::SearchBar,
    siblings, tabs, transfer_ui,
};
use gtk::{gio, glib, prelude::*};
use odyssey_core::backend::{Action, Backend};
use std::rc::Rc;

impl PageSetup<'_> {
    pub(super) fn search_actions(&self, search: &Rc<SearchBar>) -> gio::SimpleAction {
        let focus_filter = gio::SimpleAction::new("filter", None);
        let recursive = gio::SimpleAction::new("search-subfolders", None);
        for (action, include_subfolders) in [(&focus_filter, false), (&recursive, true)] {
            action.connect_activate(glib::clone!(
                #[weak]
                search,
                move |_, _| search.focus(include_subfolders)
            ));
            self.actions.add_action(action);
        }
        let search_access = glib::clone!(
            #[weak]
            search,
            #[weak]
            recursive,
            move |dir: &Directory| {
                let enabled = dir.capabilities().allows(Action::SearchSubfolders);
                // An offline share can still have an old result selected.
                // Leave recursive mode before disabling it, so Enter cannot
                // reveal a stale hit and F5 retries the actual listing.
                search.allow_recursive(enabled);
                recursive.set_enabled(enabled);
            }
        );
        self.directory.watch_folder(search_access.clone());
        self.directory.connect_status_notify(search_access);
        self.app
            .set_accels_for_action("win.filter", &["<Control>f"]);
        self.app
            .set_accels_for_action("win.search-subfolders", &["<Control><Shift>f"]);
        focus_filter
    }

    pub(super) fn visibility_actions(&self, hidden: &gtk::ToggleButton, search: &Rc<SearchBar>) {
        let directory = &self.directory;
        // The toolbar, contextual actions, and reveal operations all toggle this
        // page's button. A shortcut on the active pane uses the same transition.
        let show_hidden = gio::SimpleAction::new("show-hidden", None);
        show_hidden.connect_activate(glib::clone!(
            #[weak]
            hidden,
            move |_, _| hidden.set_active(!hidden.is_active())
        ));
        hidden.connect_toggled(glib::clone!(
            #[weak]
            directory,
            move |button| directory.show_hidden(button.is_active())
        ));
        directory.watch_folder(glib::clone!(
            #[weak]
            hidden,
            #[weak]
            show_hidden,
            move |directory| {
                let enabled = !directory.is_trash() && !directory.is_library();
                hidden.set_sensitive(enabled);
                show_hidden.set_enabled(enabled);
            }
        ));
        self.actions.add_action(&show_hidden);
        self.app
            .set_accels_for_action("win.show-hidden", &["<Control>h"]);
        let refresh = gio::SimpleAction::new("refresh", None);
        refresh.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            search,
            move |_, _| {
                if search.is_recursive() {
                    search.update(&directory);
                } else {
                    directory.refresh();
                }
            }
        ));
        self.actions.add_action(&refresh);
        self.app
            .set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    }

    pub(super) fn install_shortcuts(&self, controls: &Controls, layout: &Layout) {
        let search = &controls.search;
        transfer_ui::shortcuts(&layout.content, &self.list, &layout.files);
        // Let popovers handle Escape first. A filter remains active when focus
        // moves to a row, a sort heading or the hidden-files toggle.
        // In split view the toolbar is reparented outside the content box.
        for target in [&layout.content, &controls.toolbar] {
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(
                #[weak]
                search,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, _| {
                    if key == gtk::gdk::Key::Escape && search.toggle.is_active() {
                        search.stop();
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
            ));
            target.add_controller(keys);
        }
    }

    pub(super) fn install_actions(
        &self,
        controls: &Controls,
        layout: &Layout,
        rows: &Rc<FileMenu>,
    ) -> places::library::LibraryPane {
        let Self {
            directory,
            actions,
            list,
            ..
        } = self;
        self.app
            .set_accels_for_action("win.location", &["<Control>l"]);
        actions.add_action(&controls.address.action());
        let sidebar = gio::SimpleAction::new("toggle-places", None);
        sidebar.connect_activate(glib::clone!(
            #[weak(rename_to = places)]
            controls.places,
            move |_, _| places.emit_clicked()
        ));
        actions.add_action(&sidebar);
        self.app.set_accels_for_action("win.toggle-places", &["F9"]);
        let terminal = gio::SimpleAction::new("open-terminal", None);
        terminal.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            list,
            move |_, _| {
                if let Some(folder) = directory.file().filter(|file| file.is_native()) {
                    crate::terminal::open(list.upcast_ref(), &folder);
                }
            }
        ));
        actions.add_action(&terminal);
        self.app
            .set_accels_for_action("win.open-terminal", &["<Control><Shift>o"]);
        edit::install(
            self.window,
            actions,
            list,
            directory,
            &controls.hidden,
            rows,
            self.jobs,
        );
        let reveal_file = self.reveal_file(controls, rows);
        let reveal = {
            let reveal_file = reveal_file.clone();
            move |path: &std::path::Path| reveal_file(&gio::File::for_path(path))
        };
        siblings::install(&layout.files, directory, self.jobs, reveal.clone());
        duplicates::install(self.window, actions, directory, reveal);
        actions.add_action(&controls.navigation.back);
        actions.add_action(&controls.navigation.forward);
        let arrange = controls
            .view
            .arrange_button(directory, &controls.search, actions);
        layout
            .files
            .bind_property("visible", &arrange, "visible")
            .sync_create()
            .build();
        controls.file_controls.append(&arrange);
        controls.view.install(
            self.app,
            actions,
            &controls.buttons,
            &layout.files,
            list,
            rows,
        );
        self.file_actions(&controls.view_switch);
        crate::customize::toolbar(&controls.view_switch, self.window);
        self.app
            .set_accels_for_action("win.operations", &["<Control>j"]);
        job_ui::install(
            self.window,
            actions,
            &controls.buttons,
            self.jobs,
            list,
            directory,
            #[cfg(feature = "trash-animation")]
            crate::trash_ui::motion::Source::new(
                &controls.view,
                rows,
                &controls.toolbar,
                controls.trash_icon.clone(),
            ),
        );
        crate::archive::install_browser(
            self.window,
            actions,
            directory,
            self.jobs,
            &layout.pane,
            (
                &controls.toolbar,
                &controls.file_controls,
                &controls.search.toggle,
            ),
            list,
        );
        controls.buttons.append(&tabs::menu());
        let search = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        search.append(&controls.search.toggle);
        crate::customize::search(&search);
        controls.buttons.append(&search);
        self.install_panels(controls, layout, reveal_file)
    }

    fn install_panels(
        &self,
        controls: &Controls,
        layout: &Layout,
        reveal_file: impl Fn(&gio::File) + Clone + 'static,
    ) -> places::library::LibraryPane {
        let show_folder = self.folder_visibility(layout);
        let Controls {
            view_switch,
            focus_filter,
            ..
        } = controls;
        controls.search.install(
            &self.directory,
            &layout.body,
            &controls.hidden,
            controls.focus_files.clone(),
            show_folder.clone(),
            reveal_file.clone(),
        );
        places::library::install(
            self.window,
            &self.actions,
            &self.directory,
            self.jobs,
            reveal_file,
            &layout.body,
            glib::clone!(
                #[weak]
                view_switch,
                #[weak(rename_to = actions)]
                self.actions,
                #[weak]
                focus_filter,
                #[weak(rename_to = search)]
                controls.search,
                move |list: Option<gtk::ListView>| {
                    let open = list.is_some();
                    show_folder(list);
                    // The tag button also edits the active Starred selection.
                    let mut child = view_switch.first_child();
                    while let Some(widget) = child {
                        child = widget.next_sibling();
                        if widget.widget_name() == "odyssey-tag-toolbar" {
                            continue;
                        }
                        // GTK owns the enabled state of action buttons. In
                        // particular Up must remain disabled at the root.
                        let enabled = !open
                            && widget
                                .downcast_ref::<gtk::Button>()
                                .and_then(|b| b.action_name())
                                .is_none_or(|name| {
                                    name.strip_prefix("win.")
                                        .is_none_or(|key| actions.is_action_enabled(key))
                                });
                        widget.set_sensitive(enabled);
                    }
                    search.toggle.set_sensitive(!open);
                    focus_filter.set_enabled(!open);
                }
            ),
        )
    }

    fn folder_visibility(
        &self,
        layout: &Layout,
    ) -> impl Fn(Option<gtk::ListView>) + Clone + 'static + use<> {
        let Layout {
            files,
            result_count,
            ..
        } = layout;
        let Self {
            actions, directory, ..
        } = self;
        // Navigation and leaving a search can independently change availability.
        let update_actions = glib::clone!(
            #[weak]
            files,
            #[weak]
            actions,
            move |directory: &Directory| {
                let visible = files.get_visible();
                let access = directory.capabilities();
                let local = visible && access.backend == Backend::Native;
                let selected = visible && directory.selection_model().has_selection();
                let trash = visible
                    && directory.is_trash()
                    && directory.file().is_some_and(|f| f.parent().is_none());
                for (names, enabled) in [
                    (
                        &[
                            "select-pattern",
                            "invert-selection",
                            "sort-order",
                            "filter-mode",
                            "filter-kind",
                        ][..],
                        visible,
                    ),
                    (
                        &["clear-filters"][..],
                        visible
                            && (directory.is_filtered()
                                || directory.filter_options() != Default::default()),
                    ),
                    (
                        &["rename", "new-folder"][..],
                        visible && access.allows(Action::Modify),
                    ),
                    (
                        &["copy-files-to"][..],
                        selected && access.allows(Action::Copy),
                    ),
                    (
                        &["move-files-to"][..],
                        selected && access.allows(Action::Modify),
                    ),
                    (
                        &["browse-archive"][..],
                        visible && access.allows(Action::BrowseArchive),
                    ),
                    (
                        &[
                            "move-to-trash",
                            "compress",
                            "extract",
                            "extract-here",
                            "find-duplicates",
                            "open-terminal",
                        ][..],
                        local,
                    ),
                    (
                        &[
                            "restore-trash",
                            "restore-trash-to",
                            "empty-trash",
                            "discard-trash",
                        ][..],
                        trash,
                    ),
                ] {
                    for name in names {
                        if let Some(action) = actions
                            .lookup_action(name)
                            .and_downcast::<gio::SimpleAction>()
                        {
                            action.set_enabled(enabled);
                        }
                    }
                }
            }
        );
        directory.watch_folder(update_actions.clone());
        directory.connect_status_notify(update_actions.clone());
        directory.connect_read_only_notify(update_actions.clone());
        let had_selection = std::cell::Cell::new(self.selection.has_selection());
        self.selection.connect_selection_changed(glib::clone!(
            #[weak]
            directory,
            #[strong]
            update_actions,
            move |selection, _, _| {
                let selected = selection.has_selection();
                if had_selection.replace(selected) != selected {
                    update_actions(&directory);
                }
            }
        ));
        glib::clone!(
            #[weak]
            files,
            #[weak]
            result_count,
            #[weak]
            directory,
            move |list: Option<gtk::ListView>| {
                files.set_visible(list.is_none());
                crate::footer::show_results(&result_count, list);
                update_actions(&directory);
            }
        )
    }
}
