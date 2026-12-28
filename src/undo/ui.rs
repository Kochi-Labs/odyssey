use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Weak},
};

use gtk::{gdk, glib, prelude::*};

use super::Batch;
use crate::{job_ui, jobs::Jobs};

const REVIEW: &str = "odyssey-history-review";

#[derive(Clone)]
pub(crate) struct UndoButton {
    pub widget: gtk::Button,
    shown: Rc<RefCell<Weak<Batch>>>,
    redo: bool,
}

fn latest(jobs: &Jobs, redo: bool) -> Option<Arc<Batch>> {
    if redo {
        jobs.latest_redo()
    } else {
        jobs.latest_undo()
    }
}

impl UndoButton {
    pub fn update(&self, jobs: &Jobs) {
        refresh(&self.widget, &self.shown, jobs, self.redo);
    }
}

fn refresh(widget: &gtk::Button, shown: &RefCell<Weak<Batch>>, jobs: &Jobs, redo: bool) {
    let batch = latest(jobs, redo);
    widget.set_sensitive(batch.is_some());
    let fallback = if redo { "Redo" } else { "Undo" };
    widget.set_label(batch.as_deref().map_or(fallback, Batch::title));
    shown.replace(batch.as_ref().map(Arc::downgrade).unwrap_or_default());
}

pub(crate) fn button(jobs: &Jobs) -> UndoButton {
    history_button(jobs, false)
}

pub(crate) fn redo_button(jobs: &Jobs) -> UndoButton {
    history_button(jobs, true)
}

fn history_button(jobs: &Jobs, redo: bool) -> UndoButton {
    let widget = gtk::Button::with_label(if redo { "Redo" } else { "Undo" });
    widget.set_hexpand(true);
    widget.set_sensitive(false);
    widget.set_tooltip_text(Some(if redo {
        "Review Redo (Ctrl+Shift+Z)"
    } else {
        "Review Undo (Ctrl+Z)"
    }));
    let shown = Rc::new(RefCell::new(Weak::<Batch>::new()));
    // The Operations popover unsubscribes while hidden. Refresh immediately
    // on remap so a click cannot review an old batch before the next update.
    let queue = jobs.clone();
    widget.connect_map(glib::clone!(
        #[strong]
        shown,
        move |widget| refresh(widget, &shown, &queue, redo)
    ));
    let queue = jobs.clone();
    widget.connect_clicked(glib::clone!(
        #[strong]
        shown,
        move |button| {
            let Some(batch) = shown.borrow().upgrade() else {
                return;
            };
            if let Some(parent) = button.root().and_downcast::<gtk::Window>() {
                review(&parent, &queue, batch);
            }
        }
    ));
    UndoButton {
        widget,
        shown,
        redo,
    }
}

// Install only on the file window and its Operations popover. Each owns
// shortcuts within its own focus scope, never a nested menu or text editor.
pub(crate) fn install(scope: &impl IsA<gtk::Widget>, jobs: &Jobs) {
    let keys = gtk::EventControllerKey::new();
    keys.set_name(Some("odyssey-history"));
    keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let queue = jobs.clone();
    keys.connect_key_pressed(move |keys, key, _, modifiers| {
        if key.to_lower() != gdk::Key::z {
            return glib::Propagation::Proceed;
        }
        let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
        let redo = modifiers == (gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
        if !redo && modifiers != gdk::ModifierType::CONTROL_MASK {
            return glib::Propagation::Proceed;
        }
        let Some(scope) = keys.widget() else {
            return glib::Propagation::Proceed;
        };
        let Some(window) = scope.root().and_downcast::<gtk::Window>() else {
            return glib::Propagation::Proceed;
        };
        let panel = scope.downcast_ref::<gtk::Popover>();
        if let Some(focus) = gtk::prelude::RootExt::focus(&window)
            && (focus.is::<gtk::Editable>()
                || focus.is::<gtk::TextView>()
                || focus.ancestor(gtk::Popover::static_type()).as_ref()
                    != panel.map(|p| p.upcast_ref()))
        {
            return glib::Propagation::Proceed;
        }
        let Some(batch) = latest(&queue, redo) else {
            return glib::Propagation::Proceed;
        };
        if let Some(panel) = panel {
            panel.popdown();
        }
        review(&window, &queue, batch);
        glib::Propagation::Stop
    });
    scope.add_controller(keys);
}

fn review(parent: &gtk::Window, jobs: &Jobs, batch: Arc<Batch>) {
    #[cfg(feature = "trash-animation")]
    crate::trash_ui::motion::cancel(parent);
    if let Some(open) = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
        .find(|d| {
            d.is_visible()
                && d.widget_name() == REVIEW
                && d.transient_for().as_ref() == Some(parent)
        })
    {
        open.present();
        return;
    }
    let dialog = gtk::Dialog::builder()
        .title(batch.title())
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(480)
        .build();
    dialog.set_widget_name(REVIEW);
    let command = if batch.is_redo() { "Redo" } else { "Undo" };
    let forget = format!("Forget {command}");
    let mut warning = String::new();
    match batch.omitted() {
        0 => {}
        1 => warning.push_str("History excludes one item from this operation. "),
        count => warning.push_str(&format!(
            "History excludes {count} items from this operation. "
        )),
    }
    if batch.retry {
        warning.push_str("Only unfinished items are shown. ");
    }
    warning.push_str(&format!(
        "{forget} removes this step from history without changing any files."
    ));
    let notice = gtk::Label::builder()
        .label(warning)
        .wrap(true)
        .xalign(0.)
        .max_width_chars(52)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .build();
    dialog.content_area().append(&notice);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button(&forget, gtk::ResponseType::Reject);
    let action = if batch.retry { batch.title() } else { command };
    dialog.add_button(action, gtk::ResponseType::Accept);
    let details = gtk::Label::builder()
        .label(batch.details())
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.)
        .selectable(true)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(320)
        .propagate_natural_height(true)
        .child(&details)
        .build();
    dialog.content_area().append(&scroll);
    let queue = jobs.clone();
    let parent = parent.clone();
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        let result = match (response, batch.is_redo()) {
            (gtk::ResponseType::Accept, false) => queue.undo(&batch).map(|_id| {
                #[cfg(feature = "trash-animation")]
                crate::trash_ui::motion::restore(
                    &parent,
                    &queue,
                    _id,
                    batch.items.iter().filter_map(|item| {
                        matches!(item.change, super::Change::Trash(_))
                            .then_some(item.original.as_path())
                    }),
                );
            }),
            (gtk::ResponseType::Accept, true) => queue.redo(&batch).map(|_| ()),
            (gtk::ResponseType::Reject, false) => queue.forget_undo(&batch),
            (gtk::ResponseType::Reject, true) => queue.forget_redo(&batch),
            _ => return,
        };
        match result {
            Ok(()) => {
                if response == gtk::ResponseType::Accept
                    && let Some(app) = parent.application()
                {
                    job_ui::track(&app, &queue, &Rc::new(Cell::new(false)));
                }
            }
            Err(error) => {
                let dialog = gtk::MessageDialog::builder()
                    .transient_for(&parent)
                    .modal(true)
                    .destroy_with_parent(true)
                    .text(format!("Could not update {command}"))
                    .secondary_text(error.to_string())
                    .buttons(gtk::ButtonsType::Close)
                    .build();
                dialog.connect_response(|dialog, _| dialog.close());
                dialog.present();
            }
        }
    });
    dialog.present();
}

#[cfg(test)]
mod tests;
