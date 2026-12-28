//! Exchange validated file URIs. Keep native batches on the local queue.
pub(crate) mod chooser;
pub(crate) mod conflict;
use std::{cell::Cell, rc::Rc};

use gtk::{gdk, gio, glib, prelude::*};
use odyssey_core::backend::Action as Capability;

use crate::{
    Directory,
    i18n::tr,
    job_ui,
    jobs::Jobs,
    transfer::{Action, DestinationGuard},
};

pub(crate) const COPIED: &str = "x-special/gnome-copied-files";
pub(crate) const URIS: &str = "text/uri-list";
const KDE_CUT: &str = "application/x-kde-cutselection";
const MAX_BYTES: usize = 32 * 1024 * 1024;

pub(crate) fn append_destinations(menu: &gio::Menu, show_move: bool) {
    menu.append(Some(&tr("Copy Files To…")), Some("win.copy-files-to"));
    if show_move {
        menu.append(Some(&tr("Move Files To…")), Some("win.move-files-to"));
    }
}

fn allowed(directory: &Directory, action: Action) -> bool {
    directory.capabilities().allows(match action {
        Action::Copy => Capability::Copy,
        Action::Move => Capability::Modify,
    })
}

fn provider(directory: &Directory, action: Action) -> Option<gdk::ContentProvider> {
    if !allowed(directory, action) {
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
    if directory.is_local() {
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
        gdk::ContentProvider::for_bytes(
            KDE_CUT,
            &glib::Bytes::from_static(if action == Action::Move { b"1" } else { b"0" }),
        ),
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
    } else if mime == URIS {
        Action::Copy
    } else {
        return Err(INVALID);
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
        if line.contains(['?', '#']) || line.chars().any(char::is_control) {
            return Err(INVALID);
        }
        let (path, host) = glib::filename_from_uri(line).map_err(|_| INVALID)?;
        if host.is_some_and(|host| !host.eq_ignore_ascii_case("localhost"))
            || !path.is_absolute()
            || path.file_name().is_none()
            // Path::components normalizes "." away, which can turn a
            // dropped "folder/%2e" into a request to trash the folder.
            || path.as_os_str().as_encoded_bytes().split(|&b| b == b'/')
                .any(|part| matches!(part, b"." | b".."))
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
    decode(&read_bytes(&stream, MAX_BYTES).await?, &mime)
}

async fn read_bytes(stream: &gio::InputStream, limit: usize) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future((64 * 1024).min(limit + 1), glib::Priority::DEFAULT)
            .await
            .map_err(|_| "Could not read the file list.")?;
        if chunk.is_empty() {
            return Ok(bytes);
        }
        if bytes.len() + chunk.len() > limit {
            return Err("The file list is too large. Try a smaller selection.");
        }
        bytes.extend_from_slice(&chunk);
    }
}

async fn read_clipboard(
    clipboard: &gdk::Clipboard,
) -> Result<(Action, Vec<gio::File>), &'static str> {
    let formats = clipboard.formats();
    // A GNOME offer has the operation and list together. Only consult KDE's
    // separate marker when reading a plain URI list.
    if formats.contain_mime_type(COPIED) {
        return read_files(
            clipboard
                .read_future(&[COPIED], glib::Priority::DEFAULT)
                .await,
        )
        .await;
    }
    let mut files = read_files(
        clipboard
            .read_future(&[URIS], glib::Priority::DEFAULT)
            .await,
    )
    .await?;
    if formats.contain_mime_type(KDE_CUT) {
        let (stream, _) = clipboard
            .read_future(&[KDE_CUT], glib::Priority::DEFAULT)
            .await
            .map_err(|_| "Could not read the clipboard operation.")?;
        files.0 = match read_bytes(&stream, 1).await?.as_slice() {
            b"1" => Action::Move,
            b"0" => Action::Copy,
            _ => return Err("Invalid clipboard operation."),
        };
    }
    Ok(files)
}

