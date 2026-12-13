//! Exchange desktop file URIs. Only the jobs worker mutates local files.
use std::{cell::Cell, path::PathBuf, rc::Rc};

use gtk::{gdk, gio, glib, prelude::*};

use crate::{Directory, job_ui, jobs::Jobs, transfer::Action};

pub(crate) const COPIED: &str = "x-special/gnome-copied-files";
pub(crate) const URIS: &str = "text/uri-list";
const MAX_BYTES: usize = 32 * 1024 * 1024;

fn provider(directory: &Directory, action: Action) -> Option<gdk::ContentProvider> {
    let selection = directory.selection_model().selection();
    let paths = directory.selected_paths(&selection)?;
    let mut files = String::new();
    for path in paths {
        files.push_str(&gio::File::for_path(path).uri());
        files.push_str("\r\n");
    }
    let verb = if action == Action::Move {
        "cut"
    } else {
        "copy"
    };
    let copied = format!("{verb}\n{}", files.lines().collect::<Vec<_>>().join("\n"));
    Some(gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_bytes(COPIED, &glib::Bytes::from_owned(copied)),
        gdk::ContentProvider::for_bytes(URIS, &glib::Bytes::from_owned(files)),
    ]))
}

fn decode(bytes: &[u8], mime: &str) -> Result<(Action, Vec<PathBuf>), &'static str> {
    const INVALID: &str = "Expected a list of local files or folders.";
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.contains('\0') {
        return Err(INVALID);
    }
    let mut lines = text.lines();
    let action = if mime == COPIED {
        match lines.next() {
            Some("cut") => Action::Move,
            Some("copy") => Action::Copy,
            _ => return Err(INVALID),
        }
    } else {
        Action::Copy
    };
    let mut paths = Vec::new();
    for line in lines.filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (path, host) = glib::filename_from_uri(line).map_err(|_| INVALID)?;
        if host.is_some_and(|host| !host.eq_ignore_ascii_case("localhost"))
            || !path.is_absolute()
            || path.file_name().is_none()
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(INVALID);
        }
        paths.push(path);
    }
    if paths.is_empty() {
        return Err(INVALID);
    }
    Ok((action, paths))
}

async fn read_files(
    data: Result<(gio::InputStream, glib::GString), glib::Error>,
) -> Result<(Action, Vec<PathBuf>), &'static str> {
    let (stream, mime) = data.map_err(|_| "No file list is available.")?;
    let mut bytes = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(64 * 1024, glib::Priority::DEFAULT)
            .await
            .map_err(|_| "Could not read the file list.")?;
        if chunk.is_empty() {
            return decode(&bytes, &mime);
        }
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err("The file list is too large. Try a smaller selection.");
        }
        bytes.extend_from_slice(&chunk);
    }
}

struct Transfers {
    list: glib::WeakRef<gtk::Widget>,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
}

impl Transfers {
    fn error(&self, message: &str) {
        if let Some(window) = self
            .list
            .upgrade()
            .and_then(|list| list.root())
            .and_downcast::<gtk::Window>()
        {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .modal(true)
                .destroy_with_parent(true)
                .text("Could not transfer files")
                .secondary_text(message)
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
    }

    async fn submit(
        &self,
        files: Result<(Action, Vec<PathBuf>), &'static str>,
        destination: PathBuf,
        confirm: bool,
    ) -> bool {
        let (mut action, paths) = match files {
            Ok(files) => files,
            Err(error) => {
                self.error(error);
                return false;
            }
        };
        let Some(list) = self.list.upgrade() else {
            return false;
        };
        let Some(window) = list.root().and_downcast::<gtk::Window>() else {
            return false;
        };
        if confirm {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .modal(true)
                .destroy_with_parent(true)
                .text(format!(
                    "Transfer {} {} to {}?",
                    paths.len(),
                    if paths.len() == 1 { "item" } else { "items" },
                    glib::filename_display_name(&destination)
                ))
                .secondary_text(format!(
                    "From {}\nExisting items will be skipped.",
                    glib::filename_display_name(&paths[0])
                ))
                .build();
            dialog.add_button("Cancel", gtk::ResponseType::Cancel);
            dialog.add_button("Move Here", gtk::ResponseType::Apply);
            dialog.add_button("Copy Here", gtk::ResponseType::Accept);
            let response = dialog.run_future().await;
            dialog.close();
            action = match response {
                gtk::ResponseType::Accept => Action::Copy,
                gtk::ResponseType::Apply => Action::Move,
                _ => return false,
            };
        }
        let Some(app) = window.application() else {
            return false;
        };
        match self.jobs.enqueue_transfer(paths, destination, action) {
            Ok(_) => {
                job_ui::track(&app, &self.jobs, &self.holding);
                let _ = list.activate_action("win.operations", None);
                action == Action::Move
            }
            Err(error) => {
                self.error(&error.to_string());
                false
            }
        }
    }
}

pub(super) fn shortcuts(content: &gtk::Box, list: &gtk::ListView, files: &gtk::Box) {
    // Bubble so entries and selectable labels retain their own edit commands.
    // Paste also works when an empty list has no row to focus.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        list,
        #[weak]
        files,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !files.is_mapped()
                || modifiers & gtk::accelerator_get_default_mod_mask()
                    != gdk::ModifierType::CONTROL_MASK
            {
                return glib::Propagation::Proceed;
            }
            let command = match key.to_lower() {
                gdk::Key::c => "transfer.copy",
                gdk::Key::x => "transfer.cut",
                gdk::Key::v => "transfer.paste",
                _ => return glib::Propagation::Proceed,
            };
            if let Some(focus) = list.root().and_then(|root| root.focus())
                && (focus.is::<gtk::Editable>()
                    || focus.ancestor(gtk::Popover::static_type()).is_some())
            {
                return glib::Propagation::Proceed;
            }
            let _ = list.activate_action(command, None);
            glib::Propagation::Stop
        }
    ));
    content.add_controller(keys);
}

