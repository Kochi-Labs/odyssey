use std::{
    cell::{Cell, OnceCell},
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};

use crate::{
    Directory, job_ui,
    jobs::{JobId, Jobs, Operation},
    trash::{self, Conflict, RestoreError},
};

type Conflicts = Vec<(PathBuf, Conflict)>;

// Transfer the conflicts once, after the batch drains or is cancelled. The
// worker stays available while the user decides what to do with each item.
struct BatchConflicts {
    items: Conflicts,
    sender: mpsc::UnboundedSender<Conflicts>,
}

impl BatchConflicts {
    fn record(&mut self, key: &Path, conflict: Conflict) -> io::Error {
        let message = format!(
            "{} already exists. The item is still in Trash.",
            glib::filename_display_name(&conflict.occupied)
        );
        self.items.push((key.to_owned(), conflict));
        io::Error::new(io::ErrorKind::AlreadyExists, message)
    }
}

impl Drop for BatchConflicts {
    fn drop(&mut self) {
        if !self.items.is_empty() {
            let _ = self.sender.unbounded_send(std::mem::take(&mut self.items));
        }
    }
}

struct Actions {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
    prompts: OnceCell<mpsc::UnboundedSender<Conflicts>>,
}

impl Actions {
    fn submitted(&self, result: io::Result<JobId>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match result {
            Ok(_) => {
                if let Some(app) = window.application() {
                    job_ui::track(&app, &self.jobs, &self.holding);
                }
                let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.operations", None);
            }
            Err(error) => {
                let dialog = gtk::MessageDialog::builder()
                    .transient_for(&window)
                    .modal(true)
                    .destroy_with_parent(true)
                    .text("Could not start the file operation")
                    .secondary_text(error.to_string())
                    .buttons(gtk::ButtonsType::Close)
                    .build();
                dialog.connect_response(|dialog, _| dialog.close());
                dialog.present();
            }
        }
    }

    fn prompts(self: &Rc<Self>) -> &mpsc::UnboundedSender<Conflicts> {
        self.prompts.get_or_init(|| {
            let (send, mut batches) = mpsc::unbounded::<Conflicts>();
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                while let Some(batch) = batches.next().await {
                    let mut remaining = batch.into_iter();
                    while let Some((key, conflict)) = remaining.next() {
                        let Some(actions) = weak.upgrade() else {
                            return;
                        };
                        let Some(window) = actions.window.upgrade().filter(|w| w.is_visible())
                        else {
                            return;
                        };
                        match choose_name(&window, &conflict.occupied, remaining.len()).await {
                            Choice::Keep => {}
                            Choice::KeepRemaining => break,
                            Choice::Rename(name) => {
                                actions.restore([key], move |_| conflict.retry_as(&name));
                            }
                        }
                    }
                }
            });
            send
        })
    }

    fn restore<I, F>(self: &Rc<Self>, keys: I, mut attempt: F)
    where
        I: IntoIterator<Item = PathBuf>,
        I::IntoIter: ExactSizeIterator + Send + 'static,
        F: FnMut(&Path) -> Result<(), RestoreError> + Send + 'static,
    {
        let mut conflicts = BatchConflicts {
            items: Vec::new(),
            sender: self.prompts().clone(),
        };
        let job = self
            .jobs
            .enqueue_operation(Operation::Restore, keys, move |key, _, _| {
                match attempt(key) {
                    Ok(()) => Ok(()),
                    Err(RestoreError::Other(error)) => Err(error),
                    Err(RestoreError::Conflict(conflict)) => Err(conflicts.record(key, conflict)),
                }
            });
        self.submitted(job);
    }
}

enum Choice {
    Keep,
    KeepRemaining,
    Rename(OsString),
}

fn valid_name(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(['/', '\0'])
        && matches!(
            Path::new(text).components().next(),
            Some(Component::Normal(_))
        )
}

async fn choose_name(window: &gtk::ApplicationWindow, original: &Path, remaining: usize) -> Choice {
    let dialog = gtk::Dialog::builder()
        .title("Restore conflict")
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .build();
    dialog.add_button("Keep in Trash", gtk::ResponseType::Cancel);
    if remaining > 0 {
        dialog.add_button("Keep Remaining in Trash", gtk::ResponseType::Reject);
    }
    let restore = dialog.add_button("Restore with New Name", gtk::ResponseType::Accept);
    restore.set_sensitive(false);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let label = gtk::Label::builder()
        .label(format!(
            "{} already exists. Enter another name to restore this item in the same folder.",
            glib::filename_display_name(original)
        ))
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(50)
        .xalign(0.)
        .build();
    content.append(&label);
    let entry = gtk::Entry::builder()
        .placeholder_text("New name")
        .activates_default(true)
        .build();
    entry.connect_changed(move |entry| restore.set_sensitive(valid_name(&entry.text())));
    content.append(&entry);
    let response = dialog.run_future().await;
    let name = entry.text();
    dialog.close();
    match response {
        gtk::ResponseType::Accept if valid_name(&name) => Choice::Rename(name.as_str().into()),
        gtk::ResponseType::Reject => Choice::KeepRemaining,
        _ => Choice::Keep,
    }
}

pub(super) fn install(
    window: &gtk::ApplicationWindow,
    group: &gio::SimpleActionGroup,
    list: &gtk::ListView,
    directory: &Directory,
    jobs: &Jobs,
    holding: Rc<Cell<bool>>,
) {
    let actions = Rc::new(Actions {
        window: window.downgrade(),
        jobs: jobs.clone(),
        holding,
        prompts: OnceCell::new(),
    });
    let remove = gio::SimpleAction::new("move-to-trash", None);
    remove.connect_activate(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[strong]
        actions,
        move |_, _| {
            if directory.is_trash() {
                return;
            }
            let Some(model) = list.model() else { return };
            let selected = model.selection();
            if selected.is_empty() {
                return;
            }
            let Some(paths) = directory.selected_paths(&selected) else {
                actions.submitted(Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Moving items to Trash is unavailable at this location.",
                )));
                return;
            };
            actions.submitted(actions.jobs.enqueue_operation(
                Operation::Trash,
                paths,
                |path, _, _| trash::move_to_trash(path),
            ));
        }
    ));
    group.add_action(&remove);
    let restore = gio::SimpleAction::new("restore-trash", None);
    restore.connect_activate(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        move |_, _| {
            if let Some((keys, generations)) = list
                .model()
                .and_then(|m| directory.selected_trash_keys(&m.selection()))
            {
                let mut generations = generations.into_iter();
                actions.restore(keys, move |key| {
                    let expected = generations.next().flatten().ok_or_else(|| {
                        io::Error::other("Could not verify the selected Trash item")
                    })?;
                    trash::restore_selected(key, expected)
                });
            }
        }
    ));
    group.add_action(&restore);
}

#[cfg(test)]
mod tests;
