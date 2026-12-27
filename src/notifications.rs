//! Send summaries only. Notification history can outlive a window or a login.
use crate::{
    i18n::tr,
    jobs::{CompletionCursor, Jobs},
};
use gtk::{gio, glib, prelude::*};

fn background(app: &gtk::Application) -> bool {
    !app.windows().iter().any(|window| window.is_active())
}

fn actionable(flags: gio::ApplicationFlags, has_window: bool) -> bool {
    has_window && !flags.contains(gio::ApplicationFlags::NON_UNIQUE)
}

fn send(app: &gtk::Application, title: &str, body: &str) {
    if !crate::desktop::notifications_enabled() {
        return;
    }
    let notification = gio::Notification::new(title);
    notification.set_body(Some(body));
    // The desktop routes actions by application ID. An independent CLI or
    // FileManager1 process owns a different queue from the primary instance.
    if actionable(
        app.flags(),
        app.windows()
            .iter()
            .any(|w| w.has_css_class("odyssey-window")),
    ) {
        notification.set_default_action("app.view-operations");
        notification.add_button(&tr("View Operations"), "app.view-operations");
    }
    app.send_notification(None, &notification);
}

pub(crate) fn network(attention: bool) {
    let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() else {
        return;
    };
    if !app.has_action("view-operations") || !background(&app) {
        return;
    }
    if attention {
        send(
            &app,
            &tr("Network transfer needs attention"),
            &tr("Review the transfer in File Operations."),
        );
    } else {
        send(
            &app,
            &tr("Network transfer complete"),
            &tr("All items were transferred."),
        );
    }
}

pub(crate) fn install(app: &gtk::Application, jobs: &Jobs) {
    let action = gio::SimpleAction::new("view-operations", None);
    let queue = jobs.clone();
    action.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            let window = app
                .windows()
                .into_iter()
                .find(|w| w.has_css_class("odyssey-window"));
            if window.is_none() {
                crate::show_browser(
                    &app,
                    crate::Directory::for_folder(&gio::File::for_path(glib::home_dir())),
                    &queue,
                );
            }
            if let Some(window) = window.or_else(|| app.active_window()) {
                window.present();
                let _ = window.activate_action("win.operations", None);
            }
        }
    ));
    app.add_action(&action);

    // Advance the cursor even while the foreground app suppresses alerts.
    let mut updates = jobs.subscribe();
    let queue = jobs.clone();
    let weak = app.downgrade();
    let task = glib::spawn_future_local(async move {
        let mut cursor = CompletionCursor::default();
        while updates.next().await.is_some() {
            let Some(app) = weak.upgrade() else { break };
            let Some(completed) = queue.completions(&mut cursor) else {
                continue;
            };
            crate::network::refresh_local_space();
            if completed.is_empty() || !background(&app) {
                continue;
            }
            for job in completed {
                if job.complete() {
                    send(
                        &app,
                        &tr("File operation complete"),
                        &tr("Items processed: {count}")
                            .replace("{count}", &job.completed.to_string()),
                    );
                } else {
                    let body = if job.failed > 0 {
                        tr("{failed} of {total} items failed.")
                            .replace("{failed}", &job.failed.to_string())
                            .replace("{total}", &job.total.to_string())
                    } else if job.skipped > 0 {
                        tr("{completed} completed · {skipped} skipped")
                            .replace("{completed}", &job.completed.to_string())
                            .replace("{skipped}", &job.skipped.to_string())
                    } else if job.undo_omitted > 0 {
                        tr("Excluded from Undo: {count}")
                            .replace("{count}", &job.undo_omitted.to_string())
                    } else {
                        tr("Review the transfer in File Operations.").into()
                    };
                    send(&app, &tr("File operation needs attention"), &body);
                }
            }
        }
    });
    app.connect_shutdown(move |_| task.abort());
}

#[cfg(test)]
mod tests;
