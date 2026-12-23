mod history;
mod recovery;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gtk::{gio, glib, prelude::*};

use crate::{
    Directory,
    jobs::{JobId, JobSnapshot, Jobs, Operation, Phase},
};

/// Keep a single application hold per submitting window while its work drains.
/// Closing the last window must still let the worker finish or clean up.
pub(super) fn track(app: &gtk::Application, jobs: &Jobs, holding: &Rc<Cell<bool>>) {
    if holding.replace(true) {
        return;
    }
    let guard = app.hold();
    let jobs = jobs.clone();
    let holding = holding.clone();
    let mut updates = jobs.subscribe();
    glib::spawn_future_local(async move {
        while !jobs.is_idle() && updates.next().await.is_some() {}
        holding.set(false);
        drop(guard);
    });
}

pub(super) fn install(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    controls: &gtk::Box,
    jobs: &Jobs,
    list: &gtk::ListView,
    directory: &Directory,
) {
    let button = recovery::button();
    controls.append(&button);
    let holding = Rc::new(Cell::new(false));
    let panel_hold = holding.clone();
    let queue = jobs.clone();
    button.set_create_popup_func(move |button| {
        if button.popover().is_none() {
            button.set_popover(Some(&panel(&queue, &panel_hold)));
        }
    });

    let show = gio::SimpleAction::new("operations", None);
    show.connect_activate(glib::clone!(
        #[weak]
        button,
        move |_, _| button.popup()
    ));
    actions.add_action(&show);
    app.set_accels_for_action("win.operations", &["<Control>j"]);

    let copy = gio::SimpleAction::new("copy-files-to", None);
    crate::trash_ui::install(window, actions, list, directory, jobs, holding.clone());
    crate::archive::install(window, actions, directory, jobs, holding.clone());
    let jobs = jobs.clone();
    copy.connect_activate(glib::clone!(
        #[weak]
        window,
        #[weak]
        app,
        #[weak]
        button,
        #[weak]
        directory,
        move |_, _| {
            let local = directory.selected_paths(&directory.selection_model().selection());
            let remote = if local.is_none() && crate::network::remote(&directory) {
                crate::network::selection(&directory)
            } else {
                None
            };
            if local.as_ref().is_none_or(|v| v.len() == 0) && remote.is_none() {
                return;
            }
            let chooser = gtk::FileChooserNative::new(
                Some("Copy files to a folder"),
                Some(&window),
                gtk::FileChooserAction::SelectFolder,
                Some("Copy"),
                Some("Cancel"),
            );
            chooser.set_modal(true);
            let _ = chooser.set_current_folder(directory.file().as_ref());
            let jobs = jobs.clone();
            let holding = holding.clone();
            glib::spawn_future_local(async move {
                let answer = chooser.run_future().await;
                let folder = chooser.file();
                chooser.destroy();
                if answer != gtk::ResponseType::Accept {
                    return;
                }
                if let Some(dest) = &folder
                    && (!dest.is_native() || remote.is_some())
                {
                    let files =
                        remote.unwrap_or_else(|| local.unwrap().map(gio::File::for_path).collect());
                    crate::network::submit(window.upcast_ref(), files, dest.clone(), false);
                    return;
                }
                let Some(files) = local else { return };
                let result = folder
                    .and_then(|f| f.path())
                    .ok_or_else(|| "Choose a folder on the local filesystem.".to_owned())
                    .and_then(|destination| {
                        jobs.enqueue_guarded_transfer(
                            files,
                            destination,
                            crate::transfer::Action::Copy,
                            crate::transfer::DestinationGuard::interactive(window.upcast_ref()),
                        )
                        .map_err(|e| e.to_string())
                    });
                match result {
                    Ok(_) => {
                        track(&app, &jobs, &holding);
                        button.popup();
                    }
                    Err(message) => {
                        let dialog = gtk::MessageDialog::builder()
                            .transient_for(&window)
                            .modal(true)
                            .text("Could not start the copy")
                            .secondary_text(message)
                            .buttons(gtk::ButtonsType::Close)
                            .build();
                        dialog.connect_response(|dialog, _| dialog.close());
                        dialog.present();
                    }
                }
            });
        }
    ));
    actions.add_action(&copy);
}

