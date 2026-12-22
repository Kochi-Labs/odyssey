//! GApplication exports org.freedesktop.Application and forwards GTK's
//! startup notification ID and Wayland activation token on each invocation.
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, collections::HashSet};

use crate::{Directory, jobs::Jobs};

pub(crate) const APP_ID: &str = "io.github.kochi_labs.Odyssey";
const APP_PATH: &str = "/io/github/kochi_labs/Odyssey";

fn home() -> gio::File {
    gio::File::for_path(glib::home_dir())
}

// Validate the original batch before GApplication turns URIs into GFiles.
// Canonicalization can silently drop an invalid file host or credentials.
// This filter runs on GDBus's worker thread. Never call GTK or GVfs here.
fn filter_open(bus: &gio::DBusConnection) -> gio::FilterId {
    bus.add_filter(|bus, message, incoming| {
        if incoming
            && message.message_type() == gio::DBusMessageType::MethodCall
            && message.path().as_deref() == Some(APP_PATH)
            && message.member().as_deref() == Some("Open")
            && matches!(
                message.interface().as_deref(),
                Some("org.freedesktop.Application" | "org.gtk.Application")
            )
        {
            let uris = message
                .body()
                .and_then(|body| body.try_child_value(0))
                .and_then(|uris| uris.get::<Vec<String>>());
            if !uris.is_some_and(|uris| {
                !uris.is_empty()
                    && uris.iter().all(|uri| {
                        if uri.starts_with("file:") {
                            super::local_uri(uri).is_some()
                        } else {
                            crate::places::valid_remote_uri(uri)
                        }
                    })
            }) {
                let error = message.new_method_error_literal(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "Expected local or supported remote folder URIs",
                );
                let _ = bus.send_message(&error, gio::DBusSendMessageFlags::NONE);
                return None;
            }
        }
        Some(message.clone())
    })
}

fn application(flags: gio::ApplicationFlags, initial: Option<Directory>) -> gtk::Application {
    let app = gtk::Application::new(Some(APP_ID), flags | gio::ApplicationFlags::HANDLES_OPEN);
    let jobs = Jobs::with_user_preferences();
    app.connect_startup(glib::clone!(
        #[strong]
        jobs,
        move |app| {
            crate::notifications::install(app, &jobs);
            let new_window = gio::SimpleAction::new("new-window", None);
            new_window.connect_activate(glib::clone!(
                #[weak]
                app,
                #[strong]
                jobs,
                move |_, _| {
                    crate::show_browser(&app, Directory::for_folder(&home()), &jobs);
                }
            ));
            app.add_action(&new_window);
        }
    ));
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            app.activate_action("new-window", None);
        }
    });
    let initial = Cell::new(initial);
    app.connect_open(move |app, files, _| {
        let mut seen = HashSet::new();
        for file in files {
            if files.len() > 1 && !seen.insert(file.uri()) {
                continue;
            }
            let folder = if file.is_native() {
                file.clone()
            } else {
                home()
            };
            let directory = initial
                .take()
                .filter(|d| d.file().is_some_and(|f| f.equal(&folder)))
                .unwrap_or_else(|| Directory::for_folder(&folder));
            let tabs = crate::show_browser(app, directory, &jobs);
            if !file.is_native() {
                crate::open_launch(&tabs.initial_page(), file, true);
            }
        }
    });
    app
}

fn run(
    flags: gio::ApplicationFlags,
    initial: Option<Directory>,
    args: &[String],
) -> glib::ExitCode {
    // Install before registration so the first, bus-activating Open is checked too.
    let filter = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .ok()
        .map(|bus| {
            let id = filter_open(&bus);
            (bus, id)
        });
    let result = application(flags, initial).run_with_args(args);
    if let Some((bus, id)) = filter {
        bus.remove_filter(id);
    }
    result
}

pub(crate) fn service() -> glib::ExitCode {
    run(gio::ApplicationFlags::IS_SERVICE, None, &["odyssey".into()])
}

