use std::{
    cell::{Cell, OnceCell},
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};

use crate::{
    Directory, job_ui,
    jobs::{JobId, Jobs, Operation},
    style::dialog as review,
    transfer_ui,
    trash::{self, Conflict, RestoreError},
};

#[cfg(feature = "trash-animation")]
pub(crate) mod motion;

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
    fn submitted_selection(
        &self,
        result: io::Result<JobId>,
        #[cfg(feature = "trash-animation")] flight: Option<motion::Capture>,
    ) {
        #[cfg(feature = "trash-animation")]
        if let (Ok(id), Some(flight)) = (&result, flight) {
            flight.observe(&self.jobs, *id);
        }
        self.submitted(result);
    }

    fn submitted(&self, result: io::Result<JobId>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match result {
            Ok(_) => {
                if let Some(app) = window.application() {
                    job_ui::track(&app, &self.jobs, &self.holding);
                }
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
    let content = review::body(&dialog, 512);
    review::button(&dialog, "Keep in Trash", gtk::ResponseType::Cancel);
    if remaining > 0 {
        review::button(
            &dialog,
            "Keep Remaining in Trash",
            gtk::ResponseType::Reject,
        );
    }
    let restore = review::button(&dialog, "Restore with New Name", gtk::ResponseType::Accept);
    restore.set_sensitive(false);
    restore.add_css_class("suggested-action");
    dialog.set_default_response(gtk::ResponseType::Accept);
    let label = review::details(&format!(
        "{} already exists. Enter another name to restore this item in the same folder.",
        glib::filename_display_name(original)
    ));
    content.append(&label);
    let entry = gtk::Entry::builder()
        .placeholder_text("New name")
        .activates_default(true)
        .build();
    crate::accessibility::set_label(entry.upcast_ref(), "New name");
    crate::accessibility::describe(entry.upcast_ref(), &label);
    entry.connect_changed(move |entry| restore.set_sensitive(valid_name(&entry.text())));
    content.append(&entry);
    entry.grab_focus();
    let response = dialog.run_future().await;
    let name = entry.text();
    dialog.close();
    match response {
        gtk::ResponseType::Accept if valid_name(&name) => Choice::Rename(name.as_str().into()),
        gtk::ResponseType::Reject => Choice::KeepRemaining,
        _ => Choice::Keep,
    }
}

async fn choose_restore_folder(actions: Rc<Actions>, key: PathBuf, generation: trash::Generation) {
    let original = gio::File::for_uri("trash:///")
        .child(&key)
        .query_info_future(
            "trash::orig-path",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await;
    let Some(window) = actions.window.upgrade().filter(|w| w.is_visible()) else {
        return;
    };
    let name = original.map_err(io::Error::other).and_then(|info| {
        trash::original_path(&info)
            .and_then(|path| path.file_name().map(glib::filename_display_name))
            .ok_or_else(|| io::Error::other("Trash has no original filename for this item"))
    });
    let name = match name {
        Ok(name) => name,
        Err(error) => {
            actions.submitted(Err(error));
            return;
        }
    };
    let chooser = gtk::FileChooserNative::new(
        Some(&format!("Restore “{name}” to Folder")),
        Some(&window),
        gtk::FileChooserAction::SelectFolder,
        Some("Restore Here"),
        Some("Cancel"),
    );
    chooser.set_modal(true);
    crate::style::dialog::folders_only(&chooser);
    let answer = chooser.run_future().await;
    let folder = chooser
        .file()
        .filter(|f| f.is_native())
        .and_then(|f| f.path());
    chooser.destroy();
    if answer == gtk::ResponseType::Accept {
        if let Some(folder) = folder {
            actions.restore([key], move |key| {
                trash::restore_to(key, generation, &folder)
            });
        } else {
            actions.submitted(Err(io::Error::other(
                "Choose a local folder on the same filesystem as the trashed item.",
            )));
        }
    }
}

pub(super) fn install_drop(trash: &gtk::Button, jobs: &Jobs) {
    let target = transfer_ui::drop_target();
    let jobs = jobs.clone();
    target.connect_drop(glib::clone!(
        #[weak]
        trash,
        #[upgrade_or]
        false,
        move |_, drop, _, _| {
            let Some(window) = trash.root().and_downcast::<gtk::ApplicationWindow>() else {
                return false;
            };
            let actions = Actions {
                window: window.downgrade(),
                jobs: jobs.clone(),
                holding: Rc::default(),
                prompts: OnceCell::new(),
            };
            let drop = drop.clone();
            glib::spawn_future_local(async move {
                let files = transfer_ui::read_drop(&drop)
                    .await
                    .and_then(|(_, files)| local_drop(files));
                transfer_ui::finish_drop(&drop, files.is_ok());
                if let Some(window) = actions.window.upgrade().filter(|w| w.is_visible()) {
                    match files {
                        Ok(paths) => confirm_drop(&window, &actions, paths).await,
                        Err(message) => actions.submitted(Err(io::Error::other(message))),
                    }
                }
            });
            true
        }
    ));
    trash.add_controller(target);
}

fn local_drop(files: Vec<gio::File>) -> Result<Vec<PathBuf>, &'static str> {
    const INVALID: &str = "Only local files and folders can be dropped on Trash.";
    let paths = files
        .into_iter()
        .map(|file| {
            if !file.is_native() {
                return Err(INVALID);
            }
            file.path()
                .filter(|p| p.is_absolute() && p.file_name().is_some())
                .ok_or(INVALID)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if paths.is_empty()
        || paths.iter().collect::<std::collections::HashSet<_>>().len() != paths.len()
    {
        return Err("Expected a non-empty list of distinct files.");
    }
    Ok(paths)
}

fn trash_prompt(window: &gtk::ApplicationWindow, count: usize) -> gtk::MessageDialog {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .text(format!(
            "Move {count} {} to Trash?",
            if count == 1 { "item" } else { "items" }
        ))
        .build();
    review::cancel(&dialog, "Cancel");
    dialog
}

// Snapshot before queuing, including when no confirmation is required.
// Keep metadata I/O off the GTK thread and let the user cancel a prompt
// while the worker walks the original path order.
async fn prepare_batch<T: Send + 'static>(
    window: &gtk::ApplicationWindow,
    actions: &Actions,
    dialog: Option<gtk::MessageDialog>,
    count: usize,
    paths: T,
    capture: impl FnOnce(&T, &AtomicBool) -> io::Result<trash::review::Review> + Send + 'static,
) -> Option<(T, trash::review::Review)> {
    let limit = crate::undo::MAX_ITEMS;
    let cancelled = Arc::new(AtomicBool::new(false));
    let handler = dialog.as_ref().map(|dialog| {
        if count > limit {
            dialog.set_secondary_text(Some(&format!(
                "Undo can keep at most the last {limit} verified items. You can restore the others from Trash until it is emptied."
            )));
        }
        let stop = cancelled.clone();
        let handler = dialog.connect_response(move |dialog, _| {
            stop.store(true, Ordering::Relaxed);
            dialog.hide();
        });
        dialog.present();
        handler
    });
    let signal = cancelled.clone();
    let result = gio::spawn_blocking(move || {
        let review = capture(&paths, &signal);
        (paths, review)
    })
    .await;
    if let (Some(dialog), Some(handler)) = (&dialog, handler) {
        dialog.disconnect(handler);
    }
    if cancelled.load(Ordering::Relaxed) || !window.is_visible() {
        if let Some(dialog) = dialog {
            dialog.close();
        }
        return None;
    }
    let Ok((paths, Ok(review))) = result else {
        if let Some(dialog) = dialog {
            dialog.close();
        }
        actions.submitted(Err(io::Error::other(
            "Could not verify the selected items. Review the selection and try again.",
        )));
        return None;
    };
    let Some(dialog) = dialog else {
        return Some((paths, review));
    };
    review::button(&dialog, "Move to Trash", gtk::ResponseType::Accept)
        .add_css_class("destructive-action");
    let answer = dialog.run_future().await;
    dialog.close();
    (answer == gtk::ResponseType::Accept && window.is_visible()).then_some((paths, review))
}

async fn confirm_drop(window: &gtk::ApplicationWindow, actions: &Actions, paths: Vec<PathBuf>) {
    let count = paths.len();
    let dialog = trash_prompt(window, count);
    let names = paths
        .iter()
        .map(|path| gio::File::for_path(path).parse_name().replace('\n', "\\n"))
        .collect::<Vec<_>>()
        .join("\n");
    review::body(&dialog, 448).append(&review::details(&names));
    if let Some((paths, review)) = prepare_batch(
        window,
        actions,
        Some(dialog),
        count,
        paths,
        |files, cancel| trash::review::Review::capture_drop(files, cancel),
    )
    .await
    {
        actions.submitted(
            actions
                .jobs
                .enqueue_reviewed_trash(paths.into_iter(), review),
        );
    }
}

pub(super) fn install(
    window: &gtk::ApplicationWindow,
    group: &gio::SimpleActionGroup,
    list: &gtk::ListView,
    directory: &Directory,
    jobs: &Jobs,
    holding: Rc<Cell<bool>>,
    #[cfg(feature = "trash-animation")] motion: motion::Source,
) {
    let actions = Rc::new(Actions {
        window: window.downgrade(),
        jobs: jobs.clone(),
        holding,
        prompts: OnceCell::new(),
    });
    disposal::install(group, list, directory, &actions);
    #[cfg(feature = "trash-animation")]
    motion.track_active(list, directory);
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
            let Some(window) = actions.window.upgrade() else {
                return;
            };
            let actions = actions.clone();
            #[cfg(feature = "trash-animation")]
            let motion = motion.clone();
            glib::spawn_future_local(async move {
                let count = paths.len();
                let dialog = (count > crate::undo::MAX_ITEMS).then(|| trash_prompt(&window, count));
                let confirmed =
                    prepare_batch(&window, &actions, dialog, count, paths, |paths, cancel| {
                        let (folder, names) = paths.basenames();
                        trash::review::Review::capture(folder, names, cancel)
                    })
                    .await;
                let Some((paths, review)) = confirmed else {
                    return;
                };
                let current = model.selection();
                if !directory.is_ready() || !directory.matches_selection(&current, &paths) {
                    actions.submitted(Err(io::Error::other(
                        "The selection changed. Review the items and try again.",
                    )));
                    return;
                }
                #[cfg(feature = "trash-animation")]
                let flight = motion.capture(&list, &directory, &current);
                actions.submitted_selection(
                    actions.jobs.enqueue_reviewed_trash(paths, review),
                    #[cfg(feature = "trash-animation")]
                    flight,
                );
            });
        }
    ));
    group.add_action(&remove);
    let restore_to = gio::SimpleAction::new("restore-trash-to", None);
    restore_to.connect_activate(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[strong]
        actions,
        move |_, _| {
            let Some((mut keys, generations)) = list
                .model()
                .and_then(|m| directory.selected_trash_keys(&m.selection()))
            else {
                return;
            };
            if let [generation] = generations.as_slice() {
                if let (Some(key), Some(generation)) = (keys.next(), *generation) {
                    glib::spawn_future_local(choose_restore_folder(
                        actions.clone(),
                        key,
                        generation,
                    ));
                } else {
                    actions.submitted(Err(io::Error::other(
                        "Could not verify the selected Trash item",
                    )));
                }
            }
        }
    ));
    group.add_action(&restore_to);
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

mod disposal;

#[cfg(test)]
mod tests;