fn panel(jobs: &Jobs, holding: &Rc<Cell<bool>>) -> gtk::Popover {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(10)
        .margin_end(10)
        .margin_top(10)
        .margin_bottom(10)
        .build();
    let heading = gtk::Label::new(Some("File Operations"));
    heading.add_css_class("heading");
    content.append(&heading);
    let undo = crate::undo::button(jobs);
    let redo = crate::undo::redo_button(jobs);
    let history = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    history.append(&undo.widget);
    history.append(&redo.widget);
    history.append(&history::button(jobs));
    content.append(&history);
    content.append(&recovery::preference());
    let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let empty = gtk::Label::new(Some("No local jobs to show"));
    list.append(&crate::network::panel());
    list.append(&recovery::panel(jobs, holding));
    list.append(&empty);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .min_content_width(290)
        .max_content_height(350)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    content.append(&scroll);
    let popover = gtk::Popover::builder().child(&content).build();
    let task = Rc::new(RefCell::new(None::<glib::JoinHandle<()>>));
    let queue = jobs.clone();
    let running = task.clone();
    let hidden_list = list.clone();
    let hidden_empty = empty.clone();
    let holding = holding.clone();
    popover.connect_map(move |_| {
        let holding = holding.clone();
        let queue = queue.clone();
        let list = list.clone();
        let empty = empty.clone();
        let undo = undo.clone();
        let redo = redo.clone();
        let mut updates = queue.subscribe();
        let handle = glib::spawn_future_local(async move {
            let mut rows = Vec::<(JobId, JobRow)>::new();
            let mut focus_first = true;
            while updates.next().await.is_some() {
                undo.update(&queue);
                redo.update(&queue);
                let snapshots = queue.snapshots();
                empty.set_visible(snapshots.is_empty());
                // Job IDs increase on submission. After dismissals, the old
                // rows still form a prefix of the new snapshot sequence.
                let mut incoming = snapshots.iter().peekable();
                rows.retain(|(id, row)| {
                    if let Some(snapshot) = incoming.next_if(|snapshot| snapshot.id == *id) {
                        row.update(snapshot);
                        true
                    } else {
                        list.remove(&row.widget);
                        false
                    }
                });
                for snapshot in incoming {
                    let row = JobRow::new(&queue, snapshot, &holding);
                    list.append(&row.widget);
                    row.update(snapshot);
                    rows.push((snapshot.id, row));
                }
                // GTK initially sees an empty popover while the first snapshot
                // arrives. Give its first available action keyboard focus once.
                if focus_first
                    && let Some((_, row)) = rows.iter().find(|(_, row)| row.action.is_sensitive())
                {
                    focus_first = false;
                    row.action.grab_focus();
                }
            }
        });
        running.replace(Some(handle));
    });
    popover.connect_unmap(move |_| {
        if let Some(handle) = task.take() {
            handle.abort();
        }
        while let Some(row) = hidden_empty.next_sibling() {
            hidden_list.remove(&row);
        }
        hidden_empty.set_visible(true);
    });
    popover
}

struct JobRow {
    widget: gtk::Box,
    progress: gtk::Label,
    action: gtk::Button,
    failures: gtk::Button,
    retry: Option<gtk::Button>,
    phase: Rc<Cell<Phase>>,
    failed: Rc<Cell<usize>>,
}

