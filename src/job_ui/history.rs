//! A read-only snapshot. Execution still uses the latest receipt and the
//! existing per-batch confirmation, including its identity checks.
use gtk::{gio, glib, prelude::*};

use crate::{
    i18n::tr,
    jobs::{HistoryReview, Jobs},
    undo::{History, MAX_ITEMS},
};

pub(super) fn button(jobs: &Jobs) -> gtk::Button {
    let button = gtk::Button::with_label(&tr("History…"));
    button.set_tooltip_text(Some("Review Undo and Redo history and change retention"));
    let queue = jobs.clone();
    button.connect_clicked(move |button| {
        let Some(window) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let jobs = queue.clone();
        let worker = jobs.clone();
        button.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(
            #[weak]
            button,
            #[weak]
            window,
            async move {
                let result = gio::spawn_blocking(move || worker.history_review()).await;
                button.set_sensitive(true);
                if window.is_visible() {
                    match result {
                        Ok(review) => show(&window, &jobs, review),
                        Err(_) => error(&window, "Could not read Undo and Redo history."),
                    }
                }
            }
        ));
    });
    button
}

fn error(parent: &gtk::Window, message: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text("History unavailable")
        .secondary_text(message)
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

fn show(parent: &gtk::Window, jobs: &Jobs, mut review: HistoryReview) {
    let dialog = gtk::Dialog::builder()
        .title("Undo and Redo History")
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(parent.width().clamp(300, 520))
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height((parent.height() - 140).clamp(170, 460))
        .propagate_natural_height(true)
        .build();
    dialog.content_area().append(&scroll);
    let note = gtk::Label::builder()
        .label(format!("Session snapshot, next operation first. Use Undo or Redo in Operations. Both lists share a limit of {MAX_ITEMS} items. Folder handles can reduce coverage."))
        .wrap(true)
        .xalign(0.)
        .max_width_chars(54)
        .build();
    content.append(&note);
    let text = gtk::Label::builder()
        .label(std::mem::take(&mut review.details))
        .selectable(true)
        .xalign(0.)
        .yalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(54)
        .build();
    content.append(&text);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let caption = gtk::Label::with_mnemonic("Maximum _operations across both lists");
    let spin = gtk::SpinButton::with_range(
        *History::LIMITS.start() as f64,
        *History::LIMITS.end() as f64,
        1.,
    );
    spin.set_numeric(true);
    spin.set_value(review.limit as f64);
    spin.set_sensitive(!review.busy);
    caption.set_mnemonic_widget(Some(&spin));
    caption.set_wrap(true);
    caption.set_xalign(0.);
    row.append(&caption);
    row.append(&spin);
    content.append(&row);
    let warning = gtk::Label::builder()
        .label(if review.busy {
            "Work is in progress. Reopen History when it finishes to change the limit."
        } else {
            "Reducing the limit can immediately forget older operations. Your files stay in place. Only the limit is saved across sessions."
        })
        .xalign(0.)
        .wrap(true)
        .max_width_chars(54)
        .build();
    content.append(&warning);
    dialog.add_button("Close", gtk::ResponseType::Close);
    if !review.busy {
        dialog.add_button("Apply Limit", gtk::ResponseType::Apply);
    }
    let jobs = jobs.clone();
    let parent = parent.clone();
    let review = std::sync::Arc::new(review);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response != gtk::ResponseType::Apply || review.busy {
            return;
        }
        spin.update();
        let limit = spin.value_as_int() as usize;
        if limit == review.limit {
            return;
        }
        let jobs = jobs.clone();
        let parent = parent.clone();
        let review = review.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || jobs.set_history_limit(&review, limit)).await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => error(&parent, &e.to_string()),
                Err(_) => error(&parent, "Could not save the history limit."),
            }
        });
    });
    dialog.present();
}
