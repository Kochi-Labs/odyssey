//! Exchange validated file URIs. Keep native batches on the local queue.
use std::{cell::Cell, rc::Rc};

use gtk::{gdk, gio, glib, prelude::*};
use odyssey_core::backend::{Action as Capability, Backend};

use crate::{Directory, job_ui, jobs::Jobs, transfer::Action};

pub(crate) const COPIED: &str = "x-special/gnome-copied-files";
pub(crate) const URIS: &str = "text/uri-list";
const MAX_BYTES: usize = 32 * 1024 * 1024;

fn provider(directory: &Directory, action: Action) -> Option<gdk::ContentProvider> {
    let access = directory.capabilities();
    if !access.allows(match action {
        Action::Copy => Capability::Copy,
        Action::Move => Capability::Modify,
    }) {
        return None;
    }
    let mut files = String::new();
    let mut copied = String::from(if action == Action::Move {
        "cut"
    } else {
        "copy"
    });
    let mut add = |file: gio::File| {
        let uri = file.uri();
        copied.push('\n');
        copied.push_str(&uri);
        files.push_str(&uri);
        files.push_str("\r\n");
    };
    if access.backend == Backend::Native {
        for path in directory.selected_paths(&directory.selection_model().selection())? {
            add(gio::File::for_path(path));
        }
    } else {
        for file in crate::network::selection(directory)? {
            add(file);
        }
    }
    if files.is_empty() {
        return None;
    }
    Some(gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_bytes(COPIED, &glib::Bytes::from_owned(copied)),
        gdk::ContentProvider::for_bytes(URIS, &glib::Bytes::from_owned(files)),
    ]))
}

fn decode(bytes: &[u8], mime: &str) -> Result<(Action, Vec<gio::File>), &'static str> {
    const INVALID: &str = "Expected local files or supported share addresses.";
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
        if !line.starts_with("file:") {
            let file = crate::places::remote_folder(line)?;
            if file.basename().is_none_or(|n| n.file_name().is_none()) || file.parent().is_none() {
                return Err(INVALID);
            }
            paths.push(file);
            continue;
        }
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
        paths.push(gio::File::for_path(path));
    }
    if paths.is_empty() {
        return Err(INVALID);
    }
    Ok((action, paths))
}

async fn read_files(
    data: Result<(gio::InputStream, glib::GString), glib::Error>,
) -> Result<(Action, Vec<gio::File>), &'static str> {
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
    directory: glib::WeakRef<Directory>,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
}

impl Transfers {
    // A clipboard read or a modal choice can outlive the target pane's
    // listing. Never reinterpret a recycled drop row as a new destination.
    fn accepts(&self, destination: &gio::File, child: Option<u32>) -> bool {
        let Some(directory) = self.directory.upgrade() else {
            return false;
        };
        let access = directory.capabilities();
        if !access.allows(Capability::Modify) {
            return false;
        }
        match child {
            None => directory.file(),
            Some(position) if access.backend == Backend::Native => directory.file_at(position),
            Some(position) => directory.child_folder(position),
        }
        .is_some_and(|current| current.equal(destination))
    }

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
        files: Result<(Action, Vec<gio::File>), &'static str>,
        destination: gio::File,
        child: Option<u32>,
        confirm: bool,
        cut_owner: Option<&gdk::ContentProvider>,
    ) -> bool {
        const CHANGED: &str =
            "Destination changed or is no longer writable. Check the folder and try again.";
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
        if !self.accepts(&destination, child) {
            self.error(CHANGED);
            return false;
        }
        let remote = !destination.is_native() || paths.iter().any(|f| !f.is_native());
        if confirm || remote {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .modal(true)
                .destroy_with_parent(true)
                .text(format!(
                    "Transfer {} {} to {}?",
                    paths.len(),
                    if paths.len() == 1 { "item" } else { "items" },
                    destination.parse_name()
                ))
                .secondary_text(format!(
                    "From {}\n{}",
                    paths[0].parse_name(),
                    if remote {
                        "Conflicts stop for review. Cross-server moves retain the original."
                    } else {
                        "Existing items will be skipped."
                    }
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
            if !self.accepts(&destination, child) {
                self.error(CHANGED);
                return false;
            }
        }
        let Some(app) = window.application() else {
            return false;
        };
        if remote {
            crate::network::submit_with_owner(
                &window,
                paths,
                destination,
                action == Action::Move,
                cut_owner,
            );
            // The asynchronous worker clears a cut only after every rename succeeds.
            return false;
        }
        let paths = paths.into_iter().map(|f| f.path().unwrap());
        match self
            .jobs
            .enqueue_transfer(paths, destination.path().unwrap(), action)
        {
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
        directory: directory.downgrade(),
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
            let Some(destination) = directory
                .file()
                .filter(|_| directory.capabilities().allows(Capability::Modify))
            else {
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
                        None,
                        cut && (owner.is_none() || clipboard.content() != owner),
                        owner.as_ref().filter(|_| cut),
                    )
                    .await
                    && cut
                    && owner.is_some()
                    && clipboard.content() == owner
                {
                    let _ = clipboard.set_content(gdk::ContentProvider::NONE);
                }
            });
        }
    ));
    group.add_action(&paste);
    crate::network::bind(directory, &group);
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
            let Some(mut destination) = directory
                .file()
                .filter(|_| directory.capabilities().allows(Capability::Modify))
            else {
                return false;
            };
            let child = if let Some(widget) = list.pick(x, y, gtk::PickFlags::DEFAULT)
                && let Some(position) = row_at(&widget)
                && let Some(info) = directory.item(position).and_downcast::<gio::FileInfo>()
                && info.file_type() == gio::FileType::Directory
            {
                destination = destination.child(info.name());
                Some(position)
            } else {
                None
            };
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
                transfers
                    .submit(files, destination, child, true, None)
                    .await;
            });
            true
        }
    ));
    let update = glib::clone!(
        #[weak]
        target,
        move |directory: &Directory| target.set_actions(
            if directory.capabilities().allows(Capability::Modify) {
                gdk::DragAction::COPY
            } else {
                gdk::DragAction::empty()
            }
        )
    );
    directory.watch_folder(update.clone());
    directory.connect_read_only_notify(update.clone());
    directory.connect_status_notify(update);
    list.add_controller(target);
}

