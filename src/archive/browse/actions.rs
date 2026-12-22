//! Install an archive session only in the pane that opened it. The ordinary
//! folder remains mounted, including its selection, scroll position and history.
use super::{Action, Format, dialog::Pane};
use crate::{Directory, jobs::Jobs};
use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

fn archive_path(dir: &Directory, pos: u32) -> Option<PathBuf> {
    if !dir.capabilities().allows(Action::BrowseArchive)
        || !dir.is_regular_file_at(pos)
        || !dir.may_open(pos)
    {
        return None;
    }
    let path = dir.file_at(pos)?.path()?;
    Format::of(&path).ok()?;
    Some(path)
}

pub(crate) fn can_browse(dir: &Directory, pos: u32) -> bool {
    archive_path(dir, pos).is_some()
}

struct Active {
    pane: Rc<Pane>,
    hidden: Vec<glib::WeakRef<gtk::Widget>>,
    saved: Vec<gio::Action>,
}

pub(crate) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
    jobs: &Jobs,
    host: &gtk::Box,
    controls: (&gtk::Box, &gtk::Box, &gtk::ToggleButton),
    list: &gtk::ListView,
) {
    let (toolbar, file_controls, folder_search) = controls;
    let drafts = super::dialog::Drafts::default();
    let active = Rc::new(RefCell::new(None::<Active>));
    let close = glib::clone!(
        #[weak]
        active,
        #[weak]
        host,
        #[weak]
        actions,
        #[weak]
        window,
        #[weak]
        list,
        move || {
            let Some(session) = active.take() else { return };
            session.pane.stop();
            host.remove(&session.pane.root);
            for widget in session.hidden.into_iter().filter_map(|w| w.upgrade()) {
                widget.set_visible(true)
            }
            for old in session.saved {
                if window.lookup_action(&old.name()) == actions.lookup_action(&old.name()) {
                    window.add_action(&old);
                }
                actions.add_action(&old);
            }
            if list.is_mapped() {
                list.grab_focus();
            }
        }
    );
    let leave = close.clone();
    directory.connect_local("leaving", false, move |_| {
        leave();
        None
    });
    let open = glib::clone!(
        #[weak]
        window,
        #[weak]
        directory,
        #[weak]
        actions,
        #[weak]
        host,
        #[weak]
        file_controls,
        #[weak]
        toolbar,
        #[weak]
        folder_search,
        #[strong]
        jobs,
        move |pos| {
            let Some(path) = archive_path(&directory, pos) else {
                return;
            };
            if active.borrow().is_some() {
                return;
            }
            let mut hidden = Vec::new();
            for widget in [
                file_controls.upcast_ref::<gtk::Widget>(),
                folder_search.upcast_ref::<gtk::Widget>(),
            ] {
                if widget.get_visible() {
                    hidden.push(widget.downgrade());
                }
            }
            let mut child = host.first_child();
            while let Some(widget) = child {
                if widget != *toolbar.upcast_ref::<gtk::Widget>() && widget.get_visible() {
                    hidden.push(widget.downgrade());
                }
                child = widget.next_sibling();
            }
            for widget in hidden.iter().filter_map(|w| w.upgrade()) {
                widget.set_visible(false)
            }
            let pane = Pane::new(path, &window, jobs.clone(), drafts.clone(), close.clone());
            if let Some(mode) = actions.action_state("view") {
                pane.command("view", Some(&mode));
            }
            // Hide stale folder operations, including keyboard shortcuts. Swap
            // actions per page so switching tabs also switches the active owner.
            let mut saved = Vec::new();
            for name in actions.list_actions() {
                if matches!(
                    name.as_str(),
                    "operations" | "toggle-places" | "open-archive-at" | "browse-archive"
                ) {
                    continue;
                }
                let Some(old) = actions.lookup_action(&name) else {
                    continue;
                };
                let action = gio::SimpleAction::new(&name, old.parameter_type().as_deref());
                let cmd = name.to_string();
                if matches!(
                    cmd.as_str(),
                    "back"
                        | "up"
                        | "filter"
                        | "show-hidden"
                        | "rename"
                        | "view"
                        | "search-subfolders"
                        | "refresh"
                ) {
                    action.connect_activate(glib::clone!(
                        #[weak]
                        pane,
                        move |_, param| pane.command(&cmd, param)
                    ));
                } else {
                    action.set_enabled(false);
                }
                if window.lookup_action(&name).as_ref() == Some(&old) {
                    window.add_action(&action);
                }
                actions.add_action(&action);
                saved.push(old);
            }
            host.append(&pane.root);
            pane.search.grab_focus();
            active.replace(Some(Active {
                pane,
                hidden,
                saved,
            }));
        }
    );
    let action = gio::SimpleAction::new("browse-archive", None);
    action.connect_activate(glib::clone!(
        #[weak]
        directory,
        #[strong]
        open,
        move |_, _| {
            let selected = directory.selection_model().selection();
            if selected.size() == 1 {
                open(selected.minimum());
            }
        }
    ));
    actions.add_action(&action);
    let by_position = gio::SimpleAction::new("open-archive-at", Some(glib::VariantTy::UINT32));
    by_position.connect_activate(move |_, param| {
        if let Some(pos) = param.and_then(|p| p.get::<u32>()) {
            open(pos)
        }
    });
    actions.add_action(&by_position);
}
