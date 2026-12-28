mod history;
pub(super) mod recovery;
mod sections;

use crate::i18n::tr;
use sections::{Group, Sections};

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
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    controls: &gtk::Box,
    jobs: &Jobs,
    list: &gtk::ListView,
    directory: &Directory,
    #[cfg(feature = "trash-animation")] motion: crate::trash_ui::motion::Source,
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

    crate::trash_ui::install(
        window,
        actions,
        list,
        directory,
        jobs,
        holding.clone(),
        #[cfg(feature = "trash-animation")]
        motion,
    );
    crate::archive::install(window, actions, directory, jobs, holding.clone());
    crate::transfer_ui::chooser::install(window, actions, directory, &button, jobs, holding);
}

fn panel(jobs: &Jobs, holding: &Rc<Cell<bool>>) -> gtk::Popover {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(10)
        .margin_end(10)
        .margin_top(10)
        .margin_bottom(10)
        .build();
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let heading = gtk::Label::new(Some(&tr("File Operations")));
    heading.add_css_class("heading");
    heading.set_xalign(0.);
    heading.set_hexpand(true);
    heading.set_wrap(true);
    header.append(&heading);
    let settings = gtk::ToggleButton::new();
    settings.set_icon_name("preferences-system-symbolic");
    settings.add_css_class("flat");
    settings.set_tooltip_text(Some(&tr("Operation settings")));
    crate::accessibility::set_label(settings.upcast_ref(), &tr("Operation settings"));
    header.append(&settings);
    content.append(&header);
    let preference = recovery::preference();
    settings
        .bind_property("active", &preference, "visible")
        .sync_create()
        .build();
    content.append(&preference);
    // Keep empty remote/recovery observers mapped without allocating
    // inter-section spacing until they actually contain rows.
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let sections = Sections::new(
        &list,
        crate::network::panel(),
        recovery::panel(jobs, holding),
    );
    content.append(&list);
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let undo = crate::undo::button(jobs);
    let redo = crate::undo::redo_button(jobs);
    for button in [&undo.widget, &redo.widget] {
        button
            .bind_property("sensitive", button, "visible")
            .sync_create()
            .build();
        content.append(button);
    }
    let history = history::button(jobs);
    history.add_css_class("flat");
    content.append(&history);

    // Constrain all controls together. A review, translated action or
    // long destination can never push a footer outside the viewport.
    let scroll = gtk::ScrolledWindow::builder()
        .child(&content)
        .width_request(338)
        .max_content_height(354)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let popover = gtk::Popover::builder()
        .halign(gtk::Align::End)
        .child(&scroll)
        .build();
    crate::undo::install(&popover, jobs);
    let task = Rc::new(RefCell::new(None::<glib::JoinHandle<()>>));
    let queue = jobs.clone();
    let running = task.clone();
    let hidden_sections = sections.clone();
    let holding = holding.clone();
    popover.connect_show(move |popover| {
        if let Some(window) = popover.root().and_downcast::<gtk::Window>() {
            scroll.set_width_request((window.width() - 60).clamp(230, 338));
            scroll.set_max_content_height((window.height() - 120).clamp(160, 460));
        }
    });
    popover.connect_map(move |_| {
        let holding = holding.clone();
        let queue = queue.clone();
        let sections = sections.clone();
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
                let mut successes = 0;
                let mut restore = None;
                // Job IDs increase on submission. After dismissals, the old
                // rows still form a prefix of the new snapshot sequence.
                let mut incoming = snapshots.iter().peekable();
                rows.retain(|(id, row)| {
                    if let Some(snapshot) = incoming.next_if(|snapshot| snapshot.id == *id) {
                        let group = Group::of(snapshot);
                        successes += usize::from(group == Group::Completed);
                        restore = sections.place(&row.widget, group).or(restore.take());
                        row.update(snapshot);
                        true
                    } else {
                        if let Some(parent) = row.widget.parent().and_downcast::<gtk::Box>() {
                            parent.remove(&row.widget);
                        }
                        false
                    }
                });
                for snapshot in incoming {
                    let row = JobRow::new(&queue, snapshot, &holding);
                    let group = Group::of(snapshot);
                    successes += usize::from(group == Group::Completed);
                    let _ = sections.place(&row.widget, group);
                    row.update(snapshot);
                    rows.push((snapshot.id, row));
                }
                sections.refresh(rows.len(), successes);
                if let Some(control) = restore {
                    control.grab_focus();
                }
                // GTK initially sees an empty popover while the first snapshot
                // arrives. Give its first available action keyboard focus once.
                if std::mem::take(&mut focus_first)
                    && let Some((_, row)) = rows.iter().find(|(_, row)| {
                        row.action.is_sensitive() && !matches!(row.phase.get(), Phase::Finished)
                    })
                {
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
        hidden_sections.clear();
        settings.set_active(false);
    });
    popover
}

struct JobRow {
    widget: gtk::Box,
    progress: gtk::Label,
    meter: gtk::ProgressBar,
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
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = match snapshot.operation {
            Operation::Trash | Operation::DiscardTrash => "user-trash-symbolic",
            Operation::Restore | Operation::Undo => "edit-undo-symbolic",
            Operation::Redo => "edit-redo-symbolic",
            Operation::Rename => "document-edit-symbolic",
            Operation::Compress(_)
            | Operation::Extract(_)
            | Operation::SaveArchive(_)
            | Operation::TestArchive(_) => "package-x-generic-symbolic",
            Operation::MoveTo(_) => "go-next-symbolic",
            Operation::ConvertTo(_) => "image-x-generic-symbolic",
            Operation::CreateLinks => "emblem-symbolic-link-symbolic",
            Operation::CopyTo(_) | Operation::Duplicate => "edit-copy-symbolic",
        };
        heading.append(&gtk::Image::from_icon_name(icon));
        heading.append(&title);
        widget.append(&heading);
        let meter = gtk::ProgressBar::new();
        crate::accessibility::set_label(meter.upcast_ref(), title.text().as_str());
        widget.append(&meter);
        let progress = gtk::Label::builder()
            .xalign(0.)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        widget.append(&progress);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        widget.append(&buttons);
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
            widget.append(&retry);
            retry
        });
        for button in [&action, &failures].into_iter().chain(retry.iter()) {
            crate::accessibility::action_context(button, &title, &progress);
        }
        Self {
            widget,
            progress,
            meter,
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
            "{state} · {} of {} {verb}",
            snapshot.completed, snapshot.total,
        );
        if let Some(name) = &snapshot.item_name {
            use std::fmt::Write;
            let _ = write!(
                message,
                " · {:?}",
                glib::filename_display_name(name.as_ref()).as_str()
            );
        }
        if snapshot.failed > 0 {
            use std::fmt::Write;
            let _ = write!(message, " · {} failed", snapshot.failed);
        }
        if let Some(fraction) = meter_fraction(snapshot) {
            self.meter.set_fraction(fraction);
            self.meter.set_visible(true);
        } else {
            self.meter.set_visible(false);
        }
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
        if snapshot.failed > 0 || Group::of(snapshot) == Group::Attention {
            self.progress.add_css_class("warning");
        } else {
            self.progress.remove_css_class("warning");
        }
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

// A byte counter can reset for each nested file. In a batch, only the
// number of processed top-level items measures progress across the job.
fn meter_fraction(job: &JobSnapshot) -> Option<f64> {
    if job.phase != Phase::Running {
        return None;
    }
    if job.total > 1 {
        let processed = job.completed + job.failed + job.skipped;
        return Some(processed.min(job.total) as f64 / job.total as f64);
    }
    let (done, size) = job.current_bytes?;
    (size > 0).then(|| done.min(size) as f64 / size as f64)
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
