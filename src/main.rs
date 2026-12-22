mod archive;
mod browser_page;
mod clipboard_file;
mod columns;
mod context_menu;
mod convert;
mod custom_actions;
mod directory;
mod document;
mod duplicates;
mod edit;
mod file_manager;
mod files;
mod footer;
mod frame_probe;
mod history;
mod inspect;
mod job_copy;
mod job_ui;
mod jobs;
mod network;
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
mod tabs;
mod terminal;
mod transfer;
mod transfer_ui;
mod trash;
mod trash_ui;
mod undo;

use std::{cell::Cell, env, rc::Rc};

use browser_page::{browser_page, menu_on_open, tool_button};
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
    const USAGE: &str =
        "Usage: odyssey [DIRECTORY | URI | --file-manager1 | --version | --diagnostics | --help]";
    let mut args = env::args_os().skip(1);
    let mut initial = args.next();
    // Desktop handlers may receive a URI from another application. Never
    // interpret its argument as a command or contact a server without consent.
    let desktop = initial.as_deref() == Some(std::ffi::OsStr::new("--desktop"));
    if desktop {
        initial = args.next();
    }
    if args.next().is_some() {
        eprintln!("{USAGE}");
        return glib::ExitCode::FAILURE;
    }
    if !desktop && initial.as_deref() == Some(std::ffi::OsStr::new("--diagnostics")) {
        println!("{}", support::summary());
        return glib::ExitCode::SUCCESS;
    }
    if !desktop && initial.as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("Odyssey {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    if !desktop && initial.as_deref() == Some(std::ffi::OsStr::new("--help")) {
        println!(
            "{USAGE}\nOpen a folder, or your home directory by default.\n--file-manager1 serves ShowFolders and ShowItems on the session bus until stopped."
        );
        return glib::ExitCode::SUCCESS;
    }
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    if !desktop && initial.as_deref() == Some(std::ffi::OsStr::new("--file-manager1")) {
        return file_manager::run(&app).unwrap_or_else(|error| {
            eprintln!("Could not start FileManager1: {error}");
            glib::ExitCode::FAILURE
        });
    }
    let (folder, remote) = match initial.as_deref().map(launch_folder).transpose() {
        Ok(Some(file)) if file.is_native() => (file, None),
        Ok(remote) => (gio::File::for_path(glib::home_dir()), remote),
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    };
    // Establish the monitor before dispatching the scan, then let both run
    // during GTK startup. A subsequent activation gets its own directory.
    let initial = Cell::new(Some(Directory::for_folder(&folder)));
    let jobs = jobs::Jobs::default();
    app.connect_activate(move |app| {
        let directory = initial
            .take()
            .unwrap_or_else(|| Directory::for_folder(&folder));
        let tabs = show_browser(app, directory, &jobs);
        if let Some(target) = &remote {
            open_launch(&tabs.initial_page(), target, desktop);
        }
    });
    app.run_with_args(&["odyssey"])
}

fn open_launch(page: &Rc<tabs::Page>, target: &gio::File, desktop: bool) {
    if desktop {
        file_manager::confirm_remote(page, &target.uri(), Default::default());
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

const INITIAL_WINDOW_HEIGHT: i32 = 620;

fn show_browser_with_id(
    app: &gtk::Application,
    directory: Directory,
    jobs: &jobs::Jobs,
    startup_id: &str,
) -> Rc<tabs::Tabs> {
    style::install();
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(960)
        .default_height(INITIAL_WINDOW_HEIGHT)
        .css_classes(["odyssey-window"])
        .build();
    if !startup_id.is_empty() {
        window.set_startup_id(startup_id);
    }
    frame_probe::install(&window, &directory);
    shortcuts::install(app, &window);
    support::install(&window);
    files::appearance::install(app, &window);
    undo::install(&window, jobs);
    let tabs = tabs::install(app, &window, directory, jobs);
    window.present();
    tabs
}

#[cfg(test)]
mod tests;
