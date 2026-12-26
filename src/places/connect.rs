//! The server form and the network backend are lazy. Local windows pay for
//! one Places button, and only an explicit discovery request lists network:///.
use std::{cell::RefCell, collections::HashSet, rc::Rc};

use gtk::{gio, glib, prelude::*};

use super::{Location, location::remote_uri, remote_folder};
use crate::i18n::{mark, tr};

pub(super) fn button(location: &Rc<Location>) -> gtk::Button {
    let button = super::place_button(&tr("Connect to Server"), "network-server-symbolic");
    button.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |button| {
            if let Some(parent) = button.root().and_downcast::<gtk::Window>() {
                let location = Rc::downgrade(&location);
                glib::spawn_future_local(async move {
                    if let Some(file) = choose(&parent).await
                        && let Some(location) = location.upgrade()
                    {
                        location.open_file(file);
                    }
                });
            }
        }
    ));
    button
}

fn destination(
    scheme: &str,
    host: &str,
    port: &str,
    path: &str,
    user: &str,
) -> Result<glib::Uri, &'static str> {
    let host = host.trim();
    // Only reinterpret a browser URL after explicit WebDAV selection.
    // Preserve escaping and pass the result through the same credential and
    // query checks as typed DAV addresses. Never downgrade HTTPS.
    if let Some(endpoint) = host.strip_prefix("https://") {
        if scheme != "davs" {
            return Err(mark("Select WebDAV (HTTPS) for an HTTPS server address."));
        }
        return remote_uri(&format!("davs://{endpoint}"));
    }
    if host.contains("://") {
        return remote_uri(host);
    }
    let host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty()
        || host.contains(['/', '@', '?', '#', '%', '[', ']', '\\'])
        || host.chars().any(char::is_whitespace)
        || (host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err())
    {
        return Err(mark("Enter a server name, IP address or full URI."));
    }
    let port = match port.trim() {
        "" => -1,
        value => value
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or(mark("Enter a port from 1 to 65535."))? as i32,
    };
    let uri = glib::Uri::join_with_user(
        glib::UriFlags::NONE,
        Some(scheme),
        (!user.is_empty()).then_some(user),
        None,
        None,
        Some(host),
        port,
        &format!("/{}", path.trim_start_matches('/')),
        None,
        None,
    );
    remote_uri(&uri)
}

struct Form {
    protocol: gtk::DropDown,
    host: gtk::Entry,
    port: gtk::Entry,
    path: gtk::Entry,
    account: gtk::Entry,
    preview: gtk::Label,
    connect: gtk::Widget,
}

impl Form {
    fn uri(&self) -> Result<glib::Uri, &'static str> {
        let scheme = ["sftp", "davs", "dav", "smb"][self.protocol.selected() as usize];
        destination(
            scheme,
            &self.host.text(),
            &self.port.text(),
            &self.path.text(),
            &self.account.text(),
        )
    }

    fn update(&self) {
        let manual = !self.host.text().contains("://");
        self.protocol
            .set_sensitive(manual || self.host.text().trim().starts_with("https://"));
        for field in [&self.port, &self.path, &self.account] {
            field.set_sensitive(manual);
        }
        // A keystroke only needs a validated preview. Defer GVfs to Connect.
        let uri = self.uri();
        self.connect.set_sensitive(uri.is_ok());
        match uri {
            Ok(uri) => self.preview.set_text(&uri.to_str()),
            Err(message) => self.preview.set_text(&tr(message)),
        }
    }
}