fn transfer_error(window: &gtk::Window, message: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .text(tr("Could not transfer files"))
        .secondary_text(message)
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

// Recheck an explicitly selected folder after the clipboard or chooser returns.
// The worker still owns the final permission and identity checks.
async fn chosen_folder(window: &gtk::Window, folder: &gio::File) -> Option<DestinationGuard> {
    if !crate::places::backend(folder)
        .capabilities()
        .allows(Capability::Modify)
    {
        return None;
    }
    let guard = DestinationGuard::interactive(window);
    if folder.is_native() {
        let path = folder.path()?;
        return gio::spawn_blocking(move || guard.select(&path).ok().map(|()| guard))
            .await
            .ok()
            .flatten();
    }
    folder
        .query_info_future(
            "standard::type,standard::is-symlink,access::can-write",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await
        .is_ok_and(|info| {
            info.file_type() == gio::FileType::Directory
                && !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
                && (!info.has_attribute(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE)
                    || info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE))
        })
        .then_some(guard)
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
            transfer_error(&window, message);
        }
    }

    async fn submit(
        &self,
        files: Result<(Action, Vec<gio::File>), &'static str>,
        destination: gio::File,
        child: Option<u32>,
        confirm: bool,
        cut_owner: Option<&gdk::ContentProvider>,
    ) {
        const CHANGED: &str =
            "Destination changed or is no longer writable. Check the folder and try again.";
        let (mut action, paths) = match files {
            Ok(files) => files,
            Err(error) => {
                self.error(error);
                return;
            }
        };
        let Some(list) = self.list.upgrade() else {
            return;
        };
        let Some(window) = list.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if !self.accepts(&destination, child) {
            self.error(CHANGED);
            return;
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
                        "Conflicts stop for review. Existing items are never overwritten."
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
                _ => return,
            };
        }
        let guard = if child.is_some() {
            let Some(guard) = chosen_folder(&window, &destination).await else {
                self.error(CHANGED);
                return;
            };
            guard
        } else {
            DestinationGuard::interactive(&window)
        };
        if !self.accepts(&destination, child) {
            self.error(CHANGED);
            return;
        }
        let Some(app) = window.application() else {
            return;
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
            return;
        }
        let paths = paths.into_iter().map(|f| f.path().unwrap());
        match self
            .jobs
            .enqueue_guarded_transfer(paths, destination.path().unwrap(), action, guard)
        {
            Ok(id) => {
                job_ui::track(&app, &self.jobs, &self.holding);
                if action == Action::Move
                    && let Some(owner) = cut_owner
                {
                    let clipboard = list.clipboard();
                    let owner = owner.downgrade();
                    let jobs = self.jobs.clone();
                    glib::spawn_future_local(async move {
                        if jobs.wait_for_success(id).await
                            && let Some(owner) = owner.upgrade()
                            && clipboard.content().as_ref() == Some(&owner)
                        {
                            let _ = clipboard.set_content(gdk::ContentProvider::NONE);
                        }
                    });
                }
            }
            Err(error) => {
                self.error(&error.to_string());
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
                gdk::Key::d => "siblings.duplicate",
                _ => return glib::Propagation::Proceed,
            };
            if let Some(focus) = list.root().and_then(|root| root.focus())
                && (focus.is::<gtk::Editable>()
                    || focus.is::<gtk::TextView>()
                    || focus.ancestor(gtk::Popover::static_type()).is_some()
                    || (key.to_lower() == gdk::Key::d && !focus.is_ancestor(&files)))
            {
                return glib::Propagation::Proceed;
            }
            let _ = list.activate_action(command, None);
            glib::Propagation::Stop
        }
    ));
    content.add_controller(keys);
}

