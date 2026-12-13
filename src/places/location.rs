use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, WeakShared},
};
use gtk::{gdk, gio, glib, prelude::*};

use crate::{
    Directory,
    scan::{RemoteListing, SortKey},
};

fn local_path(text: &str, home: &Path) -> Option<PathBuf> {
    let path = Path::new(text);
    if path.is_absolute() {
        Some(path.into())
    } else {
        path.strip_prefix("~").ok().map(|part| home.join(part))
    }
}

pub(crate) fn remote_folder(text: &str) -> Result<gio::File, &'static str> {
    const INVALID: &str =
        "Enter a folder path or an sftp://, smb://, dav:// or davs:// address with a host.";
    if text.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let flags = glib::UriFlags::HAS_PASSWORD
        | glib::UriFlags::HAS_AUTH_PARAMS
        | glib::UriFlags::ENCODED_PATH;
    let uri = glib::Uri::parse(text, flags).map_err(|_| INVALID)?;
    if !matches!(uri.scheme().as_str(), "sftp" | "dav" | "davs" | "smb")
        || uri.host().is_none_or(|host| {
            host.is_empty()
                || host.contains(['@', '/', '\\'])
                || host.chars().any(char::is_whitespace)
        })
    {
        return Err(INVALID);
    }
    // The location is displayed, copied and retained in history. Credentials
    // belong in the mount operation, never in the GFile.
    if uri.password().is_some()
        || uri.auth_params().is_some()
        || uri
            .user()
            .is_some_and(|user| user.contains([':', ';']) || user.chars().any(char::is_control))
        || uri.query().is_some()
        || uri.fragment().is_some()
    {
        return Err("Omit passwords, queries and fragments. Sign in when prompted.");
    }
    Ok(gio::File::for_uri(&uri.to_str()))
}

// Only in-flight authentication is shared. The last cancelled waiter drops
// the GIO future. Neither credentials nor completed mounts are cached here.
type SignIn = LocalBoxFuture<'static, Result<(), glib::Error>>;
thread_local! {
    static PROMPTS: RefCell<HashMap<String, WeakShared<SignIn>>> = RefCell::default();
}

fn mount_key(file: &gio::File) -> String {
    let uri = file.uri();
    let Some((scheme, rest)) = uri.split_once("://") else {
        return uri.into();
    };
    let mut parts = rest.split('/');
    let server = parts.next().unwrap_or_default();
    if scheme == "smb" {
        // Different shares can require different credentials on one server.
        format!("{scheme}://{server}/{}", parts.next().unwrap_or_default())
    } else {
        format!("{scheme}://{server}")
    }
}

async fn sign_in(
    file: gio::File,
    make_prompt: impl FnOnce() -> gio::MountOperation + 'static,
) -> Result<(), glib::Error> {
    let key = mount_key(&file);
    PROMPTS
        .with_borrow_mut(|prompts| {
            if let Some(pending) = prompts.get(&key).and_then(WeakShared::upgrade) {
                return pending;
            }
            prompts.retain(|_, request| request.upgrade().is_some());
            let pending = async move {
                let prompt = make_prompt();
                // Some WebDAV servers return HTTP 401 even after cancellation.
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
                match mounted {
                    Err(error) if error.matches(gio::IOErrorEnum::AlreadyMounted) => Ok(()),
                    result => result,
                }
            }
            .boxed_local()
            .shared();
            prompts.insert(key, pending.downgrade().unwrap());
            pending
        })
        .await
}

// Never interpolate a server's response. A backend may echo an account,
// credentials, or arbitrary server-controlled text in its diagnostic.
fn connection_error(error: &glib::Error) -> &'static str {
    use gio::IOErrorEnum as Error;
    let message = error.message();
    if error.matches(Error::NotSupported) {
        "Check that the matching GVfs backend is installed."
    } else if message.contains("Backend currently unmounting") {
        "Backend currently unmounting. Wait for the disconnect to finish."
    } else if message.contains("certificate") || error.matches(gio::TlsError::BadCertificate) {
        "Server certificate could not be verified. Check the server identity before retrying."
    } else if message.contains("host key") || message.contains("host identification") {
        "Server host key could not be verified. Check its fingerprint before retrying."
    } else if message.contains("401")
        || message.contains("Authentication")
        || message.contains("Login failed")
    {
        "Sign-in failed. Check the account and saved credentials in your desktop password manager."
    } else if error.matches(Error::PermissionDenied) || message.contains("Forbidden") {
        "Forbidden. Check your account and access to this folder."
    } else if error.matches(Error::NotFound) || error.matches(Error::NotDirectory) {
        "Folder or share not found. Check the address."
    } else {
        "Could not open this location. Check the connection or edit the address with Ctrl+L."
    }
}

