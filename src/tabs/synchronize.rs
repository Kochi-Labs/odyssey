//! Preview and approval live on the GTK thread. A cancelled review never
//! establishes history, enables a background job or writes to either folder.
use super::Tab;
use crate::{
    i18n::tr,
    sync::{Action, Mode, Plan, service},
};
use gtk::{ResponseType as Response, gio, glib, prelude::*};
use std::{io, rc::Rc};

fn roots(tab: &Tab) -> Option<[String; 2]> {
    let [left, right] = tab.split_pages()?;
    let uri = |page: &super::Page| {
        let d = &page.directory;
        if !d.is_ready() || d.has_error() || !(d.is_local() || crate::network::remote(d)) {
            return None;
        }
        Some(d.file()?.uri().to_string())
    };
    Some([uri(&left)?, uri(&right)?])
}
fn text(value: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(value)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .hexpand(true)
        .build()
}

pub(super) fn show(tab: &Rc<Tab>) {
    let page = tab.active();
    let Some(window) = page.content.root().and_downcast::<gtk::ApplicationWindow>() else {
        return;
    };
    let tab = tab.clone();
    glib::spawn_future_local(async move {
        let dialog = gtk::Dialog::builder()
            .title(tr("Synchronize Folders"))
            .transient_for(&window)
            .modal(true)
            .destroy_with_parent(true)
            .default_width(700)
            .build();
        let body = dialog.content_area();
        body.set_spacing(12);
        for name in ["margin-top", "margin-bottom", "margin-start", "margin-end"] {
            body.set_property(name, 18)
        }
        dialog.add_button(&tr("Cancel"), Response::Cancel);
        if let Err(e) = run(&dialog, &tab).await {
            page.directory.set_status_text(&e.to_string());
            // The sync dialog is hidden immediately on Cancel. Keep a late
            // failure visible while the originating window is still open.
            if window.is_visible() {
                let parent: &gtk::Window = if dialog.is_visible() {
                    dialog.upcast_ref()
                } else {
                    window.upcast_ref()
                };
                let msg = gtk::MessageDialog::builder()
                    .transient_for(parent)
                    .modal(true)
                    .destroy_with_parent(true)
                    .message_type(gtk::MessageType::Warning)
                    .buttons(gtk::ButtonsType::Close)
                    .text(tr("Synchronization stopped"))
                    .secondary_text(e.to_string())
                    .build();
                msg.run_future().await;
                msg.close();
            }
        }
        dialog.close();
    });
}

async fn worker<T: Send + 'static>(
    dialog: &gtk::Dialog,
    work: impl FnOnce(&gio::Cancellable) -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let cancel = gio::Cancellable::new();
    let token = cancel.clone();
    let spinner = gtk::Spinner::new();
    spinner.start();
    dialog.content_area().append(&spinner);
    let hold = dialog
        .transient_for()
        .and_then(|w| w.application())
        .map(|a| a.hold());
    let mut task = gio::spawn_blocking(move || work(&token));
    let (result, stopped) =
        match futures_util::future::select(&mut task, Box::pin(dialog.run_future())).await {
            futures_util::future::Either::Left((result, _)) => (result, false),
            futures_util::future::Either::Right(_) => {
                cancel.cancel();
                dialog.set_visible(false);
                (task.await, true)
            }
        };
    drop(hold);
    dialog.content_area().remove(&spinner);
    worker_result(
        result.map_err(|_| io::Error::other("Sync worker stopped."))?,
        stopped,
    )
}