pub(super) fn drop_target() -> gtk::DropTargetAsync {
    gtk::DropTargetAsync::new(
        // Also match typed GTK file lists that GDK can serialize to URIs.
        // Read the bytes below so every format passes the same validation.
        Some(gdk::ContentFormats::new(&[URIS, COPIED]).union_serialize_types()),
        gdk::DragAction::COPY,
    )
}

pub(super) async fn read_drop(drop: &gdk::Drop) -> Result<(Action, Vec<gio::File>), &'static str> {
    read_files(
        drop.read_future(&[URIS, COPIED], glib::Priority::DEFAULT)
            .await,
    )
    .await
}

// Only Odyssey's worker may remove a source when Move or Trash is confirmed.
pub(super) fn finish_drop(drop: &gdk::Drop, accepted: bool) {
    drop.finish(if accepted {
        gdk::DragAction::COPY
    } else {
        gdk::DragAction::empty()
    });
}

// A view item fills its entire cell, including the gaps between icons and
// the unused end of an ellipsized label. Leave those gaps to GTK's marquee.
// Drop targets and context menus can still use the full row.
fn on_drag_content(view: &gtk::Widget, x: f64, y: f64, picked: &gtk::Widget) -> bool {
    if picked.is::<gtk::Image>() {
        return true;
    }
    let Some(label) = picked.downcast_ref::<gtk::Label>() else {
        return false;
    };
    if !label.has_css_class("odyssey-file-name")
        && !label.has_css_class("od-grid-name")
        && !label.has_css_class("odyssey-archive-name")
    {
        return false;
    }
    let Some(point) = view.compute_point(label, &gtk::graphene::Point::new(x as f32, y as f32))
    else {
        return false;
    };
    let (left, top) = label.layout_offsets();
    let scale = gtk::pango::SCALE as f32;
    label
        .layout()
        .xy_to_index(
            ((point.x() - left as f32) * scale) as i32,
            ((point.y() - top as f32) * scale) as i32,
        )
        .0
}

