mod accessibility;
mod archive;
mod browser_page;
mod clipboard_file;
mod columns;
mod context_menu;
mod convert;
mod custom_actions;
mod desktop;
mod directory;
mod document;
mod duplicates;
mod edit;
mod file_manager;
mod files;
use files::{customize, folder_style};
mod finder_icons;
mod footer;
mod frame_probe;
mod history;
mod i18n;
mod inspect;
mod job_copy;
mod job_ui;
mod jobs;
mod local_recovery;
mod network;
mod notifications;
mod open_with;
mod pattern;
mod places;
mod scan;
mod search;
mod selection;
mod shortcuts;
mod siblings;
mod style;
mod support;
mod sync;
mod tabs;
mod terminal;
mod transfer;
mod transfer_ui;
mod trash;
mod trash_ui;
mod undo;

#[cfg(test)]
use std::cell::Cell;
use std::{env, rc::Rc};

use browser_page::{browser_page, icon_menu, menu_on_open, tool_button};
use directory::Directory;
#[cfg(test)]
use history::FolderHistory;

use gtk::{gio, glib, prelude::*};

// Inspect only the scheme prefix. In particular, absolute Unix paths skip
// UTF-8 conversion and URI decoding, including paths containing "://".
fn launch_folder(arg: &std::ffi::OsStr) -> Result<gio::File, &'static str> {
    let bytes = arg.as_encoded_bytes();
    let Some(pos) = bytes.iter().position(|&c| c == b'/' || c == b':') else {
        return Ok(gio::File::for_path(arg));
    };
    if !bytes[pos..].starts_with(b"://") {
        return Ok(gio::File::for_path(arg));
    }
    let uri = arg.to_str().ok_or("Invalid folder URI.")?;
    if uri.starts_with("file:") {
        return file_manager::local_uri(uri)
            .map(gio::File::for_path)
            .ok_or("Invalid local folder URI.");
    }
    places::remote_folder(uri)
}

fn main() -> glib::ExitCode {
    i18n::init();
    const USAGE: &str = "Usage: odyssey [DIRECTORY | URI | --file-manager1 | --restore-desktop | --version | --diagnostics | --help]";
    let mut args = env::args_os().skip(1);
    let first = args.next();
    let flag = first.as_deref().and_then(std::ffi::OsStr::to_str);
    // Desktop handlers may receive URIs from another application. Never
    // interpret any target as an option or contact a server without consent.
    if flag == Some("--desktop") {
        let targets = args
            .map(|arg| launch_folder(&arg))
            .collect::<Result<Vec<_>, _>>();
        return file_manager::activation::launch(targets, true);
    }
    if args.next().is_some() {
        eprintln!("{USAGE}");
        return glib::ExitCode::FAILURE;
    }
    match flag {
        Some("--sync-service") => {
            if let Err(error) = sync::service::run() {
                eprintln!("Sync service stopped: {error}");
                return glib::ExitCode::FAILURE;
            }
        }
        Some("--diagnostics") => println!("{}", support::summary()),
        Some("--version") => println!("Odyssey {}", env!("CARGO_PKG_VERSION")),
        Some("--help") => println!(
            "{USAGE}\nOpen a folder, or your home directory by default.\n--file-manager1 serves ShowFolders, ShowItems and ShowItemProperties on the session bus until stopped.\n--restore-desktop restores the previous folder handler."
        ),
        Some("--restore-desktop") => {
            if let Err(message) = desktop::restore() {
                eprintln!("{message}");
                return glib::ExitCode::FAILURE;
            }
        }
        Some(mode @ ("--file-manager1" | "--file-manager1-service")) => {
            let app = gtk::Application::new(
                Some(file_manager::activation::APP_ID),
                gio::ApplicationFlags::NON_UNIQUE,
            );
            return file_manager::run(&app, mode == "--file-manager1-service").unwrap_or_else(
                |error| {
                    eprintln!("Could not start FileManager1: {error}");
                    glib::ExitCode::FAILURE
                },
            );
        }
        Some("--gapplication-service") => return file_manager::activation::service(),
        _ => {
            let targets = first.as_deref().map(launch_folder).into_iter().collect();
            return file_manager::activation::launch(targets, false);
        }
    }
    glib::ExitCode::SUCCESS
}

fn open_launch(page: &Rc<tabs::Page>, target: &gio::File, desktop: bool) {
    if desktop {
        file_manager::confirm_folder(page, &target.uri());
    } else {
        page.directory.open(target);
    }
}

// Missing attributes are common on WebDAV. Only an explicit denial blocks
// an otherwise supported read. The backend still decides at operation time.
fn read_denied(info: &gio::FileInfo) -> bool {
    info.has_attribute("access::can-read") && !info.boolean("access::can-read")
}

fn show_browser(app: &gtk::Application, directory: Directory, jobs: &jobs::Jobs) -> Rc<tabs::Tabs> {
    show_browser_with_id(app, directory, jobs, "")
}

const INITIAL_WINDOW_HEIGHT: i32 = 704;

fn show_browser_with_id(
    app: &gtk::Application,
    directory: Directory,
    jobs: &jobs::Jobs,
    startup_id: &str,
) -> Rc<tabs::Tabs> {
    style::install();
    sync::service::resume();
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(1040)
        .default_height(INITIAL_WINDOW_HEIGHT)
        .css_classes(["odyssey-window"])
        .build();
    // The active tab supplies its own draggable title row. Keep GTK's
    // client-side resize handles without a second system title bar.
    let titlebar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    titlebar.set_visible(false);
    window.set_titlebar(Some(&titlebar));
    if !startup_id.is_empty() {
        window.set_startup_id(startup_id);
    }
    frame_probe::install(&window, &directory);
    shortcuts::install(app, &window);
    support::install(&window);
    folder_style::load();
    files::appearance::install(app, &window);
    files::icon_layout::install(app, &window);
    customize::install(&window);
    undo::install(&window, jobs);
    let tabs = tabs::install(app, &window, directory, jobs);
    window.present();
    tabs
}

#[cfg(test)]
mod tests;
