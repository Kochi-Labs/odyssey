//! Preview exact local basenames before queuing any rename.
mod fields;
mod list;
mod pattern;
mod plan;
#[cfg(test)]
mod tests;

use crate::{Directory, directory::SelectedPaths, job_ui, jobs::Jobs, undo::RenameSource};
use fields::Fields;
use gtk::{gio, glib, prelude::*};
use pattern::Pattern;
use plan::{Preview, read_sources};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

// One token per request. A late result cannot repopulate a cleared preview,
// even if the user edits a field and then immediately restores its value.
#[derive(Default)]
struct Pending {
    timer: RefCell<Option<glib::SourceId>>,
    cancel: RefCell<Arc<AtomicBool>>,
}

impl Pending {
    fn stop(&self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        self.cancel.borrow().store(true, Ordering::Relaxed);
    }

    fn begin(&self) -> Arc<AtomicBool> {
        self.stop();
        let token = Arc::new(AtomicBool::new(false));
        self.cancel.replace(token.clone());
        token
    }
}

struct Review {
    fields: Fields,
    sources: Arc<Vec<RenameSource>>,
    pending: Rc<Pending>,
    current: RefCell<Option<Arc<Preview>>>,
    view: gtk::Box,
    summary: gtk::Label,
    conflicts: gtk::CheckButton,
    apply: gtk::Widget,
}

impl Review {
    fn clear(&self) {
        self.pending.stop();
        self.apply.set_sensitive(false);
        self.conflicts.set_sensitive(false);
        if self.current.take().is_some() {
            list::display(&self.view, None, false);
        }
    }

    fn schedule(self: &Rc<Self>) {
        self.clear();
        self.summary.set_label("Updating preview…");
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if let Some(review) = weak.upgrade() {
                review.pending.timer.take();
                review.preview();
            }
        });
        self.pending.timer.replace(Some(timer));
    }

    fn preview(self: &Rc<Self>) {
        self.clear();
        let pattern = match self.fields.pattern() {
            Ok(pattern) => pattern,
            Err(reason) => {
                self.summary.set_label(reason);
                return;
            }
        };
        self.summary.set_label("Checking names…");
        let sources = self.sources.clone();
        let token = self.pending.begin();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let cancel = token.clone();
            let plan = gio::spawn_blocking(move || Preview::build(sources, &pattern, &cancel))
                .await
                .expect("bulk preview worker panicked");
            if let (Some(review), Some(plan)) = (weak.upgrade(), plan)
                && !token.load(Ordering::Relaxed)
            {
                let has_conflicts = !plan.conflicts.is_empty();
                if !has_conflicts {
                    review.conflicts.set_active(false);
                }
                review.conflicts.set_sensitive(has_conflicts);
                review.summary.set_label(&plan.summary());
                let valid = plan.can_apply();
                review.current.replace(Some(Arc::new(plan)));
                review.display();
                review.apply.set_sensitive(valid);
            }
        });
    }

    fn display(&self) {
        list::display(
            &self.view,
            self.current.borrow().clone(),
            self.conflicts.is_active(),
        );
    }
}