pub(crate) fn launch(
    targets: Result<Vec<gio::File>, &'static str>,
    desktop: bool,
) -> glib::ExitCode {
    let mut targets = match targets {
        Ok(files) => files,
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    };
    if targets.is_empty() {
        targets.push(home());
    }
    // The direct CLI is trusted to connect without a prompt. Keep this
    // exception process-local so other apps cannot request it via D-Bus.
    if !desktop && !targets[0].is_native() {
        let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
        let jobs = Jobs::with_user_preferences();
        app.connect_startup(glib::clone!(
            #[strong]
            jobs,
            move |app| crate::notifications::install(app, &jobs)
        ));
        app.connect_activate(move |app| {
            let tabs = crate::show_browser(app, Directory::for_folder(&home()), &jobs);
            crate::open_launch(&tabs.initial_page(), &targets[0], false);
        });
        return app.run_with_args(&["odyssey"]);
    }
    // Start monitoring and scanning during GTK startup. Forward absolute
    // URIs to the primary so relative and non-UTF-8 CLI paths survive.
    let initial = targets[0]
        .is_native()
        .then(|| Directory::for_folder(&targets[0]));
    let mut args = vec!["odyssey".into()];
    args.extend(targets.iter().map(|file| file.uri().to_string()));
    run(gio::ApplicationFlags::empty(), initial, &args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{in_private_trash_session, wait_for};
    use std::{collections::HashMap, fs};

    #[test]
    #[ignore = "requires a GTK display and dbus-run-session"]
    fn desktop_activation_on_private_bus() {
        in_private_trash_session(
            "file_manager::activation::tests::desktop_activation_on_private_bus",
            |home| {
                let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
                let filter = filter_open(&bus);
                let app = application(gio::ApplicationFlags::IS_SERVICE, None);
                app.register(gio::Cancellable::NONE).unwrap();
                assert!(!app.is_remote());
                assert!(app.windows().is_empty());
                let call = |method, args: glib::Variant| {
                    glib::MainContext::default().block_on(bus.call_future(
                        Some(APP_ID),
                        APP_PATH,
                        "org.freedesktop.Application",
                        method,
                        Some(&args),
                        None,
                        gio::DBusCallFlags::NO_AUTO_START,
                        5000,
                    ))
                };
                let data = HashMap::from([
                    ("desktop-startup-id", "startup-test".to_variant()),
                    ("activation-token", "token-test".to_variant()),
                ]);
                let activate = || call("Activate", (&data,).to_variant()).unwrap();
                activate();
                assert_eq!(app.windows().len(), 1);
                activate();
                assert_eq!(app.windows().len(), 1);

                let open = |uris: &[&str]| call("Open", (uris, &data).to_variant());
                let uri = |name| {
                    let folder = home.join(name);
                    fs::create_dir(&folder).unwrap();
                    gio::File::for_path(folder).uri()
                };
                let first = uri("First #1");
                let second = uri("Second");
                for unsafe_uri in [
                    "file://other/tmp",
                    "file:///tmp/../etc",
                    "sftp://me:secret@host.invalid/path",
                    "https://host.invalid/path",
                ] {
                    let error = open(&[&first, unsafe_uri]).unwrap_err();
                    assert!(!error.message().contains("secret"));
                    assert_eq!(app.windows().len(), 1);
                }
                open(&[&first, &second, &first]).unwrap();
                assert_eq!(app.windows().len(), 3);
                for title in ["First #1", "Second"] {
                    wait_for(|| {
                        app.windows()
                            .iter()
                            .any(|w| w.title().as_deref() == Some(title))
                    });
                }
                call(
                    "ActivateAction",
                    ("new-window", Vec::<glib::Variant>::new(), &data).to_variant(),
                )
                .unwrap();
                assert_eq!(app.windows().len(), 4);
                call(
                    "ActivateAction",
                    ("view-operations", Vec::<glib::Variant>::new(), &data).to_variant(),
                )
                .unwrap();
                let operations = || {
                    app.windows().iter().find_map(|window| {
                        crate::tests::find::<gtk::MenuButton>(window.upcast_ref(), &|button| {
                            button
                                .tooltip_text()
                                .is_some_and(|text| text.starts_with("File Operations"))
                                && button.popover().is_some_and(|popover| popover.is_mapped())
                        })
                    })
                };
                wait_for(|| operations().is_some());
                operations().unwrap().popdown();

                let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                server.set_nonblocking(true).unwrap();
                let target = format!("dav://{}/requested", server.local_addr().unwrap());
                open(&[&target]).unwrap();
                let prompt = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|widget| widget.downcast::<gtk::MessageDialog>().ok())
                        .find(|dialog| dialog.is_mapped())
                };
                wait_for(|| prompt().is_some());
                prompt().unwrap().response(gtk::ResponseType::Cancel);
                wait_for(|| prompt().is_none());
                assert_eq!(
                    server.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );

                for window in app.windows() {
                    window.close();
                }
                bus.remove_filter(filter);
            },
        );
    }
}
