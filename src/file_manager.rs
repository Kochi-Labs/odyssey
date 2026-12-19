//! Explicit, session-only support for desktop folder and reveal requests.
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
    path::{Component, PathBuf},
    rc::Rc,
};

use gtk::{gio, glib, prelude::*};

use crate::{Directory, jobs::Jobs, tabs::Page};

const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const INTERFACE: &str = r#"
<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders">
      <arg name="URIs" type="as" direction="in"/>
      <arg name="StartupId" type="s" direction="in"/>
    </method>
    <method name="ShowItems">
      <arg name="URIs" type="as" direction="in"/>
      <arg name="StartupId" type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

fn reveal(page: &Rc<Page>, names: &HashSet<PathBuf>) {
    let directory = &page.directory;
    let (mut selected, hidden) = directory.requested_rows(names);
    if hidden && !page.hidden.is_active() {
        page.hidden.set_active(true);
        selected = directory.requested_rows(names).0;
    }
    if selected.size() < names.len() as u64 && !directory.filter_text().is_empty() {
        directory.set_filter_text("");
        selected = directory.requested_rows(names).0;
    }
    let model = directory.selection_model();
    model.set_selection(&selected, &gtk::Bitset::new_range(0, model.n_items()));
    let missing = names.len() - selected.size() as usize;
    if missing > 0 {
        directory.set_status_text(&format!(
            "{} of {} requested items unavailable",
            missing,
            names.len()
        ));
    }
    if selected.is_empty() {
        return;
    }
    // Let GTK allocate the newly published rows. Navigation or an intervening
    // model change must not scroll an unrelated item into view.
    let pos = selected.minimum();
    let Some(file) = directory.file_at(pos) else {
        return;
    };
    let first = Cell::new(true);
    page.file_widget().add_tick_callback(glib::clone!(
        #[weak]
        page,
        #[upgrade_or]
        glib::ControlFlow::Break,
        move |widget, _| {
            if first.replace(false) {
                return glib::ControlFlow::Continue;
            }
            if page
                .directory
                .file_at(pos)
                .is_some_and(|row| row.equal(&file))
                && page.directory.selection_model().is_selected(pos)
            {
                page.view.file_rows(&page.rows).focus_position(widget, pos);
            }
            glib::ControlFlow::Break
        }
    ));
}

fn after_load(page: &Rc<Page>, names: HashSet<PathBuf>) {
    let directory = &page.directory;
    if directory.ready_for_reveal() {
        reveal(page, &names);
        return;
    }
    if directory.has_error() {
        return;
    }
    let parent = directory.file();
    // Intermediate status updates can arrive before the new rows publish.
    let handler = Rc::new(Cell::new(None));
    handler.set(Some(directory.connect_status_notify(glib::clone!(
        #[strong]
        handler,
        #[weak]
        page,
        move |dir| {
            if dir.file() == parent && !dir.has_error() && !dir.ready_for_reveal() {
                return;
            }
            if let Some(id) = handler.take() {
                dir.disconnect(id);
            }
            if dir.ready_for_reveal() && dir.file() == parent {
                reveal(&page, &names);
            }
        }
    ))));
}

// Validate the entire batch before opening a window. An empty name set
// means browse the folder itself. Keep Unix paths byte-exact.
type Requests = BTreeMap<PathBuf, HashSet<PathBuf>>;
type RemoteRequests = BTreeMap<String, HashSet<PathBuf>>;

pub(super) fn local_uri(uri: &str) -> Option<PathBuf> {
    let (path, host) = glib::filename_from_uri(uri).ok()?;
    if uri.contains(['?', '#'])
        || host.is_some_and(|h| !h.eq_ignore_ascii_case("localhost"))
        || !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
    {
        return None;
    }
    Some(path)
}

