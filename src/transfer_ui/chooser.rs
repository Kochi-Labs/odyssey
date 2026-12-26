//! Copy and move keep the chosen names while a native folder picker is open.
use super::{allowed, chosen_folder, transfer_error};
use crate::{
    Directory,
    directory::SelectedPaths,
    i18n::tr,
    job_ui,
    jobs::Jobs,
    transfer::{Action, DestinationGuard, EntryIdentity},
};
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

pub(super) enum Sources {
    Local(SelectedPaths),
    LocalMove(SelectedPaths, Vec<EntryIdentity>),
    Share(Vec<gio::File>),
}

impl Sources {
    pub(super) fn capture(
        directory: &Directory,
        rows: &gtk::Bitset,
        action: Action,
    ) -> Option<Self> {
        if !allowed(directory, action) {
            return None;
        }
        if directory.is_local() {
            directory.selected_paths(rows).map(Self::Local)
        } else {
            crate::network::selection(directory).map(Self::Share)
        }
    }

    // Capture a compact identity per item off the UI thread. A same-name
    // replacement during the picker or queue wait must not be moved.
    async fn prepare(self, action: Action) -> Option<Self> {
        if action == Action::Move
            && let Self::Local(paths) = self
        {
            return gio::spawn_blocking(move || {
                use std::os::unix::ffi::OsStrExt;
                let (parent, names) = paths.basenames();
                let mut ids = Vec::with_capacity(paths.len());
                for name in names {
                    let path = parent.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
                    ids.push(EntryIdentity::from_meta(
                        &std::fs::symlink_metadata(path).ok()?,
                    ));
                }
                Some((paths, ids))
            })
            .await
            .ok()
            .flatten()
            .map(|(paths, ids)| Self::LocalMove(paths, ids));
        }
        Some(self)
    }

    // Check the original rows, independent of later changes to the selection.
    pub(super) fn current(
        &self,
        directory: &Directory,
        rows: &gtk::Bitset,
        action: Action,
    ) -> bool {
        if !allowed(directory, action) {
            return false;
        }
        match self {
            Self::Local(paths) | Self::LocalMove(paths, _) => {
                directory.matches_selection(rows, paths)
            }
            Self::Share(files) => {
                rows.size() == files.len() as u64
                    && gtk::BitsetIter::init_first(rows).is_some_and(|(iter, first)| {
                        std::iter::once(first)
                            .chain(iter)
                            .zip(files)
                            .all(|(pos, file)| {
                                directory.may_open(pos)
                                    && !directory.is_symlink_at(pos)
                                    && directory.file_at(pos).is_some_and(|f| f.equal(file))
                            })
                    })
            }
        }
    }

    fn submit(
        self,
        window: &gtk::Window,
        jobs: &Jobs,
        folder: gio::File,
        action: Action,
        guard: DestinationGuard,
    ) -> Result<(), String> {
        let files = match self {
            Self::LocalMove(paths, ids) if folder.is_native() => {
                let destination = folder
                    .path()
                    .ok_or_else(|| tr("Choose a writable folder.").to_string())?;
                return jobs
                    .submit_moves(
                        destination.into(),
                        guard,
                        paths.zip(ids.into_iter().map(Some)),
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string());
            }
            Self::Local(paths) if folder.is_native() => {
                let destination = folder
                    .path()
                    .ok_or_else(|| tr("Choose a writable folder.").to_string())?;
                return jobs
                    .enqueue_guarded_transfer(paths, destination, action, guard)
                    .map(|_| ())
                    .map_err(|e| e.to_string());
            }
            Self::Local(paths) | Self::LocalMove(paths, _) => {
                paths.map(gio::File::for_path).collect()
            }
            Self::Share(files) => files,
        };
        if crate::network::submit(window, files, folder, action == Action::Move) {
            Ok(())
        } else {
            Err(tr("Check the selected files and destination and try again.").to_string())
        }
    }
}

fn picker(
    window: &gtk::ApplicationWindow,
    directory: &Directory,
    action: Action,
) -> gtk::FileChooserNative {
    let (title, accept) = match action {
        Action::Copy => (tr("Copy files to a folder"), tr("Copy")),
        Action::Move => (tr("Move files to a folder"), tr("Move")),
    };
    let chooser = gtk::FileChooserNative::new(
        Some(&title),
        Some(window),
        gtk::FileChooserAction::SelectFolder,
        Some(&accept),
        Some(&tr("Cancel")),
    );
    chooser.set_modal(true);
    crate::style::dialog::folders_only(&chooser);
    let _ = chooser.set_current_folder(directory.file().as_ref());
    chooser
}

pub(crate) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
    button: &gtk::MenuButton,
    jobs: &Jobs,
    holding: Rc<Cell<bool>>,
) {
    for (name, action) in [
        ("copy-files-to", Action::Copy),
        ("move-files-to", Action::Move),
    ] {
        let command = gio::SimpleAction::new(name, None);
        command.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            directory,
            #[weak]
            button,
            #[strong]
            jobs,
            #[strong]
            holding,
            move |_, _| {
                let rows = directory.selection_model().selection();
                let sources = Sources::capture(&directory, &rows, action);
                let jobs = jobs.clone();
                let holding = holding.clone();
                glib::spawn_future_local(async move {
                    let ready = match sources {
                        Some(sources) => sources.prepare(action).await,
                        None => None,
                    };
                    if button.root().is_none() {
                        return;
                    }
                    let Some(sources) =
                        ready.filter(|sources| sources.current(&directory, &rows, action))
                    else {
                        transfer_error(
                            window.upcast_ref(),
                            &tr("Check the selected files and destination and try again."),
                        );
                        return;
                    };
                    let chooser = picker(&window, &directory, action);
                    let answer = chooser.run_future().await;
                    let folder = chooser.file();
                    chooser.destroy();
                    if answer != gtk::ResponseType::Accept {
                        return;
                    }
                    let Some(folder) = folder else {
                        transfer_error(window.upcast_ref(), &tr("Choose a writable folder."));
                        return;
                    };
                    let guard = chosen_folder(window.upcast_ref(), &folder).await;
                    let Some(app) = window.application() else {
                        return;
                    };
                    if button.root().is_none() {
                        return;
                    }
                    let Some(guard) = guard.filter(|_| sources.current(&directory, &rows, action))
                    else {
                        transfer_error(
                            window.upcast_ref(),
                            &tr("Check the selected files and destination and try again."),
                        );
                        return;
                    };
                    let local = directory.is_local() && folder.is_native();
                    match sources.submit(window.upcast_ref(), &jobs, folder, action, guard) {
                        Ok(()) if local => {
                            job_ui::track(&app, &jobs, &holding);
                            button.popup();
                        }
                        Ok(()) => (),
                        Err(message) => transfer_error(window.upcast_ref(), &message),
                    }
                });
            }
        ));
        actions.add_action(&command);
    }
}
