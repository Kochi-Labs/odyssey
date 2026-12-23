//! Split-pane comparison is entirely on demand, including its worker buffers.
mod plan;
#[cfg(test)]
mod tests;

use super::{Jobs, Tab};
use crate::i18n::{mark, tr};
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
        page.directory.set_status_text(&tr(
            "Open two local folders in Split View (F3) to compare them.",
        ));
        return;
    };
    let Some(window) = page.content.root().and_downcast::<gtk::ApplicationWindow>() else {
        return;
    };
    let tab = tab.clone();
    let jobs = jobs.clone();
    glib::spawn_future_local(async move {
        let dialog = gtk::Dialog::builder()
            .title(tr("Compare Folders"))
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
            .label(format!(
                "{}  {:?}\n{}  {:?}",
                tr("Left"),
                paths[0],
                tr("Right"),
                paths[1]
            ))
            .build();
        body.append(&heading);
        let status=gtk::Label::builder().wrap(true).xalign(0.)
            .label(tr("Compare shared subfolders, including hidden files. Links and missing folders are excluded. No deletions or replacements.")).build();
        body.append(&status);
        let verify = gtk::CheckButton::with_label(&tr("Verify file contents when sizes match"));
        body.append(&verify);
        dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
        let start = dialog.add_button(&tr("Compare"), gtk::ResponseType::Apply);
        if dialog.run_future().await != gtk::ResponseType::Apply {
            dialog.close();
            return;
        }
        start.set_visible(false);
        let bytes = verify.is_active();
        verify.set_visible(false);
        status.set_text(&tr("Comparing folders…"));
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
        let plan = match result.unwrap_or_else(|_| {
            Err(std::io::Error::other(
                tr("Comparison interrupted.").to_string(),
            ))
        }) {
            Ok(plan) => plan,
            Err(e) => {
                dialog.close();
                page.directory
                    .set_status_text(&format!("{}: {e}", tr("Could not compare folders")));
                return;
            }
        };
        let decision = review(&dialog, &status, plan).await;
        dialog.close();
        let (plan, selected) = match decision {
            Ok(Some(result)) => result,
            Ok(None) => return,
            Err(error) => {
                page.directory
                    .set_status_text(&format!("{}: {error}", tr("Could not compare folders")));
                return;
            }
        };
        if !tab.content.is_mapped() || roots(&tab).as_ref() != Some(&paths) {
            page.directory
                .set_status_text(&tr("Folders changed. Compare again before copying."));
            return;
        }
        let Some(app) = window.application() else {
            return;
        };
        let submitted = plan.submit(&jobs, selected);
        crate::job_ui::track(&app, &jobs, &Rc::new(Cell::new(false)));
        let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.operations", None);
        if let Err(e) = submitted {
            page.directory.set_status_text(&format!(
                "{}: {e}. {}",
                tr("Could not queue all copies"),
                tr("Check Operations.")
            ));
        }
    });
}

async fn review(
    dialog: &gtk::Dialog,
    status: &gtk::Label,
    mut plan: Plan,
) -> std::io::Result<Option<(Plan, Vec<bool>)>> {
    let body = dialog.content_area();
    let previous = dialog.add_button(&tr("Previous page"), gtk::ResponseType::Other(1));
    let next_page = dialog.add_button(&tr("Next page"), gtk::ResponseType::Other(2));
    let submit = dialog.add_button(&tr("Copy Selected"), gtk::ResponseType::Accept);
    let pages = plan.total_choices.div_ceil(crate::undo::MAX_ITEMS).max(1);
    previous.set_visible(pages > 1);
    next_page.set_visible(pages > 1);
    let selected = loop {
        let can_go_back = plan.page > 0;
        let can_go_forward = plan.page + 1 < pages;
        previous.set_sensitive(can_go_back);
        next_page.set_sensitive(can_go_forward);
        status.set_text(&tr("Page {page} of {pages} · {files} files · {bytes} bytes in total. Select files on this page to copy. Clear the selection to change pages.")
                .replace("{page}", &(plan.page + 1).to_string())
                .replace("{pages}", &pages.to_string())
                .replace("{files}", &plan.total_choices.to_string())
                .replace("{bytes}", &plan.total_bytes.to_string()));
        let section = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let filters = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        submit.set_sensitive(false);
        let totals = gtk::Label::builder()
            .xalign(0.)
            .label(tr("No files selected"))
            .build();
        let selection_text = tr("{selected} selected · {bytes} bytes");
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
                #[strong]
                selection_text,
                #[strong]
                previous,
                #[strong]
                next_page,
                move |button| {
                    let (count, size) = sum.get();
                    let sign = if button.is_active() { 1 } else { -1 };
                    let next = (count + sign, size + i128::from(sign) * value);
                    sum.set(next);
                    totals.set_text(
                        &selection_text
                            .replace("{selected}", &next.0.to_string())
                            .replace("{bytes}", &next.1.to_string()),
                    );
                    submit.set_sensitive(next.0 > 0);
                    previous.set_sensitive(next.0 == 0 && can_go_back);
                    next_page.set_sensitive(next.0 == 0 && can_go_forward);
                }
            ));
            list.append(&check);
            choices.push((item.from, check));
        }
        let choices = Rc::new(choices);
        for (name, side) in [
            (mark("Left → Right"), 0),
            (mark("Right → Left"), 1),
            (mark("Both ways"), 2),
            (mark("Clear"), 3),
        ] {
            let button = gtk::Button::with_label(&tr(name));
            let choices = choices.clone();
            button.connect_clicked(move |_| {
                for (from, check) in choices.iter() {
                    check.set_active(side == 2 || *from == side);
                }
            });
            filters.append(&button);
        }
        filters.set_visible(!choices.is_empty());
        section.append(&filters);
        list.append(
            &gtk::Label::builder()
                .label(&plan.report)
                .selectable(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::Char)
                .xalign(0.)
                .build(),
        );
        section.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(230)
                .max_content_height(370)
                .propagate_natural_height(true)
                .build(),
        );
        section.append(&totals);

        body.append(&section);
        let response = dialog.run_future().await;
        body.remove(&section);
        let index = match response {
            gtk::ResponseType::Accept if sum.get().0 > 0 => {
                break choices
                    .iter()
                    .map(|(_, check)| check.is_active())
                    .collect::<Vec<_>>();
            }
            gtk::ResponseType::Other(1) if can_go_back && sum.get().0 == 0 => plan.page - 1,
            gtk::ResponseType::Other(2) if can_go_forward && sum.get().0 == 0 => plan.page + 1,
            _ => {
                return Ok(None);
            }
        };
        previous.set_sensitive(false);
        next_page.set_sensitive(false);
        status.set_text(&tr("Comparing folders…"));
        let read = gio::spawn_blocking(move || {
            plan.show_page(index)?;
            Ok::<_, std::io::Error>(plan)
        });
        match futures_util::future::select(read, Box::pin(dialog.run_future())).await {
            futures_util::future::Either::Left((Ok(Ok(loaded)), _)) => plan = loaded,
            futures_util::future::Either::Left((Ok(Err(error)), _)) => return Err(error),
            futures_util::future::Either::Left(_) => {
                return Err(std::io::Error::other(
                    tr("Comparison interrupted.").to_string(),
                ));
            }
            futures_util::future::Either::Right(_) => {
                return Ok(None);
            }
        }
    };

    Ok(Some((plan, selected)))
}

#[cfg(test)]
mod paging_tests;
