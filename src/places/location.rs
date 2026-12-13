use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
};

use gtk::{gdk, gio, glib, prelude::*};

use crate::Directory;

fn local_path(text: &str, home: &Path) -> Option<PathBuf> {
    let path = Path::new(text);
    if path.is_absolute() {
        Some(path.into())
    } else {
        path.strip_prefix("~").ok().map(|part| home.join(part))
    }
}

fn remote_folder(text: &str) -> Result<gio::File, &'static str> {
    const INVALID: &str =
        "Enter a folder path or an sftp://, dav:// or davs:// address with a host.";
    let flags = glib::UriFlags::HAS_PASSWORD
        | glib::UriFlags::HAS_AUTH_PARAMS
        | glib::UriFlags::ENCODED_PATH;
    let uri = glib::Uri::parse(text, flags).map_err(|_| INVALID)?;
    if !matches!(uri.scheme().as_str(), "sftp" | "dav" | "davs")
        || uri.host().is_none_or(|host| host.is_empty())
    {
        return Err(INVALID);
    }
    // The location is displayed, copied and retained in history. Credentials
    // belong in the mount operation, never in the GFile.
    if uri.password().is_some()
        || uri.auth_params().is_some()
        || uri.user().is_some_and(|user| user.contains([':', ';']))
        || uri.query().is_some()
        || uri.fragment().is_some()
    {
        return Err("Omit passwords, queries and fragments. Sign in when prompted.");
    }
    Ok(gio::File::for_uri(text))
}

async fn check_folder(
    file: gio::File,
    owner: glib::WeakRef<gtk::Entry>,
) -> Result<(), glib::Error> {
    let probe = || {
        file.enumerate_children_future(
            gio::FILE_ATTRIBUTE_STANDARD_NAME,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
    };
    let children = match probe().await {
        Err(error) if !file.is_native() && error.matches(gio::IOErrorEnum::NotMounted) => {
            let window = owner
                .upgrade()
                .and_then(|entry| entry.root())
                .and_downcast::<gtk::Window>();
            let prompt = gtk::MountOperation::new(window.as_ref());
            // Some WebDAV servers return HTTP 401 even when the user
            // explicitly dismissed the credentials prompt.
            let cancelled = Rc::new(Cell::new(false));
            let reply = cancelled.clone();
            prompt.connect_reply(move |_, result| {
                reply.set(result == gio::MountOperationResult::Aborted);
            });
            let mounted = file
                .mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&prompt))
                .await;
            if cancelled.get() {
                return Err(glib::Error::new(
                    gio::IOErrorEnum::Cancelled,
                    "Sign-in cancelled",
                ));
            }
            if let Err(error) = mounted
                && !error.matches(gio::IOErrorEnum::AlreadyMounted)
            {
                return Err(error);
            }
            probe().await?
        }
        result => result?,
    };
    children.close_future(glib::Priority::DEFAULT).await
}

// Typed locations and bookmarks use the same check. Only a successful
// open reaches Directory (and therefore the existing navigation history).
pub(crate) struct Location {
    pub label: gtk::Label,
    entry: gtk::Entry,
    error: gtk::Label,
    list: gtk::ListView,
    pub directory: Directory,
    cancel_button: gtk::Button,
    pending: RefCell<Option<(gio::File, glib::JoinHandle<()>)>>,
}

