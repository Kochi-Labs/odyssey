//! Explicit, session-only support for desktop "Show in Folder" requests.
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
    <method name="ShowItems">
      <arg name="URIs" type="as" direction="in"/>
      <arg name="StartupId" type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

type Requests = BTreeMap<PathBuf, HashSet<PathBuf>>;

// Decode directly to Unix paths. Never treat values supplied by another
// application as commands, text paths, or files to launch.
fn group(uris: &[String]) -> Option<Requests> {
    let mut folders = Requests::new();
    for uri in uris {
        let (path, host) = glib::filename_from_uri(uri).ok()?;
        if host.is_some_and(|h| !h.eq_ignore_ascii_case("localhost"))
            || !path.is_absolute()
            || path.components().any(|part| part == Component::ParentDir)
        {
            return None;
        }
        folders
            .entry(path.parent()?.into())
            .or_default()
            .insert(path.file_name()?.into());
    }
    (!folders.is_empty()).then_some(folders)
}

fn reveal(page: &Rc<Page>, names: &HashSet<PathBuf>) {
    let directory = &page.directory;
    let (mut selected, hidden) = directory.requested_rows(names);
    if hidden && !page.hidden.is_active() {
        page.hidden.set_active(true);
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
                let _ = widget.activate_action("list.scroll-to-item", Some(&pos.to_variant()));
            }
            glib::ControlFlow::Break
        }
    ));
}

fn after_load(page: &Rc<Page>, names: HashSet<PathBuf>) {
    let directory = &page.directory;
    if directory.is_ready() {
        reveal(page, &names);
        return;
    }
    if directory.has_error() {
        return;
    }
    let parent = directory.file();
    // The next status publishes the initial scan (including an empty or
    // unreadable folder), or announces navigation away. Consume it only once.
    let handler = Rc::new(Cell::new(None));
    handler.set(Some(directory.connect_status_notify(glib::clone!(
        #[strong]
        handler,
        #[weak]
        page,
        move |dir| {
            if let Some(id) = handler.take() {
                dir.disconnect(id);
            }
            if dir.is_ready() && dir.file() == parent {
                reveal(&page, &names);
            }
        }
    ))));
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
        .method_call(move |_, _, _, _, _, parameters, reply| {
            let (uris, startup_id) = parameters.get::<(Vec<String>, String)>().unwrap();
            let Some(folders) = group(&uris) else {
                reply.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "Expected local file URIs with a parent folder",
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
                after_load(&tabs.initial_page(), names);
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
mod tests;
