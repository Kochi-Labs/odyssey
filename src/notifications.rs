//! Send summaries only. Notification history can outlive a window or a login.
use crate::jobs::{JobId, Jobs, Phase};
use gtk::{gio, glib, prelude::*};
use std::collections::HashSet;

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Complete,
    Attention,
}

#[derive(Default)]
struct Results(HashSet<JobId>);

impl Results {
    fn record(
        &mut self,
        id: JobId,
        failed: bool,
        cancelled: bool,
        background: bool,
    ) -> Option<Outcome> {
        if !self.0.insert(id) || cancelled || !background {
            return None;
        }
        Some(if failed {
            Outcome::Attention
        } else {
            Outcome::Complete
        })
    }
}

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
        notification.add_button("View Operations", "app.view-operations");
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
            "Network transfer needs attention",
            "Review the transfer in File Operations.",
        );
    } else {
        send(
            &app,
            "Network transfer complete",
            "All items were transferred.",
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

    // One observer per queue. Keep only IDs still visible in Operations, including
    // cancelled queued jobs which may finish ahead of the worker's current item.
    let mut updates = jobs.subscribe();
    let queue = jobs.clone();
    let weak = app.downgrade();
    let task = glib::spawn_future_local(async move {
        let mut seen = Results::default();
        let mut finished_runs = 0;
        while updates.next().await.is_some() {
            let Some(app) = weak.upgrade() else { break };
            let (snapshots, runs) = queue.snapshots_with_finished_runs();
            crate::job_ui::recovery::update_activity(&snapshots);
            if runs != finished_runs {
                finished_runs = runs;
                crate::network::refresh_local_space();
            }
            let mut finished = HashSet::new();
            for job in snapshots.iter().filter(|j| j.phase == Phase::Finished) {
                finished.insert(job.id);
                if seen.0.contains(&job.id) {
                    continue;
                }
                match seen.record(job.id, job.failed > 0, job.cancelled, background(&app)) {
                    Some(Outcome::Attention) => send(
                        &app,
                        "File operation needs attention",
                        &format!("{} of {} items failed.", job.failed, job.total),
                    ),
                    Some(Outcome::Complete) if job.skipped > 0 => send(
                        &app,
                        "File operation complete",
                        &format!("{} completed · {} skipped", job.completed, job.skipped),
                    ),
                    Some(Outcome::Complete) => send(
                        &app,
                        "File operation complete",
                        &format!("Items processed: {}", job.completed),
                    ),
                    None => {}
                }
            }
            seen.0 = finished;
        }
    });
    app.connect_shutdown(move |_| task.abort());
}

#[cfg(test)]
mod tests;