// GTK's marquee can claim the pointer before DragSource reaches its drag
// threshold. Reject just that marquee sequence over file content. Changing
// enable-rubberband during dispatch would remove a live event controller.
pub(crate) fn install_file_drag(
    view: &gtk::Widget,
    selected: impl Fn(&gtk::Widget) -> bool + 'static,
    offer: impl Fn() -> Option<gdk::ContentProvider> + 'static,
) {
    // Both gestures must agree on the origin. Never select a new item or
    // export the old group when starting a rectangle on an unselected name.
    let transfer = Rc::new(move |view: &gtk::Widget, x, y| {
        view.pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|hit| on_drag_content(view, x, y, &hit) && selected(&hit))
    });
    let controllers = view.observe_controllers();
    let before = controllers
        .iter::<glib::Object>()
        .flatten()
        .collect::<Vec<_>>();
    view.set_property("enable-rubberband", true);
    for controller in controllers.iter::<glib::Object>().flatten() {
        if !before.contains(&controller)
            && let Ok(marquee) = controller.downcast::<gtk::GestureDrag>()
        {
            let transfer = transfer.clone();
            marquee.connect_begin(move |gesture, sequence| {
                if let Some(view) = gesture.widget()
                    && let Some((x, y)) = gesture.point(sequence)
                    && transfer(&view, x, y)
                {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
            });
        }
    }
    // Never ask the source to delete anything. Move and Trash are handled
    // by our worker after confirmation.
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    drag.connect_prepare(move |drag, x, y| {
        if transfer(&drag.widget()?, x, y) {
            offer()
        } else {
            None
        }
    });
    view.add_controller(drag);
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
    for (name, into) in [("paste", false), ("paste-into", true)] {
        let paste = gio::SimpleAction::new(name, None);
        paste.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            list,
            #[strong]
            transfers,
            move |_, _| {
                if !directory.capabilities().allows(Capability::Modify) {
                    return;
                }
                let (destination, child) = if into {
                    let selected = directory.selection_model().selection();
                    if selected.size() != 1 {
                        return;
                    }
                    let position = selected.minimum();
                    (directory.child_folder(position), Some(position))
                } else {
                    (directory.file(), None)
                };
                let Some(destination) = destination else {
                    return;
                };
                let transfers = transfers.clone();
                let clipboard = list.clipboard();
                let owner = clipboard.content();
                // External owners all report None. Watch changes from activation
                // through the last read to avoid mixing two different offers.
                let changed = Rc::new(Cell::new(false));
                let handler = clipboard.connect_changed({
                    let changed = changed.clone();
                    move |_| changed.set(true)
                });
                glib::spawn_future_local(async move {
                    let files = read_clipboard(&clipboard).await;
                    clipboard.disconnect(handler);
                    if changed.get() {
                        return;
                    }
                    let cut = matches!(files, Ok((Action::Move, _)));
                    transfers
                        .submit(
                            files,
                            destination,
                            child,
                            cut && owner.is_none(),
                            owner.as_ref().filter(|_| cut),
                        )
                        .await;
                });
            }
        ));
        group.add_action(&paste);
    }
    crate::network::bind(directory, &group);
    list.insert_action_group("transfer", Some(&group));

    let row_at = Rc::new(row_at);
    install_file_drag(
        list,
        glib::clone!(
            #[weak]
            directory,
            #[strong]
            row_at,
            #[upgrade_or]
            false,
            move |hit| {
                directory.capabilities().allows(Capability::Copy)
                    && row_at(hit).is_some_and(|pos| directory.selection_model().is_selected(pos))
            }
        ),
        glib::clone!(
            #[weak]
            directory,
            #[upgrade_or]
            None,
            move || provider(&directory, Action::Copy)
        ),
    );
    let target = drop_target();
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
                let files = read_drop(&drop).await;
                finish_drop(&drop, files.is_ok());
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
            for name in ["copy", "cut", "paste", "paste-into"] {
                actions.add_action(&gio::SimpleAction::new(name, None));
            }
            crate::network::bind(&directory, &actions);
            let enabled = || {
                ["copy", "cut", "paste", "paste-into"].map(|name| actions.is_action_enabled(name))
            };
            assert_eq!(enabled(), [true; 4]);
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
            let rows = selection.selection();
            let captured = chooser::Sources::capture(&directory, &rows, Action::Move).unwrap();
            assert!(captured.current(&directory, &rows, Action::Move));
            assert!(transfers.accepts(&remote, None));
            assert!(transfers.accepts(&child, Some(0)));
            assert!(!transfers.accepts(&remote.child("other"), Some(0)));
            directory.set_read_only(true);
            assert!(!captured.current(&directory, &rows, Action::Move));
            assert!(captured.current(&directory, &rows, Action::Copy));
            assert!(chooser::Sources::capture(&directory, &rows, Action::Move).is_none());
            assert_eq!(enabled(), [true, false, false, false]);
            assert!(provider(&directory, Action::Copy).is_some());
            assert!(provider(&directory, Action::Move).is_none());
            assert!(!transfers.accepts(&remote, None));
            assert!(!transfers.accepts(&child, Some(0)));
            directory.set_read_only(false);
            directory.mark_stale();
            assert!(!captured.current(&directory, &rows, Action::Copy));
            assert_eq!(enabled(), [false; 4]);
            assert!(provider(&directory, Action::Copy).is_none());
            assert!(!transfers.accepts(&remote, None));
            assert!(!transfers.accepts(&child, Some(0)));
            directory.open(&local);
            assert_eq!(enabled(), [true; 4]);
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
        "cut\nfile:///a/%2e",
        "cut\nfile:///a?query",
        "cut\nfile:///a\rb",
        "bogus\nfile:///tmp/foo",
    ] {
        assert!(decode(input.as_bytes(), COPIED).is_err(), "{input}");
    }
}

#[cfg(test)]
mod tests;