async fn check_folder(
    file: gio::File,
    make_prompt: impl FnOnce() -> gio::MountOperation + 'static,
    key: SortKey,
) -> Result<Option<RemoteListing>, glib::Error> {
    if file.is_native() || file.has_uri_scheme("trash") || super::library::title(&file).is_some() {
        let children = file
            .enumerate_children_future(
                gio::FILE_ATTRIBUTE_STANDARD_NAME,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await?;
        children.close_future(glib::Priority::DEFAULT).await?;
        return Ok(None);
    }
    match RemoteListing::read(&file, key).await {
        Err(error) if error.matches(gio::IOErrorEnum::NotMounted) => {
            sign_in(file.clone(), make_prompt).await?;
            RemoteListing::read(&file, key).await.map(Some)
        }
        result => result.map(Some),
    }
}

// Typed locations and bookmarks use the same check. Only a successful
// open reaches Directory (and therefore the existing navigation history).
pub(crate) struct Location {
    path: gtk::Box,
    entry: gtk::Entry,
    error: gtk::Label,
    focus_files: Box<dyn Fn()>,
    pub directory: Directory,
    cancel_button: gtk::Button,
    retry_button: gtk::Button,
    progress: gtk::Label,
    retry: RefCell<Option<gio::File>>,
    pending: RefCell<Option<(gio::File, glib::JoinHandle<()>)>>,
}

impl Drop for Location {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Location {
    pub fn new(directory: &Directory, focus_files: impl Fn() + 'static) -> Rc<Self> {
        let location = Rc::new(Self {
            path: gtk::Box::new(gtk::Orientation::Horizontal, 5),
            entry: gtk::Entry::builder()
                .placeholder_text("Folder path or SFTP / SMB / WebDAV address")
                .tooltip_text("Folder location (Ctrl+L)")
                .visible(false)
                .build(),
            error: gtk::Label::builder()
                .visible(false)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .accessible_role(gtk::AccessibleRole::Alert)
                .css_classes(["error"])
                .build(),
            directory: directory.clone(),
            focus_files: Box::new(focus_files),
            cancel_button: gtk::Button::builder()
                .label("Cancel connection")
                .halign(gtk::Align::Start)
                .visible(false)
                .build(),
            retry_button: gtk::Button::builder()
                .label("Retry")
                .halign(gtk::Align::Start)
                .visible(false)
                .build(),
            progress: gtk::Label::builder()
                .label("Connecting and reading folder…")
                .accessible_role(gtk::AccessibleRole::Status)
                .visible(false)
                .build(),
            retry: RefCell::default(),
            pending: RefCell::default(),
        });
        super::breadcrumbs::install(&location.path, &location);
        location.retry_button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| {
                if let Some(file) = location.retry.take() {
                    location.open_file(file);
                }
            }
        ));
        location.cancel_button.connect_clicked(glib::clone!(
            #[weak]
            location,
            move |_| {
                location.abandon();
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
                location.abandon();
                glib::Propagation::Stop
            }
        ));
        location.entry.add_controller(keys);
        directory.attach_location(&location);
        location
    }

    pub fn append_to(self: &Rc<Self>, heading: &gtk::Box) {
        let attached = Cell::new(false);
        heading.connect_map(glib::clone!(
            #[weak(rename_to = location)]
            self,
            move |heading| {
                location.refresh_on_return();
                if !attached.replace(true)
                    && let Some(window) = heading.root().and_downcast::<gtk::Window>()
                {
                    let id = window.connect_is_active_notify(glib::clone!(
                        #[weak]
                        location,
                        #[weak]
                        heading,
                        move |window| {
                            if window.is_active() && heading.is_mapped() {
                                location.refresh_on_return();
                            }
                        }
                    ));
                    let window = window.downgrade();
                    heading.add_weak_ref_notify_local(move || {
                        if let Some(window) = window.upgrade() {
                            window.disconnect(id);
                        }
                    });
                }
            }
        ));
        heading.append(&self.path);
        heading.append(&self.entry);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        controls.append(&self.progress);
        controls.append(&self.retry_button);
        controls.append(&self.cancel_button);
        self.cancel_button
            .bind_property("visible", &controls, "visible")
            .sync_create()
            .build();
        heading.append(&controls);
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
                } else if !file.has_uri_scheme("trash") && super::library::title(&file).is_none() {
                    Some(file.uri().into())
                } else {
                    None
                }
            });
            location.entry.set_text(text.as_deref().unwrap_or(""));
            location.path.hide();
            location.entry.set_visible(true);
            location.entry.grab_focus();
            location.entry.select_region(0, -1);
        });
        edit
    }

    fn refresh_on_return(&self) {
        if self.pending.borrow().is_none() && self.retry.borrow().is_none() {
            self.directory.refresh_on_return();
        }
    }

    fn abandon(&self) {
        self.dismiss();
        if !self.directory.is_ready()
            && !self.directory.has_error()
            && self
                .directory
                .file()
                .is_some_and(|f| !f.is_native() && remote_folder(&f.uri()).is_ok())
        {
            self.directory
                .set_status_text("Connection cancelled. Press F5 to retry.");
        }
        self.directory
            .emit_by_name::<()>("navigation-cancelled", &[]);
        (self.focus_files)();
    }

    pub(crate) fn cancel(&self) {
        if let Some((_, task)) = self.pending.take() {
            // Dropping the active GIO future cancels its GCancellable and
            // prevents a late reply from navigating away from a newer visit.
            task.abort();
        }
        self.progress.hide();
        self.retry.take();
        self.retry_button.hide();
        self.cancel_button.hide();
        self.error.hide();
    }

    fn dismiss(&self) {
        self.cancel();
        self.entry.hide();
        self.path.set_visible(true);
    }

    pub(crate) fn offer_retry(&self, folder: gio::File, message: &str) {
        self.retry.replace(Some(folder));
        self.retry_button.set_visible(true);
        self.cancel_button.set_visible(true);
        self.show_error(message);
    }

    fn show_error(&self, message: &str) {
        self.error.set_label(message);
        self.error.set_visible(true);
    }

    pub fn open(self: &Rc<Self>, path: &Path) {
        self.open_file(gio::File::for_path(path));
    }

    pub(crate) fn open_file(self: &Rc<Self>, file: gio::File) {
        self.open_file_then(file, |_| {});
    }

    pub(crate) fn open_file_then(
        self: &Rc<Self>,
        file: gio::File,
        ready: impl FnOnce(&Directory) + 'static,
    ) {
        if !file.is_native()
            && !file.has_uri_scheme("trash")
            && super::library::title(&file).is_none()
            && let Err(message) = remote_folder(&file.uri())
        {
            self.cancel();
            self.show_error(message);
            return;
        }
        let key = self.directory.sort_order().key;
        let owner = self.entry.downgrade();
        let check = check_folder(
            file.clone(),
            move || {
                let window = owner
                    .upgrade()
                    .and_then(|entry| entry.root())
                    .and_downcast::<gtk::Window>();
                gtk::MountOperation::new(window.as_ref()).upcast()
            },
            key,
        );
        self.request_then(file, check, ready);
    }

    #[cfg(test)]
    fn request(
        self: &Rc<Self>,
        file: gio::File,
        check: impl Future<Output = Result<Option<RemoteListing>, glib::Error>> + 'static,
    ) {
        self.request_then(file, check, |_| {});
    }

    fn request_then(
        self: &Rc<Self>,
        file: gio::File,
        check: impl Future<Output = Result<Option<RemoteListing>, glib::Error>> + 'static,
        ready: impl FnOnce(&Directory) + 'static,
    ) {
        self.cancel();
        self.cancel_button.set_visible(!file.is_native());
        self.progress.set_visible(!file.is_native());
        let location = Rc::downgrade(self);
        let task = glib::spawn_future_local(async move {
            let result = check.await;
            let Some(location) = location.upgrade() else {
                return;
            };
            let Some((file, _)) = location.pending.take() else {
                return;
            };
            location.progress.hide();
            location.cancel_button.hide();
            match result {
                Ok(listing) => {
                    location.dismiss();
                    location.directory.open_with_listing(&file, listing);
                    (location.focus_files)();
                    ready(&location.directory);
                }
                Err(error)
                    if error.matches(gio::IOErrorEnum::Cancelled)
                        || error.matches(gio::IOErrorEnum::FailedHandled) =>
                {
                    location.abandon();
                }
                Err(error) if file.is_native() => {
                    location.show_error(&format!("Could not open {}. {error}", file.parse_name()));
                }
                Err(error) => {
                    if location
                        .directory
                        .file()
                        .is_some_and(|current| current.equal(&file))
                    {
                        location.directory.mark_stale();
                    }
                    location.offer_retry(file, connection_error(&error));
                }
            }
        });
        self.pending.replace(Some((file, task)));
    }

    pub(super) fn removed(&self, root: &gio::File) {
        let on_mount = |file: &gio::File| file.equal(root) || file.has_prefix(root);
        let pending = self.pending.borrow().as_ref().map(|(file, _)| file.clone());
        let current = self.directory.file().filter(on_mount);
        let reconnect = pending.filter(on_mount).or_else(|| current.clone());
        if current.is_some() {
            self.directory.open(&gio::File::for_path(glib::home_dir()));
        }
        if let Some(file) = reconnect {
            self.cancel();
            if !file.is_native() && remote_folder(&file.uri()).is_ok() {
                self.offer_retry(file, "Volume disconnected. Retry to reconnect.");
            } else {
                self.show_error("Volume disconnected. Reconnect it in Places.");
            }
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
            "smb://nas/My%20Share/日本語",
            "davs://[::1]/reports",
        ] {
            let file = remote_folder(input).unwrap();
            assert!(!file.is_native());
            assert!(file.has_uri_scheme(input.split_once(':').unwrap().0));
        }
        for input in [
            "sftp:///missing-host",
            "smb://server/%GG",
            "smb://sam:secret@server/share",
            "smb://user%0Asecret@server/share",
            "sftp://server/invalid\nname",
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
    fn authentication_is_scoped_to_account_port_and_smb_share() {
        let key = |uri| mount_key(&gio::Vfs::local().file_for_uri(uri));
        let alice = key("sftp://alice@host:2222/a");
        assert_eq!(alice, key("sftp://alice@host:2222/b"));
        assert_ne!(alice, key("sftp://bob@host:2222/a"));
        assert_ne!(alice, key("sftp://alice@host:2223/a"));
        assert_ne!(key("smb://nas/private/a"), key("smb://nas/public/a"));
        let error = glib::Error::new(gio::IOErrorEnum::PermissionDenied, "secret password");
        assert!(!connection_error(&error).contains("secret"));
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
                let location = Location::new(&directory, || {});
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
                assert!(reply.send(Ok(None)).is_err());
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

                // The backend need not be reachable a second time to display a
                // completed enumeration. Change the sort direction in flight.
                let share = tempfile::tempdir().unwrap();
                std::fs::write(share.path().join("alpha"), b"a").unwrap();
                std::fs::write(share.path().join("zeta"), b"zeta").unwrap();
                let listing = glib::MainContext::default()
                    .block_on(RemoteListing::read(
                        &gio::File::for_path(share.path()),
                        SortKey::Size,
                    ))
                    .unwrap();
                directory.sort_by(SortKey::Size);
                directory.sort_by(SortKey::Size);
                location.request(remote.clone(), async { Ok(Some(listing)) });
                wait_for(|| directory.n_items() == 2 && directory.is_ready());
                assert_eq!(
                    directory.file_at(0).unwrap().basename().unwrap(),
                    Path::new("alpha")
                );
                assert_eq!(
                    directory.file_at(1).unwrap().basename().unwrap(),
                    Path::new("zeta")
                );
                std::fs::write(share.path().join("new"), b"new").unwrap();
                let listing = glib::MainContext::default()
                    .block_on(RemoteListing::read(
                        &gio::File::for_path(share.path()),
                        SortKey::Size,
                    ))
                    .unwrap();
                location.request(remote.clone(), async { Ok(Some(listing)) });
                wait_for(|| directory.n_items() == 3);
                assert_eq!(
                    directory.file_at(1).unwrap().basename().unwrap(),
                    Path::new("new")
                );
                let selection = directory.selection_model();
                selection.select_item(1, true);
                directory.refresh();
                wait_for(|| location.error.is_visible());
                assert!(directory.has_error() && directory.status().contains("stale"));
                assert!(location.retry_button.is_visible());
                assert_eq!(directory.n_items(), 3);
                assert!(selection.is_selected(1));
                let listing = glib::MainContext::default()
                    .block_on(RemoteListing::read(
                        &gio::File::for_path(share.path()),
                        SortKey::Size,
                    ))
                    .unwrap();
                location.request(remote.clone(), async { Ok(Some(listing)) });
                wait_for(|| directory.is_ready());
                assert!(selection.is_selected(1) && !directory.has_error());
                directory.open(&local);

                // Connection succeeds, then the listing loses the backend.
                location.request(remote.clone(), async { Ok(None) });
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
                assert!(history.borrow().can_go_forward());
                assert!(location.pending.borrow().is_some());
                assert!(directory.file().unwrap().equal(&local));
                location.removed(&remote);
                assert!(directory.file().unwrap().equal(&local));
                assert!(location.error.text().contains("disconnected"));
                assert_eq!(location.retry.borrow().as_ref().unwrap().uri(), uri);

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
    #[ignore = "requires GTK, GVfs and a loopback WebDAV fixture containing Quarter Notes.txt"]
    fn loopback_webdav_location() {
        use crate::places::tests::wait_for;
        let Some(port) = std::env::var_os("ODYSSEY_TEST_WEBDAV_PORT") else {
            eprintln!("Set ODYSSEY_TEST_WEBDAV_PORT to exercise the loopback WebDAV fixture");
            return;
        };
        let port: u16 = port.to_str().unwrap().parse().unwrap();
        crate::tests::in_private_trash_session(
            "places::location::tests::loopback_webdav_location",
            |home| {
                gtk::init().unwrap();
                let root = format!("dav://127.0.0.1:{port}/");
                let directory = Directory::for_folder(&gio::File::for_path(home));
                let local = directory.file().unwrap();
                let location = Location::new(&directory, || {});
                location.action().activate(None);
                location.entry.set_text(&root);
                location.entry.emit_activate();
                wait_for(|| {
                    directory
                        .file()
                        .is_some_and(|file| file.has_uri_scheme("dav"))
                        && directory.is_ready()
                        || location.error.is_visible()
                });
                assert!(!location.error.is_visible(), "{}", location.error.text());
                assert!((0..directory.n_items()).any(|i| {
                    directory
                        .file_at(i)
                        .and_then(|file| file.basename())
                        .as_deref()
                        == Some(Path::new("Quarter Notes.txt"))
                }));
                // A warm revisit only needs one collection listing.
                directory.open(&local);
                location.action().activate(None);
                location.entry.set_text(&root);
                location.entry.emit_activate();
                wait_for(|| {
                    directory
                        .file()
                        .is_some_and(|file| file.has_uri_scheme("dav"))
                        && directory.n_items() > 0
                        || location.error.is_visible()
                });
                assert!(!location.error.is_visible(), "{}", location.error.text());
                directory.open(&local);
                location.action().activate(None);
                location.entry.set_text(&format!("{root}missing-folder"));
                location.entry.emit_activate();
                wait_for(|| location.error.is_visible());
                assert!(directory.file().unwrap().equal(&local));
                // An unreachable server must leave the previous folder usable.
                let unused_port = std::net::TcpListener::bind(("127.0.0.1", 0))
                    .unwrap()
                    .local_addr()
                    .unwrap()
                    .port();
                location
                    .entry
                    .set_text(&format!("dav://127.0.0.1:{unused_port}/"));
                location.entry.emit_activate();
                wait_for(|| location.error.is_visible());
                assert!(directory.file().unwrap().equal(&local));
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

#[cfg(test)]
mod network;

#[cfg(test)]
mod smb;