async fn choose(parent: &gtk::Window) -> Option<gio::File> {
    let dialog = gtk::Dialog::builder()
        .title(tr("Connect to Server"))
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .default_width(440)
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    let form = Rc::new(Form {
        protocol: gtk::DropDown::from_strings(&[
            "SFTP",
            "WebDAV (HTTPS)",
            "WebDAV (HTTP)",
            "SMB (Windows / NAS)",
        ]),
        host: gtk::Entry::new(),
        port: gtk::Entry::new(),
        account: gtk::Entry::new(),
        path: gtk::Entry::new(),
        preview: gtk::Label::builder()
            .accessible_role(gtk::AccessibleRole::Status)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::Char)
            .xalign(0.)
            .max_width_chars(45)
            .build(),
        connect: dialog.add_button(&tr("Connect"), gtk::ResponseType::Accept),
    });
    form.host.set_placeholder_text(Some("server.example.org"));
    form.port.set_input_purpose(gtk::InputPurpose::Digits);
    crate::accessibility::set_label(form.preview.upcast_ref(), &tr("Server address"));
    form.connect.add_css_class("suggested-action");
    dialog.set_default_response(gtk::ResponseType::Accept);
    let grid = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    for (i, (name, field)) in [
        (tr("_Host or URI"), form.host.upcast_ref::<gtk::Widget>()),
        (tr("_Protocol"), form.protocol.upcast_ref()),
        (tr("P_ort (optional)"), form.port.upcast_ref()),
        (tr("_Share or directory"), form.path.upcast_ref()),
        (tr("_Account (optional)"), form.account.upcast_ref()),
    ]
    .iter()
    .enumerate()
    {
        let label = gtk::Label::with_mnemonic(name);
        label.set_wrap(true);
        label.set_max_width_chars(18);
        label.set_xalign(0.);
        label.set_mnemonic_widget(Some(*field));
        field.set_hexpand(true);
        grid.attach(&label, 0, i as i32, 1, 1);
        grid.attach(*field, 1, i as i32, 1, 1);
    }
    for entry in [&form.host, &form.port, &form.path, &form.account] {
        entry.set_activates_default(true);
        entry.connect_changed(glib::clone!(
            #[weak]
            form,
            move |_| form.update()
        ));
    }
    form.protocol.connect_selected_notify(glib::clone!(
        #[weak]
        form,
        move |_| form.update()
    ));
    form.update();
    grid.attach(&form.preview, 0, 5, 2, 1);
    grid.attach(
        &discovery(&form.host, || gio::File::for_uri("network:///")),
        0,
        6,
        2,
        1,
    );
    let passwords = gtk::Button::with_label(&tr("Manage Saved Passwords"));
    passwords.connect_clicked(|button| {
        button.set_sensitive(false);
        let button = button.downgrade();
        glib::spawn_future_local(async move {
            // Only the desktop keyring handles credentials. Pass no account
            // identifier, URI or other data to the manager.
            let opened = gio::spawn_blocking(|| {
                let apps = gio::AppInfo::all();
                [
                    "org.gnome.seahorse.Application.desktop",
                    "org.kde.kwalletmanager.desktop",
                ]
                .into_iter()
                .find_map(|id| apps.iter().find(|app| app.id().as_deref() == Some(id)))
                .is_some_and(|app| app.launch(&[], None::<&gio::AppLaunchContext>).is_ok())
            })
            .await
            .unwrap_or(false);
            if let Some(button) = button.upgrade() {
                button.set_sensitive(true);
                if !opened {
                    button.set_label(&tr("Open your desktop keyring to remove passwords"));
                }
            }
        });
    });
    grid.attach(&passwords, 0, 7, 2, 1);
    // Wrapped addresses and discovery results can grow after presentation.
    // Scroll only the form, keeping the response buttons in the dialog.
    let scroll = gtk::ScrolledWindow::builder()
        .child(&grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(240)
        .max_content_height(520)
        .propagate_natural_height(true)
        .vexpand(true)
        .build();
    dialog.content_area().append(&scroll);
    gtk::prelude::RootExt::set_focus(&dialog, Some(&form.host));
    let response = dialog.run_future().await;
    dialog.close();
    (response == gtk::ResponseType::Accept)
        .then(|| form.uri().ok())
        .flatten()
        .map(|uri| gio::File::for_uri(&uri.to_str()))
}

