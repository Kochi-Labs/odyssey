//! Actions for selected local entries in either file view.
use std::{cell::Cell, fs, io, path::PathBuf, rc::Rc};

use gtk::{gio, glib, prelude::*};

use crate::{
    Directory,
    i18n::{mark, tr},
    job_ui,
    jobs::Jobs,
    style::dialog as review,
    transfer::siblings::{Kind, Plan},
};

async fn confirm(window: &gtk::Window, title: &str, plan: &Plan) -> bool {
    let dialog = gtk::Dialog::builder()
        .title(title)
        .default_width(window.width().clamp(300, 432))
        .modal(true)
        .transient_for(window)
        .destroy_with_parent(true)
        .build();
    review::button(&dialog, &tr("Cancel"), gtk::ResponseType::Cancel);
    review::button(&dialog, title, gtk::ResponseType::Accept);
    let body = dialog.content_area();
    body.set_spacing(10);
    for margin in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
        body.set_property(margin, 16);
    }
    let description = tr("Review the new names in this folder. Existing items will be skipped.");
    body.append(
        &gtk::Label::builder()
            .label(description.as_str())
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.)
            .build(),
    );
    if plan.limited_undo {
        let message = tr("Undo can cover up to {count} unchanged regular files. Folders and symbolic links are excluded.")
            .replace("{count}", &crate::undo::MAX_ITEMS.to_string());
        let warning = gtk::Label::builder()
            .label(message)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.)
            .build();
        warning.add_css_class("warning");
        body.append(&warning);
    }
    let names = gtk::TextView::builder()
        .editable(false)
        .accepts_tab(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    crate::accessibility::set_label(names.upcast_ref(), &description);
    names.buffer().set_text(&plan.text);
    body.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(96)
            .max_content_height((window.height() - 220).clamp(96, 320))
            .propagate_natural_height(true)
            .vexpand(true)
            .child(&names)
            .build(),
    );
    let response = dialog.run_future().await;
    dialog.close();
    response == gtk::ResponseType::Accept
}

fn target(link: PathBuf) -> io::Result<PathBuf> {
    let parent = link.parent().ok_or(io::ErrorKind::InvalidInput)?;
    // Joining an absolute target replaces the base. Resolve any further
    // symlinks and '..' components with the filesystem, never a shell.
    parent.join(fs::read_link(&link)?).canonicalize()
}

pub(super) fn install(
    body: &gtk::Box,
    directory: &Directory,
    jobs: &Jobs,
    show: impl Fn(&std::path::Path) + Clone + 'static,
) {
    let group = gio::SimpleActionGroup::new();
    let holding = Rc::new(Cell::new(false));
    for (name, title, kind) in [
        ("duplicate", mark("Duplicate"), Kind::Duplicate),
        ("link", mark("Create Symbolic Link"), Kind::Link),
    ] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            body,
            #[weak]
            directory,
            #[strong]
            jobs,
            #[strong]
            holding,
            move |_, _| {
                let selected = directory.selection_model().selection();
                let Some(paths) = directory.selected_paths(&selected) else {
                    return;
                };
                let Some(folder) = directory.file() else {
                    return;
                };
                let Some(path) = folder.path() else {
                    return;
                };
                let jobs = jobs.clone();
                let holding = holding.clone();
                glib::spawn_future_local(async move {
                    let plan = gio::spawn_blocking(move || Plan::prepare(&path, paths, kind))
                        .await
                        .unwrap();
                    let Some(window) = body.root().and_downcast::<gtk::Window>() else {
                        return;
                    };
                    if !body.is_mapped()
                        || !directory.file().is_some_and(|f| f.equal(&folder))
                        || !selected.equals(&directory.selection_model().selection())
                    {
                        return;
                    }
                    let plan = match plan {
                        Ok(plan) => plan,
                        Err(error) => {
                            return directory
                                .set_status_text(&format!("Could not preview names: {error}"));
                        }
                    };
                    if !confirm(&window, &tr(title), &plan).await {
                        return;
                    }
                    let Some(app) = window.application() else {
                        return;
                    };
                    match plan.submit(&jobs) {
                        Ok(_) => {
                            job_ui::track(&app, &jobs, &holding);
                            let _ = body.activate_action("win.operations", None);
                        }
                        Err(error) => directory
                            .set_status_text(&format!("Could not start operation: {error}")),
                    }
                });
            }
        ));
        group.add_action(&action);
    }
    let reveal = gio::SimpleAction::new("show-target", None);
    reveal.connect_activate(glib::clone!(
        #[weak]
        body,
        #[weak]
        directory,
        move |_, _| {
            let selected = directory.selection_model().selection();
            if selected.size() != 1 || !directory.is_symlink_at(selected.minimum()) {
                return;
            }
            let Some(file) = directory
                .file_at(selected.minimum())
                .filter(|f| f.is_native())
            else {
                return;
            };
            let Some(path) = file.path() else { return };
            let show = show.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || target(path)).await.unwrap();
                if !body.is_mapped()
                    || !selected.equals(&directory.selection_model().selection())
                    || !directory
                        .file_at(selected.minimum())
                        .is_some_and(|current| current.equal(&file))
                {
                    return;
                }
                match result {
                    Ok(path) => show(&path),
                    Err(e) if e.raw_os_error() == Some(libc::ELOOP) => directory
                        .set_status_text("Cannot show target. Symbolic link loop detected."),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        directory.set_status_text("Cannot show target. The link target is missing.")
                    }
                    Err(e) => directory.set_status_text(&format!("Could not show target: {e}")),
                }
            });
        }
    ));
    group.add_action(&reveal);
    directory.bind_local_actions(&group);
    body.insert_action_group("siblings", Some(&group));
}

#[cfg(test)]
mod tests;