#[test]
#[ignore = "requires GTK and a private D-Bus session"]
fn delayed_transfer_rechecks_share_and_child_drop_targets() {
    use crate::{
        scan::{RemoteListing, SortKey},
        tests::wait_for,
    };
    crate::tests::in_private_trash_session(
        "transfer_ui::delayed_transfer_rechecks_share_and_child_drop_targets",
        |home| {
            gtk::init().unwrap();
            let source = tempfile::tempdir().unwrap();
            std::fs::create_dir(source.path().join("child")).unwrap();
            let listing = glib::MainContext::default()
                .block_on(RemoteListing::read(
                    &gio::File::for_path(source.path()),
                    SortKey::Name,
                ))
                .unwrap();
            let local = gio::File::for_path(home);
            let remote = gio::Vfs::local().file_for_uri("sftp://sam@example.invalid/reports");
            let directory = Directory::for_folder(&local);
            let actions = gio::SimpleActionGroup::new();
            for name in ["copy", "cut", "paste"] {
                actions.add_action(&gio::SimpleAction::new(name, None));
            }
            crate::network::bind(&directory, &actions);
            let enabled = || ["copy", "cut", "paste"].map(|name| actions.is_action_enabled(name));
            assert_eq!(enabled(), [true; 3]);
            directory.open_with_listing(&remote, Some(listing));
            wait_for(|| directory.is_ready());
            let selection = directory.selection_model();
            selection.select_item(0, true);
            assert!(provider(&directory, Action::Move).is_some());
            let transfers = Transfers {
                list: glib::WeakRef::new(),
                directory: directory.downgrade(),
                jobs: Jobs::default(),
                holding: Rc::default(),
            };
            let child = directory.child_folder(0).unwrap();
            assert!(transfers.accepts(&remote, None));
            assert!(transfers.accepts(&child, Some(0)));
            assert!(!transfers.accepts(&remote.child("other"), Some(0)));
            directory.set_read_only(true);
            assert_eq!(enabled(), [true, false, false]);
            assert!(provider(&directory, Action::Copy).is_some());
            assert!(provider(&directory, Action::Move).is_none());
            assert!(!transfers.accepts(&remote, None));
            assert!(!transfers.accepts(&child, Some(0)));
            directory.set_read_only(false);
            directory.mark_stale();
            assert_eq!(enabled(), [false; 3]);
            assert!(provider(&directory, Action::Copy).is_none());
            assert!(!transfers.accepts(&remote, None));
            assert!(!transfers.accepts(&child, Some(0)));
            directory.open(&local);
            assert_eq!(enabled(), [true; 3]);
            assert!(!transfers.accepts(&remote, None));
            assert!(!transfers.accepts(&child, Some(0)));
            directory.stop();
        },
    );
}

#[test]
fn desktop_file_lists_preserve_names_and_reject_unsafe_uris() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let file = gio::File::for_path(OsStr::from_bytes(b"/tmp/report #1\n\xff"));
    let uri = file.uri();
    for (payload, mime, expected) in [
        (format!("cut\n{uri}"), COPIED, Action::Move),
        (format!("# comment\r\n{uri}\r\n"), URIS, Action::Copy),
    ] {
        let (action, files) = decode(payload.as_bytes(), mime).unwrap();
        assert_eq!(action, expected);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path(), file.path());
    }
    let (_, remote) = decode(b"copy\nsftp://sam@example.invalid/path/File%20A", COPIED).unwrap();
    assert!(remote[0].has_uri_scheme("sftp"));
    for input in [
        "copy\nsftp://sam:secret@example.invalid/a",
        "copy\ndavs://example.invalid/a?token",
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