impl JobRow {
    fn new(jobs: &Jobs, snapshot: &JobSnapshot, holding: &Rc<Cell<bool>>) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let heading = match &snapshot.operation {
            Operation::CopyTo(path) => format!("Copy to {}", glib::filename_display_name(path)),
            Operation::MoveTo(path) => format!("Move to {}", glib::filename_display_name(path)),
            Operation::Duplicate => "Duplicate".to_owned(),
            Operation::CreateLinks => "Create symbolic links".to_owned(),
            Operation::Compress(path) => {
                format!("Compress to {}", glib::filename_display_name(path))
            }
            Operation::Extract(path) => format!("Extract to {}", glib::filename_display_name(path)),
            Operation::SaveArchive(path) => format!("Save {}", glib::filename_display_name(path)),
            Operation::TestArchive(path) => format!("Test {}", glib::filename_display_name(path)),
            Operation::ConvertTo(path) => {
                format!("Convert image to {}", glib::filename_display_name(path))
            }
            Operation::Trash => "Move to Trash".to_owned(),
            Operation::Restore => "Restore from Trash".to_owned(),
            Operation::DiscardTrash => "Delete from Trash".to_owned(),
            Operation::Rename => "Bulk Rename".to_owned(),
            Operation::Undo => "Undo".to_owned(),
            Operation::Redo => "Redo".to_owned(),
        };
        let title = gtk::Label::builder()
            .label(&heading)
            .xalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .tooltip_text(&heading)
            .build();
        widget.append(&title);
        let progress = gtk::Label::builder().xalign(0.).build();
        widget.append(&progress);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let action = gtk::Button::with_label("Cancel");
        let phase = Rc::new(Cell::new(snapshot.phase));
        let id = snapshot.id;
        let queue = jobs.clone();
        let current = phase.clone();
        action.connect_clicked(move |_| match current.get() {
            Phase::Finished => {
                queue.dismiss(id);
            }
            _ => {
                queue.cancel(id);
            }
        });
        buttons.append(&action);
        let failures = gtk::Button::with_label("View Errors");
        let failed = Rc::new(Cell::new(0));
        let count = failed.clone();
        let queue = jobs.clone();
        failures.connect_clicked(move |button| {
            if let Some(window) = button.root().and_downcast::<gtk::Window>() {
                show_errors(&window, &queue, id, count.get());
            }
        });
        buttons.append(&failures);
        let copy = matches!(snapshot.operation, Operation::CopyTo(_));
        let archive = matches!(
            snapshot.operation,
            Operation::Extract(_) | Operation::Compress(_)
        );
        let retry = (copy || archive).then(|| {
            let retry = gtk::Button::with_label("Retry Failed");
            let queue = jobs.clone();
            let holding = holding.clone();
            retry.connect_clicked(move |button| {
                let Some(window) = button.root().and_downcast::<gtk::ApplicationWindow>() else {
                    return;
                };
                let result = if copy {
                    queue.retry_copy(id)
                } else {
                    queue.retry_archive(id)
                };
                match result {
                    Ok(_) => {
                        if let Some(app) = window.application() {
                            track(&app, &queue, &holding);
                        }
                    }
                    Err(error) => {
                        let dialog = gtk::MessageDialog::builder()
                            .transient_for(&window)
                            .modal(true)
                            .text(if copy {
                                "Could not retry the copy"
                            } else {
                                "Could not retry the archive operation"
                            })
                            .secondary_text(error.to_string())
                            .buttons(gtk::ButtonsType::Close)
                            .build();
                        dialog.connect_response(|d, _| d.close());
                        dialog.present();
                    }
                }
            });
            buttons.append(&retry);
            retry
        });
        widget.append(&buttons);
        Self {
            widget,
            progress,
            action,
            failures,
            retry,
            phase,
            failed,
        }
    }

    fn update(&self, snapshot: &JobSnapshot) {
        let state = match snapshot.phase {
            Phase::Queued => "Queued",
            Phase::Running => "Running",
            Phase::Cancelling => "Cancelling",
            Phase::Finished if snapshot.cancelled => "Cancelled",
            Phase::Finished => "Finished",
        };
        let verb = match snapshot.operation {
            Operation::CopyTo(_) => "copied",
            Operation::MoveTo(_) => "moved",
            Operation::Duplicate => "duplicated",
            Operation::CreateLinks => "linked",
            Operation::Compress(_) => "compressed",
            Operation::Extract(_) => "extracted",
            Operation::SaveArchive(_) => "saved",
            Operation::TestArchive(_) => "tested",
            Operation::ConvertTo(_) => "converted",
            Operation::Trash => "trashed",
            Operation::Restore => "restored",
            Operation::DiscardTrash => "deleted",
            Operation::Rename => "renamed",
            Operation::Undo => "undone",
            Operation::Redo => "redone",
        };
        let mut message = format!(
            "{state} · {} of {} {verb} · {} failed",
            snapshot.completed, snapshot.total, snapshot.failed,
        );
        if snapshot.skipped > 0 {
            use std::fmt::Write;
            let _ = write!(
                message,
                "\n{} skipped during conflict review",
                snapshot.skipped
            );
        }
        if snapshot.undo_omitted > 0 {
            use std::fmt::Write;
            let _ = write!(message, "\nExcluded from Undo: {}", snapshot.undo_omitted);
        }
        if snapshot.recovery_unavailable {
            message.push_str("\nInterruption record unavailable");
        }
        if snapshot.cancelled && matches!(snapshot.operation, Operation::CopyTo(_)) {
            let skipped = snapshot.total.saturating_sub(
                snapshot.completed
                    + snapshot.failed
                    + snapshot.skipped
                    + usize::from(snapshot.interrupted_copy),
            );
            if skipped > 0 {
                use std::fmt::Write;
                let _ = write!(message, "\n{skipped} skipped · select again to copy");
            }
        }
        if let Some(summary) = snapshot.archive_progress {
            use std::fmt::Write;
            let _ = write!(
                message,
                "\n{} entries · {} processed",
                summary.members,
                glib::format_size(summary.bytes)
            );
        } else if let Some((copied, size)) = snapshot.current_bytes {
            use std::fmt::Write;
            let _ = write!(
                message,
                "\nCurrent file: {} of {}",
                glib::format_size(copied),
                glib::format_size(size)
            );
        }
        self.progress.set_label(&message);
        self.phase.set(snapshot.phase);
        self.action.set_label(if snapshot.phase == Phase::Finished {
            "Dismiss"
        } else {
            "Cancel"
        });
        self.action
            .set_sensitive(snapshot.phase != Phase::Cancelling);
        if let Some(retry) = &self.retry {
            retry.set_visible(
                snapshot.retry_archive
                    || (matches!(snapshot.operation, Operation::CopyTo(_))
                        && (snapshot.failed > 0 || snapshot.interrupted_copy)
                        && snapshot.phase == Phase::Finished),
            );
            retry.set_label(match (snapshot.interrupted_copy, snapshot.failed) {
                (true, 0) => "Retry Interrupted Item",
                (true, _) => "Retry Failed and Interrupted",
                (false, _) => "Retry Failed",
            });
        }
        self.failed.set(snapshot.failed + snapshot.skipped);
        self.failures.set_visible(self.failed.get() != 0);
        self.failures.set_label(if snapshot.skipped > 0 {
            "View Details"
        } else {
            "View Errors"
        });
    }
}

