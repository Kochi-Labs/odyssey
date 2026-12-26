//! Page-local history, activation and asynchronous file reveal.
use super::{Controls, PageSetup, tool_button};
use crate::i18n::tr;
use crate::{Directory, context_menu::FileMenu, edit, history::FolderHistory, open_with, places};
use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, rc::Rc};

pub(super) struct Navigation {
    pub(super) title: gtk::Label,
    pub(super) back: gio::SimpleAction,
    pub(super) forward: gio::SimpleAction,
}

impl PageSetup<'_> {
    pub(super) fn install_activation(&self) {
        let Self {
            list,
            directory,
            status,
            history,
            ..
        } = self;
        list.connect_activate(glib::clone!(
            #[strong]
            directory,
            #[strong]
            status,
            #[strong]
            history,
            move |list, pos| {
                if let Some(info) = list
                    .model()
                    .and_then(|model| model.item(pos))
                    .and_downcast::<gio::FileInfo>()
                {
                    if !directory.may_open(pos) {
                        directory.set_status_text("Permission denied. This item cannot be read.");
                        return;
                    }
                    if info.file_type() == gio::FileType::Directory
                        && !directory.is_trash()
                        && list
                            .activate_action("columns.enter", Some(&pos.to_variant()))
                            .is_ok()
                    {
                        return;
                    }
                    if info.file_type() == gio::FileType::Directory && !directory.is_trash() {
                        history.borrow_mut().activated(pos);
                    }
                    if info.file_type() == gio::FileType::Regular
                        && crate::archive::can_browse(&directory, pos)
                        && list
                            .activate_action("win.open-archive-at", Some(&pos.to_variant()))
                            .is_ok()
                    {
                        return;
                    }
                    activate_entry(&info, &directory, &status);
                }
            }
        ));
        // Counts belong to the optional summary. Keep errors and warnings
        // available even when the user hides it.
        status.set_label(&directory.status_message());
        directory.connect_status_notify(glib::clone!(
            #[weak]
            status,
            move |dir| status.set_label(&dir.status_message())
        ));
    }

    pub(super) fn navigation(&self, controls: &gtk::Box) -> Navigation {
        let Self {
            directory, history, ..
        } = self;
        let back = history_action("back", history.clone(), directory, FolderHistory::back);
        let forward = history_action(
            "forward",
            history.clone(),
            directory,
            FolderHistory::forward,
        );
        let history_buttons = gtk::Box::builder().css_classes(["od-navigation"]).build();
        crate::customize::navigation(&history_buttons);
        controls.append(&history_buttons);
        self.app.set_accels_for_action("win.up", &["<Alt>Up"]);
        for (label, icon, name, accel) in [
            (tr("Back"), "finder-back", "win.back", "<Alt>Left"),
            (tr("Forward"), "finder-forward", "win.forward", "<Alt>Right"),
        ] {
            self.app.set_accels_for_action(name, &[accel]);
            let button: gtk::Button = tool_button(&label, icon);
            button.set_action_name(Some(name));
            history_buttons.append(&button);
        }

        let up = gio::SimpleAction::new("up", None);
        up.connect_activate(glib::clone!(
            #[strong]
            directory,
            #[strong]
            history,
            move |_, _| {
                if let Some(folder) = directory.file()
                    && let Some(parent) = folder.parent()
                {
                    history.borrow_mut().up(&folder);
                    directory.open(&parent);
                }
            }
        ));
        self.actions.add_action(&up);
        // Keep the plain tab/window title independent of the linked path markup.
        let title = gtk::Label::builder()
            .css_classes(["od-window-title"])
            .xalign(0.)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let home = glib::home_dir();
        directory.watch_folder(glib::clone!(
            #[strong]
            history,
            #[weak]
            up,
            #[weak]
            title,
            #[weak]
            back,
            #[weak]
            forward,
            move |directory| {
                if let Some(folder) = directory.file() {
                    let library = places::library::title(&folder);
                    if let Some(name) = library {
                        title.set_label(name);
                    } else if folder.has_uri_scheme("trash") {
                        title.set_label(&tr("Trash"));
                    } else if !folder.is_native() {
                        let name = folder
                            .basename()
                            .filter(|name| name.file_name().is_some())
                            .map(glib::filename_display_name)
                            .unwrap_or_else(|| {
                                places::library::label_for_uri(&folder.uri()).into()
                            });
                        title.set_label(&name);
                    } else if let Some(path) = folder.path() {
                        if path.parent().is_none() {
                            title.set_label(&tr("File System"));
                        } else if path == home {
                            title.set_label(&tr("Home"));
                        } else {
                            title.set_label(&glib::filename_display_basename(&path));
                        }
                    }
                    let mut history = history.borrow_mut();
                    history.visit(&folder);
                    back.set_enabled(history.can_go_back());
                    forward.set_enabled(history.can_go_forward());
                    up.set_enabled(library.is_none() && folder.parent().is_some());
                }
            }
        ));
        Navigation {
            title,
            back,
            forward,
        }
    }

    pub(super) fn reveal_file(
        &self,
        controls: &Controls,
        rows: &Rc<FileMenu>,
    ) -> impl Fn(&gio::File) + Clone + 'static + use<> {
        let Self {
            list, directory, ..
        } = self;
        let Controls {
            toolbar,
            hidden,
            view,
            ..
        } = controls;
        glib::clone!(
            #[weak]
            toolbar,
            #[weak]
            directory,
            #[weak]
            list,
            #[weak]
            hidden,
            #[weak]
            view,
            #[strong]
            rows,
            move |file: &gio::File| {
                let Some(folder) = file.parent() else { return };
                let Some(name) = file.basename() else { return };
                let rows = rows.clone();
                // A disconnected visit can wait indefinitely for Retry. It must
                // not keep a closed pane or its toolbar alive.
                let list = list.downgrade();
                let hidden = hidden.downgrade();
                let toolbar = toolbar.downgrade();
                let view = Rc::downgrade(&view);
                directory.open_then(&folder, move |directory| {
                    let (Some(list), Some(hidden)) = (list.upgrade(), hidden.upgrade()) else {
                        return;
                    };
                    // Opening the current folder skips loading, leaving any previous
                    // status message in place until the next scan.
                    if directory.is_ready() {
                        directory.update_count();
                    }

                    edit::reveal_with_focus(
                        directory,
                        &list,
                        &hidden,
                        name,
                        (!directory.is_local()).then_some("Requested item unavailable"),
                        move |list, pos| {
                            let Some(view) = view.upgrade() else {
                                return;
                            };
                            let widget = view.file_widget(list);
                            if widget.is_mapped()
                                && toolbar.upgrade().is_some_and(|bar| bar.is_mapped())
                            {
                                view.file_rows(&rows).focus_position(widget, pos);
                            }
                        },
                    );
                });
            }
        )
    }
}