const DISCOVERY_ERROR: &str = mark("Network discovery unavailable. Enter a server address above.");

fn discovery(host: &gtk::Entry, root: impl Fn() -> gio::File + Clone + 'static) -> gtk::Box {
    let area = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let start = gtk::Button::with_mnemonic(&tr("_Discover Servers"));
    let cancel = gtk::Button::with_label(&tr("Stop"));
    cancel.set_visible(false);
    let status = gtk::Label::builder()
        .accessible_role(gtk::AccessibleRole::Status)
        .visible(false)
        .wrap(true)
        .xalign(0.)
        .max_width_chars(40)
        .build();
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
    controls.append(&start);
    controls.append(&cancel);
    area.append(&controls);
    area.append(&status);
    area.append(&rows);

    // Keep literals outside glib::clone! so gettext can extract them.
    let stopped = tr("Discovery stopped.");
    let refresh = tr("_Refresh Servers");
    let looking = tr("Looking for servers…");
    let pending = Rc::new(RefCell::new(None::<glib::JoinHandle<()>>));
    let stop = move |task: &RefCell<Option<glib::JoinHandle<()>>>| {
        if let Some(task) = task.take() {
            task.abort();
        }
    };
    area.connect_unmap(glib::clone!(
        #[strong]
        pending,
        move |_| stop(&pending)
    ));
    cancel.connect_clicked(glib::clone!(
        #[strong]
        pending,
        #[strong]
        status,
        move |button| {
            stop(&pending);
            button.hide();
            status.set_text(&stopped);
        }
    ));
    start.connect_clicked(glib::clone!(
        #[weak]
        host,
        move |button| {
            stop(&pending);
            while let Some(child) = rows.first_child() {
                rows.remove(&child);
            }
            button.set_label(&refresh);
            cancel.set_visible(true);
            status.set_text(&looking);
            status.set_visible(true);
            let rows = rows.clone();
            let status = status.clone();
            let cancel = cancel.clone();
            let root = root.clone();
            pending.replace(Some(glib::spawn_future_local(async move {
                let message = discover(&rows, &host, root())
                    .await
                    .unwrap_or(DISCOVERY_ERROR);
                status.set_text(&tr(message));
                cancel.hide();
            })));
        }
    ));
    area
}

fn unique_target(uri: &str, seen: &mut HashSet<String>) -> Option<glib::GString> {
    // Skip exact repeat advertisements before parsing or involving GVfs.
    // A new spelling must still pass validation and backend normalization.
    let advertised = uri.trim_end_matches('/');
    if seen.contains(advertised) {
        return None;
    }
    let target = remote_folder(uri).ok()?.uri();
    let canonical = target.trim_end_matches('/');
    if !seen.insert(canonical.into()) {
        return None;
    }
    // SMB can canonicalize the case of a share. Remember at most one
    // original spelling for each of the 128 displayed destinations.
    if advertised != canonical {
        seen.insert(advertised.into());
    }
    Some(target)
}

fn append_target(
    rows: &gtk::Box,
    host: &gtk::Entry,
    info: &gio::FileInfo,
    seen: &mut HashSet<String>,
) -> bool {
    let Some(uri) = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI)
        .and_then(|uri| unique_target(&uri, seen))
    else {
        return false;
    };
    let label = gtk::Label::builder()
        .label(uri.as_str())
        .xalign(0.)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(42)
        .build();
    let select = gtk::Button::builder()
        .child(&label)
        .tooltip_text(uri.as_str())
        .build();
    select.connect_clicked(glib::clone!(
        #[weak]
        host,
        move |_| {
            host.set_text(&uri);
            host.grab_focus();
        }
    ));
    rows.append(&select);
    true
}

