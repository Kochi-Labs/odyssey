use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::Arc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*};

use crate::local_recovery::{self, Review};

// All tabs share a single reader. A second read would skip records locked by
// the first one. Only mapped panels own records, never their button callbacks.
thread_local! {
    static BUTTONS: RefCell<Vec<glib::WeakRef<gtk::MenuButton>>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<glib::WeakRef<gtk::Box>>> = const { RefCell::new(Vec::new()) };
    static RECORDS: RefCell<Vec<Arc<Review>>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static AVAILABLE: Cell<Option<bool>> = const { Cell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn install(button: &gtk::MenuButton) {
    BUTTONS.with_borrow_mut(|buttons| {
        buttons.retain(|weak| weak.upgrade().is_some());
        buttons.push(button.downgrade());
    });
    if AVAILABLE.get() == Some(true) {
        button.set_label("Operations · Review");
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
}

fn announce(available: bool) {
    if AVAILABLE.replace(Some(available)).unwrap_or(false) != available {
        BUTTONS.with_borrow(|buttons| {
            for button in buttons.iter().filter_map(glib::WeakRef::upgrade) {
                button.set_label(if available {
                    "Operations · Review"
                } else {
                    "Operations"
                });
            }
        });
    }
}

fn panels() -> Vec<gtk::Box> {
    PANELS.with_borrow(|panels| panels.iter().filter_map(glib::WeakRef::upgrade).collect())
}

fn clear(panel: &gtk::Box) {
    while let Some(child) = panel.first_child() {
        panel.remove(&child);
    }
}

pub(super) fn panel() -> gtk::Box {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
    panel.connect_map(|panel| {
        PANELS.with_borrow_mut(|panels| panels.push(panel.downgrade()));
        if RECORDS.with_borrow(Vec::is_empty) {
            refresh(None);
        } else {
            render(panel, None);
        }
    });
    panel.connect_unmap(|panel| {
        PANELS.with_borrow_mut(|panels| {
            panels.retain(|weak| weak.upgrade().is_some_and(|p| p != *panel));
            if panels.is_empty() {
                RECORDS.take();
            }
        });
        clear(panel);
    });
    panel
}

fn refresh(dismiss: Option<Arc<Review>>) {
    if BUSY.replace(true) {
        return;
    }
    RECORDS.take();
    for panel in panels() {
        clear(&panel);
    }
    glib::spawn_future_local(async move {
        let mut error = None;
        if let Some(record) = dismiss
            && !matches!(
                gio::spawn_blocking(move || record.discard()).await,
                Ok(Ok(()))
            )
        {
            error = Some("Could not dismiss the record.");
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
                _ => error = Some("Could not read interrupted operations."),
            }
            for panel in panels() {
                render(&panel, error);
            }
        }
        BUSY.set(false);
    });
}

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(32)
        .build()
}

fn render(panel: &gtk::Box, error: Option<&str>) {
    if let Some(message) = error {
        panel.append(&label(message));
    }
    RECORDS.with_borrow(|records| {
        if records.is_empty() {
            return;
        }
        let heading = label("Interrupted local operations");
        heading.add_css_class("heading");
        panel.append(&heading);
        panel.append(&label(
            "Check the paths before trying again. Dismissing a record leaves your files unchanged.",
        ));
        for record in records {
            let name = record
                .source
                .file_name()
                .unwrap_or(record.source.as_os_str());
            let title = label(&format!("{} · {name:?}", record.operation));
            title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            title.set_lines(1);
            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
            let text = label(&details(
                &record.source,
                record.target.as_deref(),
                record.completed,
                record.failed,
                record.total,
            ));
            text.set_selectable(true);
            body.append(&text);
            let dismiss = gtk::Button::with_label("Dismiss record");
            let record = Arc::downgrade(record);
            dismiss.connect_clicked(move |_| {
                if let Some(record) = record.upgrade() {
                    refresh(Some(record));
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

// Debug formatting quotes paths and distinguishes literal escapes from
// control characters and non-UTF-8 bytes. GTK displays this as plain text.
fn details(
    source: &Path,
    target: Option<&Path>,
    completed: usize,
    failed: usize,
    total: usize,
) -> String {
    let target = target.map_or_else(|| "Trash".to_owned(), |path| format!("{path:?}"));
    format!(
        "Current item result unknown\nSource  {source:?}\nRequested destination  {target}\n\
         Items in job  {total}\nEarlier items · {completed} completed · {failed} failed"
    )
}

pub(super) fn preference() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let toggle = gtk::CheckButton::with_label("Keep interruption records");
    toggle.set_tooltip_text(Some("Save the current local item's paths for review after a crash. This adds writes to each job. Turning this off leaves existing records available."));
    toggle.set_sensitive(false);
    let warning = label("Could not save the recovery preference.");
    warning.set_visible(false);
    row.append(&toggle);
    row.append(&warning);
    let saving = std::rc::Rc::new(Cell::new(false));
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
    fn paths_are_quoted_without_losing_bytes_or_injecting_lines() {
        let source = Path::new(OsStr::from_bytes(b"/<b>\n\xff"));
        let text = details(source, Some(Path::new(r"/to/\n")), 2, 1, 4);
        assert!(text.contains(r#""/<b>\n\xFF""#));
        assert!(text.contains(r#""/to/\\n""#));
        assert_eq!(text.lines().count(), 5);
        assert!(text.contains("Earlier items · 2 completed · 1 failed"));
    }

    #[test]
    fn trash_has_no_invented_destination_or_success() {
        let text = details(Path::new("/item"), None, 0, 0, 1);
        assert!(text.contains("Current item result unknown"));
        assert!(text.contains("Requested destination  Trash"));
        assert!(text.contains("0 completed · 0 failed"));
    }
}
