use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*};

use crate::{
    i18n::{mark, tr},
    jobs::Jobs,
    local_recovery::{self, Outcome, Review},
};

#[derive(Clone)]
struct Queue {
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
}

type Panel = (glib::WeakRef<gtk::Box>, Queue);

// All tabs share a single reader. A second read would skip records locked by
// the first one. Only mapped panels own records, never their button callbacks.
thread_local! {
    static BUTTONS: RefCell<Vec<glib::WeakRef<gtk::MenuButton>>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<Panel>> = const { RefCell::new(Vec::new()) };
    static RECORDS: RefCell<Vec<Arc<Review>>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static AVAILABLE: Cell<Option<bool>> = const { Cell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

const NORMAL_ICON: &str = "document-open-recent-symbolic";
const NORMAL_TITLE: &str = mark("File Operations (Ctrl+J)");

// Keep the compact toolbar width stable when a review becomes available.
fn indicate_review(button: &gtk::MenuButton, available: bool) {
    let (icon, title) = if available {
        (
            "dialog-warning-symbolic",
            mark("File Operations (Ctrl+J) · Review interrupted operations"),
        )
    } else {
        (NORMAL_ICON, NORMAL_TITLE)
    };
    let title = tr(title);
    button.set_tooltip_text(Some(&title));
    crate::accessibility::set_label(button.upcast_ref(), &title);
    if button.has_property("child") {
        button.set_property("child", crate::finder_icons::image(icon, 19));
    } else {
        button.set_icon_name(icon);
    }
}

pub(super) fn button() -> gtk::MenuButton {
    let button = crate::icon_menu(&tr(NORMAL_TITLE), NORMAL_ICON, NORMAL_ICON);
    BUTTONS.with_borrow_mut(|buttons| {
        buttons.retain(|weak| weak.upgrade().is_some());
        buttons.push(button.downgrade());
    });
    if AVAILABLE.get() == Some(true) {
        indicate_review(&button, true);
    }
    button.connect_map(|_| {
        if !SCHEDULED.replace(true) {
            glib::timeout_add_local_once(Duration::from_millis(500), || {
                if AVAILABLE.get().is_none() && panels().is_empty() {
                    refresh(None);
                }
            });
        }
    });
    button
}

fn announce(available: bool) {
    if AVAILABLE.replace(Some(available)).unwrap_or(false) != available {
        BUTTONS.with_borrow(|buttons| {
            for button in buttons.iter().filter_map(glib::WeakRef::upgrade) {
                indicate_review(&button, available);
            }
        });
    }
}

fn panels() -> Vec<(gtk::Box, Queue)> {
    PANELS.with_borrow(|panels| {
        panels
            .iter()
            .filter_map(|(weak, queue)| Some((weak.upgrade()?, queue.clone())))
            .collect()
    })
}

fn clear(panel: &gtk::Box) {
    while let Some(child) = panel.first_child() {
        panel.remove(&child);
    }
}

pub(super) fn panel(jobs: &Jobs, holding: &Rc<Cell<bool>>) -> gtk::Box {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let queue = Queue {
        jobs: jobs.clone(),
        holding: holding.clone(),
    };
    panel.connect_map(move |panel| {
        PANELS.with_borrow_mut(|panels| panels.push((panel.downgrade(), queue.clone())));
        if RECORDS.with_borrow(Vec::is_empty) {
            refresh(None);
        } else {
            render(panel, &queue, None);
        }
    });
    panel.connect_unmap(|panel| {
        PANELS.with_borrow_mut(|panels| {
            panels.retain(|(weak, _)| weak.upgrade().is_some_and(|p| p != *panel));
            if panels.is_empty() {
                RECORDS.take();
            }
        });
        clear(panel);
    });
    panel
}

enum Decision {
    Dismiss(Arc<Review>),
    KeepBoth(Arc<Review>),
}

fn refresh(dismiss: Option<Decision>) {
    if BUSY.replace(true) {
        return;
    }
    RECORDS.take();
    for (panel, _) in panels() {
        clear(&panel);
    }
    glib::spawn_future_local(async move {
        let mut error = None;
        if let Some(decision) = dismiss
            && !matches!(
                gio::spawn_blocking(move || match decision {
                    Decision::Dismiss(record) => record.discard(),
                    Decision::KeepBoth(record) => record.keep_both(),
                })
                .await,
                Ok(Ok(()))
            )
        {
            error = Some(tr(
                "Could not resolve this record. Check both locations and try again.",
            ));
        }
        if panels().is_empty()
            && let Ok(found) = gio::spawn_blocking(local_recovery::available).await
        {
            announce(found);
        }
        // A panel may have opened while the startup check was in progress.
        if !panels().is_empty() {
            match gio::spawn_blocking(local_recovery::load).await {
                Ok(Ok(records)) => {
                    announce(!records.is_empty());
                    if !panels().is_empty() {
                        RECORDS.replace(records.into_iter().map(Arc::new).collect());
                    }
                }
                _ => error = Some(tr("Could not read interrupted operations.")),
            }
            for (panel, queue) in panels() {
                render(&panel, &queue, error.as_deref());
            }
        }
        BUSY.set(false);
    });
}

fn message() -> gtk::builders::LabelBuilder {
    gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(32)
}

fn label(text: &str) -> gtk::Label {
    message().label(text).build()
}

fn review_button(title: &str) -> gtk::Button {
    let button = gtk::Button::new();
    super::set_action_label(&button, title);
    button
}

fn result_status() -> gtk::Label {
    message()
        .accessible_role(gtk::AccessibleRole::Status)
        .build()
}

fn render(panel: &gtk::Box, queue: &Queue, error: Option<&str>) {
    if let Some(message) = error {
        panel.append(&label(message));
    }
    RECORDS.with_borrow(|records| {
        if records.is_empty() {
            return;
        }
        let heading = label(&tr("Interrupted local operations"));
        heading.add_css_class("heading");
        panel.append(&heading);
        panel.append(&label(&tr(
            "Check the paths before trying again. Dismissing a record leaves your files unchanged.",
        )));
        for record in records {
            let name = record
                .source
                .file_name()
                .unwrap_or(record.source.as_os_str());
            let title = label(&format!("{} · {name:?}", tr(record.operation)));
            title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            title.set_lines(1);
            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
            if let Some(id) = record.job_id() {
                let reference = label(&format!("#{id} · {}/{}", record.ordinal, record.total));
                reference.set_selectable(true);
                body.append(&reference);
            }
            let text = label(&details(
                &record.source,
                record.target.as_deref(),
                record.outcome,
                record.completed,
                record.failed,
                record.total,
            ));
            text.set_selectable(true);
            body.append(&text);
            if record.can_restart() {
                add_restart(&body, queue, record);
            }
            add_move_review(&body, record);
            add_queue_review(&body, record);
            let dismiss = review_button(&tr("Dismiss record"));
            crate::accessibility::action_context(&dismiss, &title, &text);
            let record = Arc::downgrade(record);
            dismiss.connect_clicked(move |_| {
                if let Some(record) = record.upgrade() {
                    refresh(Some(Decision::Dismiss(record)));
                }
            });
            body.append(&dismiss);
            panel.append(
                &gtk::Expander::builder()
                    .label_widget(&title)
                    .child(&body)
                    .build(),
            );
        }
    });
}

fn add_queue_review(body: &gtk::Box, record: &Arc<Review>) {
    let remaining = record.total - record.completed - record.failed - 1;
    if remaining == 0 {
        return;
    }
    if record.pending.is_empty() {
        body.append(&label(&tr("No later paths were recorded.")));
        return;
    }
    let count = record.pending.len();
    let heading = tr("Later paths recorded · {count} of {remaining}")
        .replace("{count}", &count.to_string())
        .replace("{remaining}", &remaining.to_string());
    let expander = gtk::Expander::new(Some(&heading));
    // Keep the compact review cheap and construct long labels only on demand.
    let record = Arc::downgrade(record);
    expander.connect_expanded_notify(move |expander| {
        if !expander.is_expanded() || expander.child().is_some() {
            return;
        }
        let Some(record) = record.upgrade() else {
            return;
        };
        let text = label(&queue_details(&record));
        text.set_selectable(true);
        expander.set_child(Some(&text));
    });
    body.append(&expander);
}

fn queue_details(record: &Review) -> String {
    use std::fmt::Write;
    let mut text = tr("Queue snapshot only. Check each path before trying again.").to_string();
    for (index, item) in record.pending.iter().enumerate() {
        let position = record.completed + record.failed + 2 + index;
        let _ = write!(text, "\n{position}. {:?}", item.source);
        if let Some(target) = &item.rename_to {
            let _ = write!(text, " → {target:?}");
        }
    }
    text
}

fn add_move_review(body: &gtk::Box, record: &Arc<Review>) {
    let Some(item) = &record.cross_drive else {
        return;
    };
    let stage = item.stage(record.target.as_ref().unwrap());
    let stage = label(&format!("{}  {stage:?}", tr("Staging folder")));
    stage.set_selectable(true);
    body.append(&stage);
    let explanation = if item.cleaning {
        tr(
            "The copy was published. Some originals may be missing. Inspect both locations before dismissing.",
        )
    } else {
        tr(
            "Publication may have been interrupted. Inspect both locations and the staging folder. Recovery leaves your files unchanged.",
        )
    };
    let explanation = label(&explanation);
    body.append(&explanation);
    let check = review_button(&tr("Check locations"));
    let status = result_status();
    let keep = review_button(&tr("Keep Both"));
    let compare = review_button(&tr("Compare file contents"));
    crate::accessibility::action_context(&check, &explanation, &status);
    crate::accessibility::action_context(&compare, &explanation, &status);
    crate::accessibility::action_context(&keep, &explanation, &status);
    keep.set_visible(false);
    compare.set_visible(false);
    body.append(&check);
    body.append(&status);
    body.append(&compare);
    body.append(&keep);
    let later = review_button(&tr("Decide Later"));
    later.connect_clicked(|button| {
        if let Some(panel) = button
            .ancestor(gtk::Popover::static_type())
            .and_downcast::<gtk::Popover>()
        {
            panel.popdown();
        }
    });
    body.append(&later);
    let weak = Arc::downgrade(record);
    keep.connect_clicked(move |_| {
        if let Some(record) = weak.upgrade() {
            refresh(Some(Decision::KeepBoth(record)));
        }
    });
    let weak = Arc::downgrade(record);
    let cleaning = item.cleaning;
    connect_comparison(&compare, &check, &status, &keep, record, cleaning);
    check.connect_clicked(move |button| {
        let Some(record) = weak.upgrade() else { return };
        button.set_sensitive(false);
        keep.set_visible(false);
        compare.set_visible(false);
        status.set_text("");
        let compare = compare.clone();
        let (button, status, keep) = (button.clone(), status.clone(), keep.clone());
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || record.check_move()).await;
            let matched = matches!(result, Ok(Ok(_)));
            compare.set_visible(matches!(result, Ok(Ok(true))));
            let message = if matched {
                tr("Both locations match. Contents were not verified. Inspect both copies manually.")
            } else {
                tr("A location changed or is unavailable. Nothing was removed.")
            };
            status.set_text(&message);
            keep.set_visible(matched && !cleaning);
            button.set_sensitive(true);
        });
    });
}