pub(super) async fn show(
    window: gtk::ApplicationWindow,
    directory: Directory,
    paths: SelectedPaths,
    jobs: Jobs,
) {
    let dialog = gtk::Dialog::builder()
        .title("Bulk Rename")
        .transient_for(&window)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(800)
        .default_height(530)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let preview = dialog.add_button("Preview", gtk::ResponseType::Apply);
    let apply = dialog.add_button("Rename", gtk::ResponseType::Accept);
    apply.add_css_class("suggested-action");
    apply.set_sensitive(false);
    preview.set_sensitive(false);
    let content = dialog.content_area();
    content.set_spacing(12);
    for margin in ["margin-top", "margin-start", "margin-end", "margin-bottom"] {
        content.set_property(margin, 16);
    }
    let fields = Fields::new();
    content.append(&fields.container);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let summary = gtk::Label::builder()
        .label("Checking selected items…")
        .xalign(0.)
        .wrap(true)
        .hexpand(true)
        .accessible_role(gtk::AccessibleRole::Status)
        .build();
    let conflicts = gtk::CheckButton::with_mnemonic("_Conflicts only");
    conflicts.set_sensitive(false);
    bar.append(&summary);
    bar.append(&conflicts);
    content.append(&bar);
    let view = list::build();
    content.append(&view);

    let pending = Rc::new(Pending::default());
    dialog.connect_hide({
        let pending = pending.clone();
        move |_| pending.stop()
    });
    dialog.connect_response(|d, response| {
        if !matches!(
            response,
            gtk::ResponseType::Apply | gtk::ResponseType::Accept
        ) {
            d.hide();
        }
    });
    dialog.present();
    fields.find.grab_focus();
    let token = pending.begin();
    let sources = gio::spawn_blocking(move || read_sources(paths, &token))
        .await
        .expect("bulk selection worker panicked");
    if !dialog.is_visible() {
        dialog.close();
        return;
    }
    let sources = match sources {
        Ok(sources) => Arc::new(sources),
        Err(error) => {
            summary.set_label(&format!("Cannot rename this selection. {error}"));
            dialog.run_future().await;
            dialog.close();
            return;
        }
    };
    let review = Rc::new(Review {
        fields,
        sources,
        pending,
        current: RefCell::default(),
        view,
        summary,
        conflicts,
        apply,
    });
    review.fields.connect_changed(glib::clone!(
        #[weak]
        review,
        move || review.schedule()
    ));
    review.conflicts.connect_toggled(glib::clone!(
        #[weak]
        review,
        move |_| review.display()
    ));
    preview.set_sensitive(true);
    review.preview();
    while dialog.is_visible() {
        match dialog.run_future().await {
            gtk::ResponseType::Apply => {
                review.preview();
                continue;
            }
            gtk::ResponseType::Accept if review.apply.is_sensitive() => {}
            gtk::ResponseType::Accept => continue,
            _ => break,
        }
        let Some(plan) = review.current.borrow().clone() else {
            continue;
        };
        review.fields.container.set_sensitive(false);
        preview.set_sensitive(false);
        review.apply.set_sensitive(false);
        review.summary.set_label("Checking the reviewed names…");
        let token = review.pending.begin();
        let cancel = token.clone();
        let result = gio::spawn_blocking(move || plan.recheck(&cancel).map(|_| plan))
            .await
            .expect("bulk confirmation worker panicked");
        if !dialog.is_visible() {
            break;
        }
        review.fields.container.set_sensitive(true);
        preview.set_sensitive(true);
        if token.load(Ordering::Relaxed) {
            continue;
        }
        let plan = match result {
            Ok(plan) => plan,
            Err(error) => {
                review
                    .summary
                    .set_label(&format!("{error} No items renamed. Refreshing preview…"));
                review.preview();
                continue;
            }
        };
        match jobs.enqueue_renames(plan.into_items()) {
            Err(error) => review
                .summary
                .set_label(&format!("Could not start Bulk Rename. {error}")),
            Ok(_) => {
                dialog.close();
                if let Some(app) = window.application() {
                    job_ui::track(&app, &jobs, &Rc::new(Cell::new(false)));
                }
                let _ = WidgetExt::activate_action(&window, "win.operations", None);
                let folder = directory.file();
                let directory = directory.downgrade();
                glib::spawn_future_local(async move {
                    let mut updates = jobs.subscribe();
                    while !jobs.is_idle() && updates.next().await.is_some() {}
                    if let Some(dir) = directory.upgrade()
                        && dir.file() == folder
                    {
                        dir.refresh_if_unmonitored();
                    }
                });
                return;
            }
        }
    }
    dialog.close();
}