async fn discover(
    rows: &gtk::Box,
    host: &gtk::Entry,
    root: gio::File,
) -> Result<&'static str, glib::Error> {
    let mut seen: HashSet<String> = gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .filter(|mount| !mount.is_shadowed())
        .map(|mount| mount.root().uri().trim_end_matches('/').into())
        .collect();
    let priority = glib::Priority::DEFAULT_IDLE;
    let entries = root
        .enumerate_children_future(
            "standard::target-uri",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            priority,
        )
        .await?;
    let mut count = 0;
    loop {
        let batch = entries.next_files_future(16, priority).await?;
        if batch.is_empty() {
            break;
        }
        for info in batch {
            if !append_target(rows, host, &info, &mut seen) {
                continue;
            }
            count += 1;
            if count == 128 {
                entries.close_future(priority).await?;
                return Ok(mark("Showing the first 128 destinations."));
            }
        }
    }
    entries.close_future(priority).await?;
    Ok(if count == 0 {
        mark("No new servers found.")
    } else {
        mark("Choose a destination, then Connect.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn discovery_can_stop_before_io_and_leave_manual_connection_usable() {
        use crate::tests::{find, in_private_trash_session, wait_for};
        in_private_trash_session(
            "places::connect::tests::discovery_can_stop_before_io_and_leave_manual_connection_usable",
            |_| {
                gtk::init().unwrap();
                let parent = gtk::Window::new();
                parent.present();
                let request = glib::spawn_future_local(glib::clone!(
                    #[strong]
                    parent,
                    async move { choose(&parent).await }
                ));
                let active = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|widget| widget.downcast::<gtk::Dialog>().ok())
                        .find(|dialog| {
                            dialog.title().as_deref() == Some("Connect to Server")
                                && dialog.is_mapped()
                        })
                };
                wait_for(|| active().is_some());
                let dialog = active().unwrap();
                let root = dialog.upcast_ref::<gtk::Widget>();
                let host = find(root, &|_: &gtk::Entry| true).unwrap();
                let button = |name: &str| {
                    find(root, &|button: &gtk::Button| {
                        button.label().as_deref() == Some(name)
                    })
                    .unwrap()
                };
                let connect = dialog
                    .widget_for_response(gtk::ResponseType::Accept)
                    .unwrap();
                assert!(!connect.is_sensitive());
                // A long preview must not resize the dialog beyond the screen
                // or move the response buttons out of reach.
                let min_height = || dialog.measure(gtk::Orientation::Vertical, dialog.width()).0;
                wait_for(|| dialog.width() > 0);
                let initial = min_height();
                host.set_text(&format!("sftp://example.invalid/{}", "folder/".repeat(120)));
                assert!(connect.is_sensitive());
                assert_eq!(min_height(), initial);
                host.set_text("");
                let stop = button("Stop");
                assert!(!stop.is_visible());
                button("_Discover Servers").emit_clicked();
                assert!(stop.is_visible());
                stop.emit_clicked();
                assert!(!stop.is_visible());
                host.set_text("sftp://sam:secret@example.invalid/");
                assert!(!connect.is_sensitive());
                assert!(
                    find(root, &|label: &gtk::Label| label.text().contains("secret")).is_none()
                );
                let uri = "sftp://sam@example.invalid:2222/a%20b";
                host.set_text(uri);
                assert!(connect.is_sensitive());
                assert!(find(root, &|label: &gtk::Label| label.text() == uri).is_some());
                dialog.response(gtk::ResponseType::Accept);
                let file = glib::MainContext::default()
                    .block_on(request)
                    .unwrap()
                    .unwrap();
                assert_eq!(file.uri(), uri);
                parent.close();
            },
        );
    }

    #[test]
    fn form_escapes_components_and_validates_pasted_addresses() {
        let destination =
            |host, port, user| destination("smb", host, port, "a b/Report 旧 #1", user);
        let address = destination("[::1]", "1445", "sam").unwrap();
        let parsed = glib::Uri::parse(&address.to_str(), glib::UriFlags::NONE).unwrap();
        assert_eq!(parsed.host().as_deref(), Some("::1"));
        assert_eq!(parsed.port(), 1445);
        assert_eq!(parsed.path(), "/a b/Report 旧 #1");
        let uri = "sftp://a@example.invalid:2222/A%20B%23";
        assert_eq!(destination(uri, "", "").unwrap().to_str(), uri);
        let smb = "smb://reader@nas:1445/Quarter%20Notes/Report%20%231%25.txt";
        assert_eq!(destination(smb, "", "").unwrap().to_str(), smb);
        for bad in [
            "sftp://a:secret@host/",
            "smb://host/?secret",
            "server@host",
            "host:port",
        ] {
            assert!(destination(bad, "", "").is_err());
        }
        assert!(destination("server", "0", "").is_err());
        assert!(destination("server", "65536", "").is_err());
        assert!(destination("server", "", "a:secret").is_err());
    }

    #[test]
    fn https_requires_explicit_encrypted_webdav_and_preserves_the_encoded_path() {
        let url = "https://cloud.example:8443/dav/One%20Two/%23";
        for other in ["dav", "sftp", "smb"] {
            assert!(destination(other, url, "", "", "").is_err());
        }
        assert_eq!(
            destination("davs", url, "", "", "").unwrap().to_str(),
            "davs://cloud.example:8443/dav/One%20Two/%23"
        );
        for unsafe_url in [
            "https://user:secret@cloud.example/",
            "https://cloud.example/?token=x",
            "https://cloud.example/#private",
            "http://cloud.example/",
        ] {
            assert!(destination("davs", unsafe_url, "", "", "").is_err());
        }
    }

    #[test]
    fn discovery_skips_mounted_duplicates_and_unsafe_targets() {
        let mut seen = HashSet::from(["smb://nas/share".into()]);
        for uri in ["smb://nas/share/", "file:///tmp", "davs://a:secret@host/"] {
            assert!(unique_target(uri, &mut seen).is_none());
        }
        assert!(unique_target("smb://nas/other", &mut seen).is_some());
        assert!(unique_target("smb://nas/other", &mut seen).is_none());
    }

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn offline_discovery_refresh_and_advertised_share_selection() {
        use crate::tests::{find, in_private_trash_session, wait_for};
        in_private_trash_session(
            "places::connect::tests::offline_discovery_refresh_and_advertised_share_selection",
            |home| {
                gtk::init().unwrap();
                let host = gtk::Entry::new();
                let calls = Rc::new(std::cell::Cell::new(0));
                let root = gio::File::for_path(home);
                let requests = calls.clone();
                let controls = discovery(&host, move || {
                    let i = requests.get();
                    requests.set(i + 1);
                    if i == 0 {
                        root.clone()
                    } else {
                        gio::Vfs::local().file_for_uri("network:///")
                    }
                });
                let area = controls.upcast_ref();
                let start = find::<gtk::Button>(area, &|button| {
                    button.label().as_deref() == Some("_Discover Servers")
                })
                .unwrap();
                let status = find::<gtk::Label>(area, &|label| {
                    label.property::<gtk::AccessibleRole>("accessible-role")
                        == gtk::AccessibleRole::Status
                })
                .unwrap();
                assert_eq!(calls.get(), 0);
                start.emit_clicked();
                assert_eq!(status.text(), "Looking for servers…");
                wait_for(|| status.text() == "No new servers found.");
                start.emit_clicked();
                wait_for(|| status.text().contains("unavailable"));
                assert_eq!(calls.get(), 2);

                let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let info = gio::FileInfo::new();
                let mut seen = HashSet::new();
                let uri = "smb://nas/share/Quarter%20Notes";
                info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI, uri);
                assert!(append_target(&rows, &host, &info, &mut seen));
                assert!(!append_target(&rows, &host, &info, &mut seen));
                assert!(host.text().is_empty());
                let choose = rows.first_child().and_downcast::<gtk::Button>().unwrap();
                assert!(choose.next_sibling().is_none());
                choose.emit_clicked();
                assert_eq!(host.text(), remote_folder(uri).unwrap().uri());
            },
        );
    }
}