impl Drop for Location {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Location {
    pub fn new(directory: &Directory, list: &gtk::ListView) -> Rc<Self> {
        let location = Rc::new(Self {
            label: gtk::Label::builder()
                .xalign(0.0)
                .selectable(true)
                .single_line_mode(true)
                .css_classes(["odyssey-path"])
                .ellipsize(gtk::pango::EllipsizeMode::Start)
                .build(),
            entry: gtk::Entry::builder()
                .placeholder_text("Folder path or SFTP / WebDAV address")
                .tooltip_text("Folder location (Ctrl+L)")
                .visible(false)
                .build(),
            error: gtk::Label::builder()
                .visible(false)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .css_classes(["error"])
                .build(),
            directory: directory.clone(),
            list: list.clone(),
            cancel_button: gtk::Button::builder()
                .label("Cancel connection")
                .halign(gtk::Align::Start)
                .visible(false)
                .build(),
            pending: RefCell::default(),
        });
        location.cancel_button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| {
                location.dismiss();
                location.list.grab_focus();
            }
        ));
        directory.connect_file_notify(glib::clone!(
            #[weak]
            location,
            move |_| location.dismiss()
        ));
        location.entry.connect_changed(glib::clone!(
            #[weak]
            location,
            move |_| location.cancel()
        ));
        location.entry.connect_activate(glib::clone!(
            #[weak]
            location,
            move |entry| {
                if let Some(path) = local_path(&entry.text(), &glib::home_dir()) {
                    location.open(&path);
                } else {
                    match remote_folder(&entry.text()) {
                        Ok(file) => location.open_file(file),
                        Err(message) => {
                            if entry.text().contains("://") {
                                entry.set_text("");
                            }
                            location.show_error(message);
                        }
                    }
                }
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            location,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                location.dismiss();
                location.list.grab_focus();
                glib::Propagation::Stop
            }
        ));
        location.entry.add_controller(keys);
        location
    }

    pub fn append_to(&self, heading: &gtk::Box) {
        heading.append(&self.label);
        heading.append(&self.entry);
        heading.append(&self.cancel_button);
        heading.append(&self.error);
    }

    pub fn action(self: &Rc<Self>) -> gio::SimpleAction {
        let edit = gio::SimpleAction::new("location", None);
        let location = self.clone();
        edit.connect_activate(move |_, _| {
            location.cancel();
            // Never submit a lossy display name as an actual path.
            let text = location.directory.file().and_then(|file| {
                if file.is_native() {
                    file.path()?.to_str().map(String::from)
                } else if !file.has_uri_scheme("trash") {
                    Some(file.uri().into())
                } else {
                    None
                }
            });
            location.entry.set_text(text.as_deref().unwrap_or(""));
            location.label.hide();
            location.entry.set_visible(true);
            location.entry.grab_focus();
            location.entry.select_region(0, -1);
        });
        edit
    }

    fn cancel(&self) {
        if let Some((_, task)) = self.pending.take() {
            // Dropping the active GIO future cancels its GCancellable and
            // prevents a late reply from navigating away from a newer visit.
            task.abort();
        }
        self.cancel_button.hide();
        self.error.hide();
    }

    fn dismiss(&self) {
        self.cancel();
        self.entry.hide();
        self.label.set_visible(true);
    }

    fn show_error(&self, message: &str) {
        self.error.set_label(message);
        self.error.set_visible(true);
    }

    pub fn open(self: &Rc<Self>, path: &Path) {
        self.open_file(gio::File::for_path(path));
    }

    pub(super) fn open_file(self: &Rc<Self>, file: gio::File) {
        let check = check_folder(file.clone(), self.entry.downgrade());
        self.request(file, check);
    }

    fn request(
        self: &Rc<Self>,
        file: gio::File,
        check: impl Future<Output = Result<(), glib::Error>> + 'static,
    ) {
        self.cancel();
        self.cancel_button.set_visible(!file.is_native());
        let location = Rc::downgrade(self);
        let task = glib::spawn_future_local(async move {
            let result = check.await;
            let Some(location) = location.upgrade() else {
                return;
            };
            let Some((file, _)) = location.pending.take() else {
                return;
            };
            location.cancel_button.hide();
            match result {
                Ok(()) => {
                    location.dismiss();
                    location.directory.open(&file);
                    location.list.grab_focus();
                }
                Err(error)
                    if error.matches(gio::IOErrorEnum::Cancelled)
                        || error.matches(gio::IOErrorEnum::FailedHandled) =>
                {
                    location.dismiss();
                    location.list.grab_focus();
                }
                Err(error) if file.is_native() => {
                    location.show_error(&format!("Could not open {}. {error}", file.parse_name()));
                }
                Err(error) if error.matches(gio::IOErrorEnum::NotSupported) => {
                    location.show_error("Could not open this location. Check that the matching GVfs backend is installed.");
                }
                Err(error) => {
                    location.show_error(&format!(
                        "Could not open this location. {error}\nCheck the connection and try again with Enter or Ctrl+L."
                    ));
                }
            }
        });
        self.pending.replace(Some((file, task)));
    }

    pub(super) fn removed(&self, root: &gio::File) {
        let on_mount = |file: &gio::File| file.equal(root) || file.has_prefix(root);
        if self.directory.file().as_ref().is_some_and(on_mount) {
            self.directory.open(&gio::File::for_path(glib::home_dir()));
            self.show_error("Volume disconnected. Reconnect it in Places or use Ctrl+L to open its address again.");
        } else if self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|(file, _)| on_mount(file))
        {
            self.cancel();
            self.show_error("Volume disconnected. Reconnect it and try again.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_addresses_reject_secrets_and_missing_hosts() {
        for input in [
            "sftp://sam@example.invalid/a%20b",
            "dav://localhost:8080/team/",
            "davs://[::1]/reports",
        ] {
            let file = remote_folder(input).unwrap();
            assert!(!file.is_native());
            assert!(file.has_uri_scheme(input.split_once(':').unwrap().0));
        }
        for input in [
            "sftp:///missing-host",
            "sftp://sam:secret@example.invalid/",
            "sftp://sam%3Asecret@example.invalid/",
            "dav://sam;secret@example.invalid/",
            "davs://example.invalid/share?token=secret",
            "davs://example.invalid/share#secret",
            "file:///tmp",
            "https://example.invalid/",
        ] {
            assert!(remote_folder(input).is_err());
        }
    }

    #[test]
    #[ignore = "requires GTK and a private D-Bus session"]
    fn remote_history_cancel_and_disconnect() {
        use crate::places::tests::wait_for;
        crate::tests::in_private_trash_session(
            "places::location::tests::remote_history_cancel_and_disconnect",
            |home| {
                gtk::init().unwrap();
                let local = gio::File::for_path(home);
                let directory = Directory::for_folder(&local);
                let location = Location::new(&directory, &gtk::ListView::builder().build());
                let history = Rc::new(RefCell::new(crate::FolderHistory::default()));
                directory.watch_folder(glib::clone!(
                    #[strong]
                    history,
                    move |dir| history.borrow_mut().visit(&dir.file().unwrap())
                ));
                // Use a dummy GFile so the simulated connection can never
                // reach a server, even if the real GVfs backend is installed.
                let uri = "sftp://sam@example.invalid/reports%20folder";
                let remote = gio::Vfs::local().file_for_uri(uri);
                let (reply, received) = futures_channel::oneshot::channel();
                let started = Rc::new(std::cell::Cell::new(false));
                let ready = started.clone();
                location.request(remote.clone(), async move {
                    ready.set(true);
                    received.await.unwrap()
                });
                wait_for(|| started.get());
                assert!(location.cancel_button.is_visible());
                location.cancel_button.emit_clicked();
                assert!(reply.send(Ok(())).is_err());
                assert!(directory.file().unwrap().equal(&local));
                assert!(!history.borrow().can_go_back());

                location.action().activate(None);
                location.request(remote.clone(), async {
                    Err(glib::Error::new(
                        gio::IOErrorEnum::Cancelled,
                        "Sign-in cancelled",
                    ))
                });
                wait_for(|| location.pending.borrow().is_none());
                assert!(
                    !gtk::prelude::WidgetExt::is_visible(&location.entry)
                        && !location.error.is_visible()
                );
                assert!(directory.file().unwrap().equal(&local));
                assert!(!history.borrow().can_go_back());

                location.request(remote.clone(), async {
                    Err(glib::Error::new(
                        gio::IOErrorEnum::HostUnreachable,
                        "Offline",
                    ))
                });
                wait_for(|| location.error.is_visible());
                assert!(location.error.text().contains("Ctrl+L"));
                assert!(!history.borrow().can_go_back());

                // Connection succeeds, then the listing loses the backend.
                location.request(remote.clone(), async { Ok(()) });
                wait_for(|| directory.has_error());
                assert!(directory.status().contains("Ctrl+L"));
                location.action().activate(None);
                assert_eq!(location.entry.text(), uri);
                let back = history.borrow_mut().back().unwrap().clone();
                directory.open(&back);
                assert!(back.equal(&local));
                let forward = history.borrow_mut().forward().unwrap().clone();
                directory.open(&forward);
                assert_eq!(forward.uri(), uri);
                location.removed(&remote);
                assert!(directory.file().unwrap().equal(&local));
                assert!(location.error.text().contains("disconnected"));

                let mount = local.child("drive");
                let folder = mount.child("reports");
                directory.open(&folder);
                location.removed(&local.child("drive-2"));
                assert!(directory.file().unwrap().equal(&folder));
                location.removed(&mount);
                assert!(directory.file().unwrap().equal(&local));
                location.request(mount.child("other"), std::future::pending());
                location.removed(&mount);
                assert!(location.pending.borrow().is_none());
                directory.stop();
            },
        );
    }

    #[test]
    fn typed_paths_preserve_spaces_and_expand_only_a_leading_tilde_component() {
        let home = Path::new("/home/test user");
        for (input, expected) in [
            ("~", "/home/test user"),
            ("~/a b", "/home/test user/a b"),
            ("~//foo", "/home/test user/foo"),
            ("/tmp/ a b ", "/tmp/ a b "),
            ("/", "/"),
        ] {
            assert_eq!(
                local_path(input, home).as_deref(),
                Some(Path::new(expected))
            );
        }
        for invalid in ["", "relative", "~other", "file:///tmp", "trash:///"] {
            assert!(local_path(invalid, home).is_none());
        }
    }
}
