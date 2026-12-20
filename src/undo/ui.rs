use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Weak,
};

use gtk::{glib, prelude::*};

use super::Batch;
use crate::{job_ui, jobs::Jobs};

#[derive(Clone)]
pub(crate) struct UndoButton {
    pub widget: gtk::Button,
    shown: Rc<RefCell<Weak<Batch>>>,
}

impl UndoButton {
    pub fn update(&self, jobs: &Jobs) {
        let batch = jobs.latest_undo();
        self.widget.set_sensitive(batch.is_some());
        self.widget
            .set_label(batch.as_deref().map_or("Undo", Batch::title));
        self.shown.replace(
            batch
                .as_ref()
                .map(std::sync::Arc::downgrade)
                .unwrap_or_default(),
        );
    }
}

pub(crate) fn button(jobs: &Jobs) -> UndoButton {
    let widget = gtk::Button::with_label("Undo");
    widget.set_sensitive(false);
    let shown = Rc::new(RefCell::new(Weak::<Batch>::new()));
    let queue = jobs.clone();
    widget.connect_clicked(glib::clone!(
        #[strong]
        shown,
        move |button| {
            let Some(batch) = shown.borrow().upgrade() else {
                return;
            };
            let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let dialog = gtk::Dialog::builder()
                .title(batch.title())
                .transient_for(&parent)
                .destroy_with_parent(true)
                .modal(true)
                .default_width(480)
                .build();
            let warning = if batch.retry {
                "Only unfinished items are shown. Forget Undo removes this step from history without changing any files."
            } else {
                "Forget Undo removes this step from history without changing any files."
            };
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
            dialog.add_button("Forget Undo", gtk::ResponseType::Reject);
            let action = if batch.retry { "Retry Undo" } else { "Undo" };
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
            let queue = queue.clone();
            dialog.connect_response(move |dialog, response| {
                dialog.close();
                let result = match response {
                    gtk::ResponseType::Accept => queue.undo(&batch).map(|_| ()),
                    gtk::ResponseType::Reject => queue.forget_undo(&batch),
                    _ => return,
                };
                match result {
                    Ok(()) => {
                        if response == gtk::ResponseType::Accept
                            && let Some(app) = parent.application()
                        {
                            job_ui::track(&app, &queue, &Rc::new(Cell::new(false)));
                        }
                        let _ = WidgetExt::activate_action(&parent, "win.operations", None);
                    }
                    Err(error) => {
                        let dialog = gtk::MessageDialog::builder()
                            .transient_for(&parent)
                            .modal(true)
                            .destroy_with_parent(true)
                            .text("Could not update Undo")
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
    ));
    UndoButton { widget, shown }
}
