//! Split-pane comparison is entirely on demand, including its worker buffers.
mod plan;
#[cfg(test)]
mod tests;

use super::{Jobs, Tab};
use gtk::{gio, glib, prelude::*};
use plan::Plan;
use std::{cell::Cell, path::PathBuf, rc::Rc};

fn roots(tab: &Tab) -> Option<[PathBuf; 2]> {
    let [a, b] = tab.split_pages()?;
    Some([a.directory.local_path()?, b.directory.local_path()?])
}

pub(super) fn show(tab: &Rc<Tab>, jobs: &Jobs) {
    let page = tab.active();
    let Some(paths) = roots(tab) else {
        page.directory
            .set_status_text("Open two local folders in Split View (F3) to compare them.");
        return;
    };
    let Some(window) = page.content.root().and_downcast::<gtk::ApplicationWindow>() else {
        return;
    };
    let tab = tab.clone();
    let jobs = jobs.clone();
    glib::spawn_future_local(async move {
        let dialog = gtk::Dialog::builder()
            .title("Compare Folders")
            .transient_for(&window)
            .destroy_with_parent(true)
            .modal(true)
            .default_width(620)
            .build();
        let body = dialog.content_area();
        body.set_spacing(10);
        for key in ["margin-start", "margin-end", "margin-top", "margin-bottom"] {
            body.set_property(key, 14);
        }
        let heading = gtk::Label::builder()
            .xalign(0.)
            .wrap(true)
            .selectable(true)
            .wrap_mode(gtk::pango::WrapMode::Char)
            .label(format!("Left  {:?}\nRight  {:?}", paths[0], paths[1]))
            .build();
        body.append(&heading);
        let status=gtk::Label::builder().wrap(true).xalign(0.)
            .label("Compare shared subfolders, including hidden files. Links and missing folders are excluded. No deletions or replacements.").build();
        body.append(&status);
        let verify = gtk::CheckButton::with_label("Verify file contents when sizes match");
        body.append(&verify);
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        let start = dialog.add_button("Compare", gtk::ResponseType::Apply);
        if dialog.run_future().await != gtk::ResponseType::Apply {
            dialog.close();
            return;
        }
        start.set_visible(false);
        let bytes = verify.is_active();
        verify.set_visible(false);
        status.set_text("Comparing folders…");
        let cancel = gio::Cancellable::new();
        let token = cancel.clone();
        let input = paths.clone();
        let scan = gio::spawn_blocking(move || Plan::scan(input, bytes, &token));
        let result = match futures_util::future::select(scan, Box::pin(dialog.run_future())).await {
            futures_util::future::Either::Left((result, _)) => result,
            futures_util::future::Either::Right(_) => {
                cancel.cancel();
                dialog.close();
                return;
            }
        };
        let plan = match result
            .unwrap_or_else(|_| Err(std::io::Error::other("Comparison interrupted.")))
        {
            Ok(plan) => plan,
            Err(e) => {
                dialog.close();
                page.directory
                    .set_status_text(&format!("Could not compare folders: {e}"));
                return;
            }
        };
        status.set_text("Select missing files to copy. Up to 100 choices per comparison. Compare again after copying to see what remains.");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let filters = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let submit = dialog.add_button("Copy Selected", gtk::ResponseType::Accept);
        submit.set_sensitive(false);
        let totals = gtk::Label::builder()
            .xalign(0.)
            .label("No files selected")
            .build();
        let sum = Rc::new(Cell::new((0i32, 0i128)));
        let mut choices = Vec::new();
        for item in &plan.choices {
            let check = gtk::CheckButton::with_label(&item.label);
            if let Some(label) = check.last_child().and_downcast::<gtk::Label>() {
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::Char);
            }
            let value = i128::from(item.bytes);
            check.connect_toggled(glib::clone!(
                #[strong]
                totals,
                #[strong]
                submit,
                #[strong]
                sum,
                move |button| {
                    let (count, size) = sum.get();
                    let sign = if button.is_active() { 1 } else { -1 };
                    let next = (count + sign, size + i128::from(sign) * value);
                    sum.set(next);
                    totals.set_text(&format!("{} selected · {} bytes", next.0, next.1));
                    submit.set_sensitive(next.0 > 0);
                }
            ));
            list.append(&check);
            choices.push((item.from, check));
        }
        let choices = Rc::new(choices);
        for (name, side) in [
            ("Left → Right", 0),
            ("Right → Left", 1),
            ("Both ways", 2),
            ("Clear", 3),
        ] {
            let button = gtk::Button::with_label(name);
            let choices = choices.clone();
            button.connect_clicked(move |_| {
                for (from, check) in choices.iter() {
                    check.set_active(side == 2 || *from == side);
                }
            });
            filters.append(&button);
        }
        filters.set_visible(!choices.is_empty());
        body.append(&filters);
        list.append(
            &gtk::Label::builder()
                .label(&plan.report)
                .selectable(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::Char)
                .xalign(0.)
                .build(),
        );
        body.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(230)
                .max_content_height(370)
                .propagate_natural_height(true)
                .build(),
        );
        body.append(&totals);
        let accept = dialog.run_future().await == gtk::ResponseType::Accept;
        dialog.close();
        if !accept {
            return;
        }
        if !tab.content.is_mapped() || roots(&tab).as_ref() != Some(&paths) {
            page.directory
                .set_status_text("Folders changed. Compare again before copying.");
            return;
        }
        let Some(app) = window.application() else {
            return;
        };
        let submitted = plan.submit(&jobs, choices.iter().map(|(_, check)| check.is_active()));
        crate::job_ui::track(&app, &jobs, &Rc::new(Cell::new(false)));
        let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.operations", None);
        if let Err(e) = submitted {
            page.directory.set_status_text(&format!(
                "Could not queue all copies: {e}. Check Operations."
            ));
        }
    });
}