fn worker_result<T>(result: io::Result<T>, stopped: bool) -> io::Result<Option<T>> {
    match result {
        Ok(_) if stopped => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(e) if stopped && crate::sync::cancellation(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn run(dialog: &gtk::Dialog, tab: &Tab) -> io::Result<()> {
    let body = dialog.content_area();
    let ids = roots(tab);
    let status = text(&tr(
        "Open two folders in Split View (F3) to synchronize them.",
    ));
    status.set_selectable(true);
    body.append(&status);
    let Some(pairs) = worker(dialog, |_| service::list()).await? else {
        return Ok(());
    };
    let settings = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&settings);
    if !pairs.is_empty() {
        settings.append(&text(&tr("Background sync")));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .propagate_natural_height(true)
            .max_content_height(160)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        settings.append(&scroll);
        for (index, (pair, label)) in pairs.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = text(&format!("{}  ↔  {}\n{label}", pair[0], pair[1]));
            name.set_max_width_chars(60);
            row.append(&name);
            let stop = gtk::Button::with_label(&tr("Stop"));
            let weak = dialog.downgrade();
            stop.connect_clicked(move |_| {
                if let Some(d) = weak.upgrade() {
                    d.response(Response::Other(index as u16 + 10))
                }
            });
            row.append(&stop);
            list.append(&row);
        }
    }
    let modes = gtk::DropDown::from_strings(&[
        &tr("Safe · Review both directions"),
        &tr("Automatic · Continue in background"),
        &tr("Mirror · Left to right"),
    ]);
    crate::accessibility::set_label(modes.upcast_ref(), &tr("Sync mode"));
    let hint = text("");
    let review = dialog.add_button(&tr("Preview"), Response::Apply);
    review.set_sensitive(false);
    if let Some(pair) = &ids {
        status.set_text(&format!(
            "{}   {}\n{}   {}",
            tr("Left"),
            pair[0],
            tr("Right"),
            pair[1]
        ));
        if pairs
            .iter()
            .any(|(p, _)| p == pair || (p[0] == pair[1] && p[1] == pair[0]))
        {
            settings.append(&text(&tr(
                "Stop this pair’s background sync before starting another review.",
            )));
        } else if pair[0] == pair[1] {
            settings.append(&text(&tr("Choose two different folders.")));
        } else {
            review.set_sensitive(true);
            settings.append(&modes);
            settings.append(&hint);
            let explain = move |m: &gtk::DropDown| {
                let message = match m.selected() {
                    1 => tr(
                        "After approval, continue after closing Odyssey. Propagate deletions to Trash. Conflicts wait for review.",
                    ),
                    2 => tr(
                        "Update the right folder from the left. Items only on the right go to Trash.",
                    ),
                    _ => tr(
                        "Compare hidden files too. Review new files, edits and deletions. Conflicts start skipped.",
                    ),
                };
                hint.set_text(&message);
            };
            explain(&modes);
            modes.connect_selected_notify(explain);
        }
    }
    let response = dialog.run_future().await;
    if let Response::Other(id) = response
        && id >= 10
        && let Some((pair, _)) = pairs.get(usize::from(id - 10))
    {
        let pair = pair.clone();
        worker(dialog, move |_| service::configure(&pair, false)).await?;
        tab.active()
            .directory
            .set_status_text(&tr("Background sync stopped."));
        return Ok(());
    }
    if response != Response::Apply {
        return Ok(());
    }
    let Some(ids) = ids else { return Ok(()) };
    let mode = match modes.selected() {
        1 => Mode::Automatic,
        2 => Mode::Mirror,
        _ => Mode::Safe,
    };
    let requested = if mode == Mode::Automatic {
        Mode::Safe
    } else {
        mode
    };
    let input = ids.clone();
    settings.set_visible(false);
    review.set_visible(false);
    status.set_text(&tr("Comparing files and checking previous sync…"));
    let Some(mut plan) = worker(dialog, move |c| Plan::scan(input, requested, c)).await? else {
        return Ok(());
    };
    if mode == Mode::Automatic && plan.interrupted {
        return Err(io::Error::other(tr("A previous sync stopped early. Check both folders and any hidden backups. Replacements and deletions start skipped.").to_string()));
    }
    if mode == Mode::Automatic && !plan.can_enable() {
        return Err(io::Error::other(
            tr("These folders lack stable identities. Choose Safe mode.").to_string(),
        ));
    }
    if !approve(dialog, &status, &mut plan, mode, &ids).await {
        return Ok(());
    }
    if !tab.content.is_mapped() || roots(tab).as_ref() != Some(&ids) {
        return Err(io::Error::other(
            tr("The open folders changed. Preview again.").to_string(),
        ));
    }
    status.set_text(&tr(
        "Synchronizing… Cancelling leaves completed changes in place.",
    ));
    let Some(count) = worker(dialog, move |cancel| {
        let n = plan.apply(cancel)?;
        if mode == Mode::Automatic && !cancel.is_cancelled() {
            service::configure(&ids, true)?
        }
        Ok(n)
    })
    .await?
    else {
        tab.active().directory.set_status_text(&tr(
            "A previous sync stopped early. Check both folders and any hidden backups. Replacements and deletions start skipped.",
        ));
        return Ok(());
    };
    let message = tr("Applied {count} changes").replace("{count}", &count.to_string());
    let message = if mode == Mode::Automatic {
        format!("{message} · {}", tr("Background sync enabled"))
    } else {
        message
    };
    tab.active().directory.set_status_text(&message);
    Ok(())
}

fn title(action: Action, replace: bool) -> glib::GString {
    match action {
        Action::Copy(0) if replace => tr("Replace right"),
        Action::Copy(_) if replace => tr("Replace left"),
        Action::Copy(0) => tr("Copy to right"),
        Action::Copy(_) => tr("Copy to left"),
        Action::Trash(0) => tr("Trash left"),
        Action::Trash(_) => tr("Trash right"),
        Action::Blocked => tr("Protected · Skipped"),
        _ => tr("Skip"),
    }
}

async fn approve(
    dialog: &gtk::Dialog,
    status: &gtk::Label,
    plan: &mut Plan,
    mode: Mode,
    ids: &[String; 2],
) -> bool {
    let body = dialog.content_area();
    if plan.recent.iter().next().is_some() {
        let details = gtk::Expander::new(Some(&tr("Recent sync activity")));
        let mut summary = tr(
            "Up to 40 completed changes. A crash can leave gaps. Check Trash for earlier versions.",
        )
        .to_string();
        for item in plan.recent.iter() {
            summary.push_str(&format!(
                "\n{}  {:?}",
                title(item.action, item.replace),
                item.path
            ));
        }
        let label = text(&summary);
        label.set_selectable(true);
        details.set_child(Some(
            &gtk::ScrolledWindow::builder()
                .child(&label)
                .propagate_natural_height(true)
                .max_content_height(130)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        ));
        body.append(&details);
    }
    if plan.interrupted {
        body.append(&text(&tr("A previous sync stopped early. Check both folders and any hidden backups. Replacements and deletions start skipped.")))
    }
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .min_content_height(265)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    body.append(&scroll);
    let summary = text("");
    body.append(&summary);
    let prev = dialog.add_button(&tr("Previous page"), Response::Other(1));
    let next = dialog.add_button(&tr("Next page"), Response::Other(2));
    let apply = dialog.add_button(&tr("Continue"), Response::Accept);
    apply.add_css_class("suggested-action");
    let mut page = 0;
    const SIZE: usize = 40;
    let pages = plan.changes.len().div_ceil(SIZE).max(1);
    status.set_text(&format!(
        "{}   {}\n{}   {}",
        tr("Left"),
        ids[0],
        tr("Right"),
        ids[1]
    ));
    let mut choices: Vec<_> = plan.changes.iter().map(|x| x.action).collect();
    loop {
        prev.set_visible(page > 0);
        next.set_visible(page + 1 < pages);
        summary.set_text(
            &tr("{count} differences · Page {page} of {pages}")
                .replace("{count}", &choices.len().to_string())
                .replace("{page}", &(page + 1).to_string())
                .replace("{pages}", &pages.to_string()),
        );
        while let Some(w) = list.first_child() {
            list.remove(&w)
        }
        scroll.vadjustment().set_value(0.);
        if choices.is_empty() {
            list.append(&text(&tr(
                "Both folders match. Continue to remember this comparison.",
            )))
        }
        let mut pickers = Vec::new();
        for (i, item) in plan.changes.iter().enumerate().skip(page * SIZE).take(SIZE) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let conflict = item.action == Action::Conflict;
            let mut name = format!("{:?}", item.path);
            if item.possible_backup() {
                let side = match item.present {
                    [true, false] => tr("Left").to_string(),
                    [false, true] => tr("Right").to_string(),
                    _ => format!("{} + {}", tr("Left"), tr("Right")),
                };
                name = format!(
                    "{side}  {name}\n{}",
                    tr("Possible backup or partial copy · Press Ctrl+H to inspect")
                );
            }
            if conflict {
                name = format!("{}  {name}", tr("Conflict"))
            }
            let label = text(&name);
            label.set_selectable(true);
            row.append(&label);
            let replace = item.present == [true, true];
            if item.action == Action::Blocked || (!conflict && mode == Mode::Automatic) {
                row.append(&gtk::Label::new(Some(&title(item.action, replace))));
            } else {
                let actions = if conflict {
                    vec![Action::Conflict, item.prefer(0), item.prefer(1)]
                } else {
                    vec![item.action, Action::Skip]
                };
                let labels: Vec<_> = actions.iter().map(|&a| title(a, replace)).collect();
                let picker = gtk::DropDown::from_strings(
                    &labels.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                );
                picker.set_selected(actions.iter().position(|a| *a == choices[i]).unwrap() as u32);
                crate::accessibility::set_label(picker.upcast_ref(), &name);
                row.append(&picker);
                pickers.push((i, picker, actions));
            }
            list.append(&row);
        }
        let response = dialog.run_future().await;
        for (i, picker, actions) in pickers {
            choices[i] = actions[picker.selected() as usize]
        }
        match response {
            Response::Other(1) if page > 0 => page -= 1,
            Response::Other(2) if page + 1 < pages => page += 1,
            Response::Accept => break,
            _ => return false,
        }
    }
    let mut totals = [0usize; 4];
    for (item, action) in plan.changes.iter_mut().zip(choices) {
        item.action = action;
        totals[match action {
            Action::Copy(_) if item.present == [true, true] => 1,
            Action::Copy(_) => 0,
            Action::Trash(_) => 2,
            _ => 3,
        }] += 1;
    }
    let mut message = tr("New {new} · Replace {replace} · Trash {trash} · Skip {skip}")
        .replace("{new}", &totals[0].to_string())
        .replace("{replace}", &totals[1].to_string())
        .replace("{trash}", &totals[2].to_string())
        .replace("{skip}", &totals[3].to_string());
    message.push('\n');
    message.push_str(&tr(
        "Replaced files go to Trash where supported. Sync has no Undo.",
    ));
    if mode == Mode::Automatic {
        message.push('\n');
        message.push_str(&tr(
            "Continue in the background and send future deletions to Trash.",
        ))
    }
    let confirm = gtk::MessageDialog::builder()
        .transient_for(dialog)
        .modal(true)
        .destroy_with_parent(true)
        .message_type(gtk::MessageType::Question)
        .text(tr("Apply sync changes?"))
        .secondary_text(message)
        .build();
    confirm.add_button(&tr("Cancel"), Response::Cancel);
    confirm.add_button(&tr("Apply"), Response::Apply);
    confirm.set_default_response(Response::Cancel);
    let approved = confirm.run_future().await == Response::Apply;
    confirm.close();
    for w in [prev, next, apply] {
        w.set_visible(false)
    }
    scroll.set_visible(false);
    summary.set_visible(false);
    approved
}

#[test]
fn cancel_only_suppresses_expected_cancellation_and_never_loses_a_backup_location() {
    let cancel = gio::Cancellable::new();
    cancel.cancel();
    let error = || cancel.set_error_if_cancelled().map_err(io::Error::other);
    assert!(worker_result(error(), true).unwrap().is_none());
    assert!(worker_result(error(), false).is_err());
    assert_eq!(worker_result(Ok(3), false).unwrap(), Some(3));
    assert_eq!(worker_result(Ok(3), true).unwrap(), None);

    let retained = "Previous version kept at /folder/.odyssey-backup-123";
    let stopped = worker_result::<()>(Err(io::Error::other(retained)), true);
    assert_eq!(stopped.unwrap_err().to_string(), retained);
    let backend = glib::Error::new(gio::IOErrorEnum::Failed, "verification failed");
    assert!(worker_result::<()>(Err(io::Error::other(backend)), true).is_err());
}