fn connect_comparison(
    compare: &gtk::Button,
    check: &gtk::Button,
    status: &gtk::Label,
    keep: &gtk::Button,
    record: &Arc<Review>,
    cleaning: bool,
) {
    // This action never runs during panel construction or a location check.
    // Stop reading as soon as the review is closed or collapsed.
    let active = Rc::new(RefCell::new(None::<gio::Cancellable>));
    let running = active.clone();
    compare.connect_unmap(move |_| {
        if let Some(cancel) = running.borrow().as_ref() {
            cancel.cancel();
        }
    });
    let weak = Arc::downgrade(record);
    let check = check.downgrade();
    let (keep, status) = (keep.clone(), status.clone());
    compare.connect_clicked(move |button| {
        if let Some(cancel) = active.borrow().as_ref() {
            cancel.cancel();
            return;
        }
        let (Some(record), Some(check)) = (weak.upgrade(), check.upgrade()) else {
            return;
        };
        let cancel = gio::Cancellable::new();
        active.replace(Some(cancel.clone()));
        let active = active.clone();
        check.set_sensitive(false);
        keep.set_visible(false);
        status.set_text("");
        super::set_action_label(button, &tr("Cancel"));
        let (button, status, keep) = (button.clone(), status.clone(), keep.clone());
        glib::spawn_future_local(async move {
            let token = cancel.clone();
            let result =
                gio::spawn_blocking(move || record.compare_move(|| token.is_cancelled())).await;
            active.take();
            super::set_action_label(&button, &tr("Compare file contents"));
            check.set_sensitive(true);
            if cancel.is_cancelled() {
                button.set_visible(false);
                return;
            }
            let message = match result {
                Ok(Ok(true)) => tr("Both locations match. Both files have identical contents."),
                Ok(Ok(false)) => {
                    tr("Both locations match. File contents differ. Inspect both copies.")
                }
                _ => tr("A location changed or is unavailable. Nothing was removed."),
            };
            status.set_text(&message);
            let matched = matches!(result, Ok(Ok(_)));
            button.set_visible(matched);
            keep.set_visible(matched && !cleaning);
        });
    });
}