fn show_errors(parent: &gtk::Window, jobs: &Jobs, id: JobId, count: usize) {
    const PAGE: usize = 10;
    let dialog = gtk::Dialog::builder()
        .title("File operation errors")
        .transient_for(parent)
        .modal(true)
        .default_width(460)
        .build();
    let previous = dialog.add_button("Previous", gtk::ResponseType::Other(1));
    let next = dialog.add_button("Next", gtk::ResponseType::Other(2));
    dialog.add_button("Close", gtk::ResponseType::Close);
    let details = gtk::Label::builder()
        .xalign(0.)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&details)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(350)
        .propagate_natural_height(true)
        .build();
    dialog.content_area().append(&scroll);
    let queue = jobs.clone();
    let render = move |start| {
        let errors = queue.errors(id, start, PAGE);
        let text = errors
            .iter()
            .map(|(path, message)| format!("{} — {message}", glib::filename_display_name(path)))
            .collect::<Vec<_>>()
            .join("\n");
        details.set_text(&text);
        previous.set_sensitive(start > 0);
        next.set_sensitive(start + PAGE < count);
    };
    render(0);
    let start = Cell::new(0usize);
    dialog.connect_response(move |dialog, answer| {
        let page = match answer {
            gtk::ResponseType::Other(1) => start.get().saturating_sub(PAGE),
            gtk::ResponseType::Other(2) => (start.get() + PAGE).min(count.saturating_sub(1)),
            _ => {
                dialog.close();
                return;
            }
        };
        start.set(page);
        render(page);
    });
    dialog.present();
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify_panel;