fn requests(method: &str, uris: &[String]) -> Option<(Requests, RemoteRequests)> {
    let reveal = match method {
        "ShowItems" => true,
        "ShowFolders" => false,
        _ => return None,
    };
    if uris.is_empty() {
        return None;
    }
    let mut remote = RemoteRequests::new();
    let mut local = Requests::new();
    for uri in uris {
        if uri.starts_with("file:") {
            let path = local_uri(uri)?;
            if reveal {
                local
                    .entry(path.parent()?.into())
                    .or_default()
                    .insert(path.file_name()?.into());
            } else {
                local.entry(path).or_default();
            }
        } else {
            let file = crate::places::remote_folder(uri).ok()?;
            if !reveal {
                remote.entry(file.uri().into()).or_default();
                continue;
            }
            let name = file.basename()?;
            if name.file_name() != Some(name.as_os_str()) {
                return None;
            }
            let folder = file.parent()?;
            remote.entry(folder.uri().into()).or_default().insert(name);
        }
    }
    Some((local, remote))
}

pub(super) fn confirm_remote(page: &Rc<Page>, uri: &str, names: HashSet<PathBuf>) {
    let Some(window) = page.list.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dialog = gtk::MessageDialog::builder()
        .transient_for(&window)
        .destroy_with_parent(true)
        .modal(true)
        .text(if names.is_empty() {
            "Connect to a folder requested by another application?"
        } else {
            "Connect to reveal files requested by another application?"
        })
        .secondary_text(uri)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Connect", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let uri = uri.to_owned();
    let page = Rc::downgrade(page);
    glib::spawn_future_local(async move {
        let response = dialog.run_future().await;
        // GTK 4.14 can otherwise disconnect from an already finalized parent
        // when the last reference to the closed dialog is dropped.
        dialog.set_transient_for(gtk::Window::NONE);
        dialog.close();
        if response == gtk::ResponseType::Accept
            && let Some(active) = page.upgrade()
        {
            let folder = gio::File::for_uri(&uri);
            if names.is_empty() {
                active.directory.open(&folder);
                return;
            }
            active.directory.open_then(&folder, move |_| {
                if let Some(page) = page.upgrade() {
                    after_load(&page, names);
                }
            });
        }
    });
}

fn register(
    bus: &gio::DBusConnection,
    app: &gtk::Application,
) -> Result<gio::RegistrationId, glib::Error> {
    let interface = gio::DBusNodeInfo::for_xml(INTERFACE)?
        .lookup_interface(NAME)
        .unwrap();
    let jobs = Jobs::default();
    let app = app.clone();
    bus.register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, parameters, reply| {
            let (uris, startup_id) = parameters.get::<(Vec<String>, String)>().unwrap();
            let Some((folders, remote)) = requests(method, &uris) else {
                reply.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "Expected local or supported remote URIs for folders or items with a parent",
                );
                return;
            };
            for (path, names) in folders {
                let folder = gio::File::for_path(path);
                let tabs = crate::show_browser_with_id(
                    &app,
                    Directory::for_folder(&folder),
                    &jobs,
                    &startup_id,
                );
                if !names.is_empty() {
                    after_load(&tabs.initial_page(), names);
                }
            }
            for (uri, names) in remote {
                let tabs = crate::show_browser_with_id(
                    &app,
                    Directory::for_folder(&gio::File::for_path(glib::home_dir())),
                    &jobs,
                    &startup_id,
                );
                confirm_remote(&tabs.initial_page(), &uri, names);
            }
            reply.return_value(None);
        })
        .build()
}

pub(super) fn run(app: &gtk::Application) -> Result<glib::ExitCode, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    app.connect_activate(|_| {});
    app.register(gio::Cancellable::NONE)?;
    let _hold = app.hold();
    let registration = register(&bus, app)?;
    let lost = Rc::new(Cell::new(false));
    // Never replace an existing owner or wait in line to inherit its name.
    let owner = gio::bus_own_name_on_connection(
        &bus,
        NAME,
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        |_, _| {},
        glib::clone!(
            #[strong]
            app,
            #[strong]
            lost,
            move |_, _| {
                lost.set(true);
                app.quit();
            }
        ),
    );
    let result = app.run_with_args(&["odyssey"]);
    gio::bus_unown_name(owner);
    let _ = bus.unregister_object(registration);
    if lost.get() {
        eprintln!("{NAME} is unavailable or already owned by another file manager");
        Ok(glib::ExitCode::FAILURE)
    } else {
        Ok(result)
    }
}

#[cfg(test)]
pub(crate) mod tests;