fn add_restart(body: &gtk::Box, queue: &Queue, record: &Arc<Review>) {
    let explanation = label(&tr(
        "Start a new copy of this item from the beginning. Existing files won't be overwritten. This record stays until you dismiss it.",
    ));
    body.append(&explanation);
    let restart = review_button(&tr("Restart copy from beginning"));
    body.append(&restart);
    let status = result_status();
    crate::accessibility::action_context(&restart, &explanation, &status);
    status.set_visible(false);
    body.append(&status);
    let queue = queue.clone();
    let record = Arc::downgrade(record);
    restart.connect_clicked(move |button| {
        let Some(window) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let Some(record) = record.upgrade() else {
            return;
        };
        match queue.jobs.restart_copy(&record) {
            Ok(_) => {
                if let Some(app) = window.application() {
                    super::track(&app, &queue.jobs, &queue.holding);
                }
                button.set_sensitive(false);
                status.set_text(&tr("New copy queued."));
            }
            Err(error) => {
                status.set_text(&format!("{} {error}", tr("Could not restart the copy.")))
            }
        }
        status.set_visible(true);
    });
}

// Debug formatting quotes paths and distinguishes literal escapes from
// control characters and non-UTF-8 bytes. GTK displays this as plain text.
fn details(
    source: &Path,
    target: Option<&Path>,
    outcome: Outcome,
    completed: usize,
    failed: usize,
    total: usize,
) -> String {
    let target = target.map_or_else(|| tr("Trash").to_string(), |path| format!("{path:?}"));
    let status = match outcome {
        Outcome::Unknown => tr("Current item result unknown"),
        Outcome::Completed => tr("Current item completed"),
        Outcome::FailedOrInterrupted => {
            tr("Current item failed or was interrupted. Check for partial changes.")
        }
    };
    let later = total - completed - failed - 1;
    let history = tr("Earlier items · {completed} completed · {failed} failed or skipped")
        .replace("{completed}", &completed.to_string())
        .replace("{failed}", &failed.to_string());
    format!(
        "{status}\n{}  {source:?}\n{}  {target}\n{}  {total}\n{history}\n{}  {later}",
        tr("Source"),
        tr("Requested destination"),
        tr("Items in job"),
        tr("Remaining after this item")
    )
}