pub(super) fn install(
    list: &gtk::Widget,
    directory: &Directory,
    jobs: &Jobs,
    row_at: impl Fn(&gtk::Widget) -> Option<u32> + 'static,
) {
    let transfers = Rc::new(Transfers {
        list: list.downgrade(),
        jobs: jobs.clone(),
        holding: Rc::new(Cell::new(false)),
    });
    let group = gio::SimpleActionGroup::new();
    for (name, action) in [("copy", Action::Copy), ("cut", Action::Move)] {
        let command = gio::SimpleAction::new(name, None);
        command.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            list,
            #[strong]
            transfers,
            move |_, _| {
                if let Some(data) = provider(&directory, action)
                    && let Err(error) = list.clipboard().set_content(Some(&data))
                {
                    transfers.error(&error.to_string());
                }
            }
        ));
        group.add_action(&command);
    }
    let paste = gio::SimpleAction::new("paste", None);
    paste.connect_activate(glib::clone!(
        #[weak]
        directory,
        #[weak]
        list,
        #[strong]
        transfers,
        move |_, _| {
            let Some(destination) = directory.local_path() else {
                return;
            };
            let transfers = transfers.clone();
            let clipboard = list.clipboard();
            let owner = clipboard.content();
            glib::spawn_future_local(async move {
                let data = clipboard
                    .read_future(&[COPIED, URIS], glib::Priority::DEFAULT)
                    .await;
                let files = read_files(data).await;
                let cut = matches!(files, Ok((Action::Move, _)));
                if transfers
                    .submit(
                        files,
                        destination,
                        cut && (owner.is_none() || clipboard.content() != owner),
                    )
                    .await
                    && owner.is_some()
                    && clipboard.content() == owner
                {
                    let _ = clipboard.set_content(gdk::ContentProvider::NONE);
                }
            });
        }
    ));
    group.add_action(&paste);
    directory.bind_local_actions(&group);
    list.insert_action_group("transfer", Some(&group));

    let row_at = Rc::new(row_at);
    let drag = gtk::DragSource::new();
    // Exchange a copy of the URI list. Never ask the drag source to delete
    // anything: when Move Here is chosen, our worker owns both sides.
    drag.set_actions(gdk::DragAction::COPY);
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    drag.connect_prepare(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[strong]
        row_at,
        #[upgrade_or]
        None,
        move |_, x, y| {
            let position = row_at(&list.pick(x, y, gtk::PickFlags::DEFAULT)?)?;
            let model = directory.selection_model();
            if !model.is_selected(position) {
                model.select_item(position, true);
            }
            provider(&directory, Action::Copy)
        }
    ));
    list.add_controller(drag);
    let target = gtk::DropTargetAsync::new(
        Some(gdk::ContentFormats::new(&[URIS])),
        gdk::DragAction::COPY,
    );
    target.connect_drop(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[upgrade_or]
        false,
        move |_, drop, x, y| {
            let Some(mut destination) = directory.local_path() else {
                return false;
            };
            if let Some(widget) = list.pick(x, y, gtk::PickFlags::DEFAULT)
                && let Some(position) = row_at(&widget)
                && let Some(info) = directory.item(position).and_downcast::<gio::FileInfo>()
                && info.file_type() == gio::FileType::Directory
            {
                destination.push(info.name());
            }
            let drop = drop.clone();
            let transfers = transfers.clone();
            glib::spawn_future_local(async move {
                let files =
                    read_files(drop.read_future(&[URIS], glib::Priority::DEFAULT).await).await;
                drop.finish(if files.is_ok() {
                    gdk::DragAction::COPY
                } else {
                    gdk::DragAction::empty()
                });
                transfers.submit(files, destination, true).await;
            });
            true
        }
    ));
    directory.watch_folder(glib::clone!(
        #[weak]
        target,
        move |directory| target.set_actions(if directory.is_local() {
            gdk::DragAction::COPY
        } else {
            gdk::DragAction::empty()
        })
    ));
    list.add_controller(target);
}

#[test]
fn desktop_file_lists_preserve_names_and_reject_nonlocal_uris() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let file = PathBuf::from(OsStr::from_bytes(b"/tmp/report #1\n\xff"));
    let uri = gio::File::for_path(&file).uri();
    assert_eq!(
        decode(format!("cut\n{uri}").as_bytes(), COPIED),
        Ok((Action::Move, vec![file.clone()]))
    );
    assert_eq!(
        decode(format!("# comment\r\n{uri}\r\n").as_bytes(), URIS),
        Ok((Action::Copy, vec![file]))
    );
    for input in [
        "cut\n",
        "copy\nfile:///",
        "cut\nhttps://remote.invalid/a",
        "cut\nfile://remote.invalid/a",
        "cut\nfile:///a/../b",
        "bogus\nfile:///tmp/foo",
    ] {
        assert!(decode(input.as_bytes(), COPIED).is_err(), "{input}");
    }
}