fn activate_entry(info: &gio::FileInfo, directory: &Directory, status: &gtk::Label) {
    if directory.is_trash() {
        status.set_label("Restore this item to open it.");
        return;
    }
    let Some(file) = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
    else {
        return;
    };
    match info.file_type() {
        gio::FileType::Directory => directory.open(&file),
        gio::FileType::Regular => {
            let status = status.downgrade();
            let directory = directory.downgrade();
            let folder = file.parent();
            let name = info.display_name();
            glib::spawn_future_local(async move {
                let result = async {
                    if !file.is_native() {
                        if let Some(parent) = status
                            .upgrade()
                            .and_then(|s| s.root())
                            .and_downcast::<gtk::Window>()
                        {
                            return open_with::open_remote(&parent, &file).await;
                        }
                        return Ok(());
                    }
                    gio::AppInfo::launch_default_for_uri_future(
                        &file.uri(),
                        None::<&gio::AppLaunchContext>,
                    )
                    .await
                }
                .await;
                if result.is_ok() && file.is_native() {
                    places::library::remember(&file);
                }
                if let (Err(error), Some(status), Some(directory), Some(folder)) =
                    (result, status.upgrade(), directory.upgrade(), folder)
                    && directory
                        .file()
                        .is_some_and(|current| current.equal(&folder))
                    && !directory.has_error()
                {
                    status.set_label(&format!("Could not open {name}: {error}"));
                }
            });
        }
        _ => status.set_label("This type of file cannot be opened here."),
    }
}

fn history_action(
    name: &str,
    history: Rc<RefCell<FolderHistory>>,
    directory: &Directory,
    step: fn(&mut FolderHistory) -> Option<&gio::File>,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.set_enabled(false);
    action.connect_activate(glib::clone!(
        #[weak]
        directory,
        move |_, _| {
            let target = step(&mut history.borrow_mut()).cloned();
            if let Some(folder) = target {
                directory.open(&folder);
            }
        }
    ));
    action
}