pub(super) fn preference() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let toggle = gtk::CheckButton::with_label(&tr("Keep interruption records"));
    toggle.set_tooltip_text(Some(&tr("Save the current local item and up to 32 following paths for review after a crash. This adds writes to each job. Turning this off leaves existing records available.")));
    toggle.set_sensitive(false);
    let warning = label(&tr("Could not save the recovery preference."));
    warning.set_visible(false);
    row.append(&toggle);
    row.append(&warning);
    let saving = Rc::new(Cell::new(false));
    let busy = saving.clone();
    toggle.connect_map(move |toggle| {
        if busy.get() {
            return;
        }
        toggle.set_sensitive(false);
        let weak = toggle.downgrade();
        glib::spawn_future_local(async move {
            let value = gio::spawn_blocking(local_recovery::enabled).await;
            if let Some(toggle) = weak.upgrade()
                && toggle.is_mapped()
                && !toggle.is_sensitive()
                && let Ok(value) = value
            {
                toggle.set_active(value);
                toggle.set_sensitive(true);
            }
        });
    });
    toggle.connect_toggled(move |toggle| {
        if !toggle.is_sensitive() {
            return;
        }
        saving.set(true);
        toggle.set_sensitive(false);
        let enable = toggle.is_active();
        let warning = warning.clone();
        let toggle = toggle.clone();
        let done = saving.clone();
        glib::spawn_future_local(async move {
            let saved = matches!(
                gio::spawn_blocking(move || local_recovery::set_enabled(enable)).await,
                Ok(Ok(()))
            );
            warning.set_visible(!saved);
            if !saved {
                toggle.set_active(!enable);
            }
            done.set(false);
            toggle.set_sensitive(true);
        });
    });
    row
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn explicit_move_comparison_does_not_resolve_the_review() {
        use crate::{
            local_recovery::{Action, Journal},
            tests::{find, in_private_trash_session, wait_for},
        };
        use std::fs::{self, File};
        in_private_trash_session(
            "job_ui::recovery::tests::explicit_move_comparison_does_not_resolve_the_review",
            |home| {
                gtk::init().unwrap();
                let source = home.join("file");
                let folder = home.join("destination");
                let target = folder.join("file");
                fs::create_dir(&folder).unwrap();
                fs::write(&source, b"one").unwrap();
                fs::write(&target, b"two").unwrap();
                let mut journal = Journal::new(true, 1);
                journal.begin(Action::Move, &source, Some(&target));
                drop(
                    journal
                        .ready_to_publish(
                            &glib::uuid_string_random(),
                            &File::open(home).unwrap(),
                            &source.metadata().unwrap(),
                            &File::open(&folder).unwrap(),
                            &File::open(&target).unwrap(),
                        )
                        .unwrap()
                        .unwrap(),
                );
                let record = Arc::new(local_recovery::load().unwrap().pop().unwrap());
                let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                add_move_review(&body, &record);
                let window = gtk::Window::builder().child(&body).build();
                window.present();
                let action = |label: &str| {
                    find(body.upcast_ref(), &|b: &gtk::Button| {
                        b.label().as_deref() == Some(label)
                    })
                    .unwrap()
                };
                let check = action("Check locations");
                let compare = action("Compare file contents");
                let keep = action("Keep Both");
                assert!(!compare.is_visible());
                check.emit_clicked();
                wait_for(|| compare.is_mapped());
                for expected in ["File contents differ", "identical contents"] {
                    compare.emit_clicked();
                    assert!(!check.is_sensitive() && !keep.is_visible());
                    wait_for(|| check.is_sensitive());
                    assert!(
                        find(body.upcast_ref(), &|l: &gtk::Label| l
                            .text()
                            .contains(expected))
                        .is_some()
                    );
                    assert!(keep.is_visible() && local_recovery::available());
                    assert_eq!(fs::read(&source).unwrap(), b"one");
                    fs::write(&target, b"one").unwrap();
                }
                compare.emit_clicked();
                compare.emit_clicked();
                wait_for(|| check.is_sensitive());
                assert!(!keep.is_visible() && local_recovery::available());
                assert_eq!(fs::read(&source).unwrap(), b"one");
                assert_eq!(fs::read(target).unwrap(), b"one");
                window.close();
            },
        );
    }

    #[test]
    fn translated_reviews_keep_literal_paths_separate_from_counts() {
        for (language, destination) in [
            ("de", "Angefordertes Ziel"),
            ("es", "Destino solicitado"),
            ("fr", "Destination demandée"),
            ("ml", "ആവശ്യപ്പെട്ട ലക്ഷ്യസ്ഥാനം"),
        ] {
            crate::i18n::tests::with_catalog(language, || {
                let message = details(
                    Path::new("/a/{completed}"),
                    Some(Path::new("/b/{failed}")),
                    Outcome::Unknown,
                    12,
                    3,
                    20,
                );
                assert!(message.contains(&format!(r#"{destination}  "/b/{{failed}}""#)));
                assert!(message.contains(r#""/a/{completed}""#));
                let history = message.lines().nth(4).unwrap();
                assert!(history.contains("12") && history.contains('3') && !history.contains('{'));
                assert_ne!(tr(NORMAL_TITLE), NORMAL_TITLE);
            });
        }
    }

    #[test]
    fn paths_are_quoted_without_losing_bytes_or_injecting_lines() {
        let source = Path::new(OsStr::from_bytes(b"/<b>\n\xff"));
        let text = details(
            source,
            Some(Path::new(r"/to/\n")),
            Outcome::Completed,
            2,
            1,
            7,
        );
        assert!(text.contains(r#""/<b>\n\xFF""#));
        assert!(text.contains(r#""/to/\\n""#));
        assert_eq!(text.lines().count(), 6);
        assert!(text.contains("Current item completed"));
        assert!(text.contains("Earlier items · 2 completed · 1 failed or skipped"));
        assert!(text.contains("Remaining after this item  3"));
    }

    #[test]
    fn trash_has_no_invented_destination_or_success() {
        let text = details(Path::new("/item"), None, Outcome::Unknown, 0, 0, 1);
        assert!(text.contains("Current item result unknown"));
        assert!(text.contains("Requested destination  Trash"));
        assert!(text.contains("0 completed · 0 failed"));
        assert!(text.contains("Remaining after this item  0"));
    }

    #[test]
    fn failed_items_warn_about_partial_changes() {
        let text = details(
            Path::new("/item"),
            None,
            Outcome::FailedOrInterrupted,
            0,
            0,
            2,
        );
        assert!(
            text.contains("Current item failed or was interrupted. Check for partial changes.")
        );
        assert!(text.contains("Remaining after this item  1"));
    }
}
