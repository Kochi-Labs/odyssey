mod archive;
mod clipboard_file;
mod columns;
mod context_menu;
mod convert;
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
mod tabs;
mod terminal;
mod transfer;
mod transfer_ui;
mod trash;
mod trash_ui;
mod undo;

use std::{
    cell::{Cell, RefCell},
    env,
    rc::Rc,
};

use directory::Directory;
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
    const USAGE: &str = "Usage: odyssey [DIRECTORY | URI | --file-manager1]";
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

fn activate_entry(info: &gio::FileInfo, directory: &Directory, status: &gtk::Label) {
    if directory.is_trash() {
        status.set_label("Restore this item to open it.");
        return;
    }
    let Some(file) = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
    else {
        return;
    };
    match info.file_type() {
        gio::FileType::Directory => directory.open(&file),
        gio::FileType::Regular => {
            let status = status.downgrade();
            let directory = directory.downgrade();
            let folder = file.parent();
            let name = info.display_name();
            glib::spawn_future_local(async move {
                let result = async {
                    if !file.is_native() {
                        if let Some(parent) = status
                            .upgrade()
                            .and_then(|s| s.root())
                            .and_downcast::<gtk::Window>()
                        {
                            return open_with::open_remote(&parent, &file).await;
                        }
                        return Ok(());
                    }
                    gio::AppInfo::launch_default_for_uri_future(
                        &file.uri(),
                        None::<&gio::AppLaunchContext>,
                    )
                    .await
                }
                .await;
                if result.is_ok() && file.is_native() {
                    places::library::remember(&file);
                }
                if let (Err(error), Some(status), Some(directory), Some(folder)) =
                    (result, status.upgrade(), directory.upgrade(), folder)
                    && directory
                        .file()
                        .is_some_and(|current| current.equal(&folder))
                    && !directory.has_error()
                {
                    status.set_label(&format!("Could not open {name}: {error}"));
                }
            });
        }
        _ => status.set_label("This type of file cannot be opened here."),
    }
}

fn history_action(
    name: &str,
    history: Rc<RefCell<FolderHistory>>,
    directory: &Directory,
    step: fn(&mut FolderHistory) -> Option<&gio::File>,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.set_enabled(false);
    action.connect_activate(glib::clone!(
        #[weak]
        directory,
        move |_, _| {
            let target = step(&mut history.borrow_mut()).cloned();
            if let Some(folder) = target {
                directory.open(&folder);
            }
        }
    ));
    action
}

fn tool_button<T: IsA<gtk::Button> + IsA<glib::Object>>(label: &'static str, icon: &str) -> T {
    // GTK 4.0 supports accessibility properties in Builder markup; gtk4-rs exposes
    // the corresponding Rust setter with its GTK 4.10 feature. Labels are constants.
    let class = T::static_type().name();
    let builder = gtk::Builder::from_string(&format!(
        r#"<interface><object class="{class}" id="button"><accessibility>
        <property name="label">{label}</property></accessibility></object></interface>"#
    ));
    let button = builder.object::<T>("button").expect("toolbar button");
    let base: &gtk::Button = button.upcast_ref();
    base.set_icon_name(icon);
    base.set_tooltip_text(Some(label));
    base.add_css_class("odyssey-tool");
    button
}

// Each toolbar keeps its actions available to shortcuts. GTK only needs the
// menu item widgets once the user first opens the corresponding popup.
fn menu_on_open(
    button: gtk::MenuButton,
    model: impl Fn() -> gio::Menu + 'static,
) -> gtk::MenuButton {
    button.set_create_popup_func(move |button| {
        if button.popover().is_none() {
            button.set_menu_model(Some(&model()));
        }
    });
    button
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
    let tabs = tabs::install(app, &window, directory, jobs);
    window.present();
    tabs
}

fn browser_page(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    directory: Directory,
    jobs: &jobs::Jobs,
    history: FolderHistory,
) -> tabs::Page {
    let actions = gio::SimpleActionGroup::new();
    let history = Rc::new(RefCell::new(history));
    let selection = selection::FileSelection::new(&directory);
    let list = gtk::ListView::new(Some(selection.clone()), None::<gtk::ListItemFactory>);

    list.add_css_class("odyssey-list");
    let status = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .margin_start(24)
        .margin_end(24)
        .margin_top(8)
        .margin_bottom(8)
        .css_classes(["odyssey-status"])
        .build();
    list.connect_activate(glib::clone!(
        #[strong]
        directory,
        #[strong]
        status,
        #[strong]
        history,
        move |list, pos| {
            if let Some(info) = list
                .model()
                .and_then(|model| model.item(pos))
                .and_downcast::<gio::FileInfo>()
            {
                if !directory.may_open(pos) {
                    directory.set_status_text("Permission denied. This item cannot be read.");
                    return;
                }
                if info.file_type() == gio::FileType::Directory
                    && !directory.is_trash()
                    && list
                        .activate_action("columns.enter", Some(&pos.to_variant()))
                        .is_ok()
                {
                    return;
                }
                if info.file_type() == gio::FileType::Directory && !directory.is_trash() {
                    history.borrow_mut().activated(pos);
                }
                activate_entry(&info, &directory, &status);
            }
        }
    ));
    directory
        .bind_property("status", &status, "label")
        .sync_create()
        .build();

    let toolbar = gtk::Box::builder()
        .spacing(3)
        .css_classes(["odyssey-toolbar"])
        .build();
    let controls = gtk::Box::builder()
        .spacing(3)
        .margin_start(10)
        .margin_end(10)
        .margin_top(6)
        .margin_bottom(6)
        .hexpand(true)
        .build();
    toolbar.append(&controls);
    let hidden: gtk::ToggleButton = tool_button("Show hidden", "view-reveal-symbolic");
    let view = files::View::new(&directory, &hidden, jobs);
    let search = search::SearchBar::new();
    let focus_files = glib::clone!(
        #[weak]
        toolbar,
        #[weak]
        search,
        #[weak]
        view,
        #[weak]
        list,
        move || {
            // A late visit may finish after F6 or a tab switch. Only
            // the active pane has its toolbar mapped in the window.
            if !toolbar.is_mapped() {
                return;
            }
            if let Some(results) = search.result_list() {
                results.grab_focus();
            } else {
                view.file_widget(&list).grab_focus();
            }
        }
    );
    let address = places::Location::new(&directory, focus_files.clone());
    network::watch(&directory);
    let sidebar = places::sidebar(&address, jobs);
    let places: gtk::ToggleButton = tool_button("Places", "sidebar-show-symbolic");
    places.set_active(true);
    places
        .bind_property("active", &sidebar, "visible")
        .sync_create()
        .build();
    controls.append(&places);
    let divider = gtk::Separator::new(gtk::Orientation::Vertical);
    divider.set_margin_top(6);
    divider.set_margin_bottom(6);
    divider.set_margin_start(5);
    divider.set_margin_end(5);
    controls.append(&divider);
    let back = history_action("back", history.clone(), &directory, FolderHistory::back);
    let forward = history_action(
        "forward",
        history.clone(),
        &directory,
        FolderHistory::forward,
    );
    for (label, icon, name, accel) in [
        ("Back", "go-previous-symbolic", "win.back", "<Alt>Left"),
        ("Forward", "go-next-symbolic", "win.forward", "<Alt>Right"),
        ("Up", "go-up-symbolic", "win.up", "<Alt>Up"),
    ] {
        app.set_accels_for_action(name, &[accel]);
        let button: gtk::Button = tool_button(label, icon);
        button.set_action_name(Some(name));
        controls.append(&button);
    }

    let up = gio::SimpleAction::new("up", None);
    up.connect_activate(glib::clone!(
        #[strong]
        directory,
        #[strong]
        history,
        move |_, _| {
            if let Some(folder) = directory.file()
                && let Some(parent) = folder.parent()
            {
                history.borrow_mut().up(&folder);
                directory.open(&parent);
            }
        }
    ));
    actions.add_action(&up);
    let title = gtk::Label::builder()
        .xalign(0.0)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["odyssey-folder-title"])
        .build();
    let home = glib::home_dir();
    directory.watch_folder(glib::clone!(
        #[strong]
        history,
        #[weak]
        up,
        #[weak]
        title,
        #[weak]
        back,
        #[weak]
        forward,
        move |directory| {
            if let Some(folder) = directory.file() {
                let library = places::library::title(&folder);
                if let Some(name) = library {
                    title.set_label(name);
                } else if folder.has_uri_scheme("trash") {
                    title.set_label("Trash");
                } else if !folder.is_native() {
                    let name = folder
                        .basename()
                        .filter(|name| name.file_name().is_some())
                        .map(glib::filename_display_name)
                        .unwrap_or_else(|| folder.uri());
                    title.set_label(&name);
                } else if let Some(path) = folder.path() {
                    if path.parent().is_none() {
                        title.set_label("File System");
                    } else if path == home {
                        title.set_label("Home");
                    } else {
                        title.set_label(&glib::filename_display_basename(&path));
                    }
                }
                let mut history = history.borrow_mut();
                history.visit(&folder);
                back.set_enabled(history.can_go_back());
                forward.set_enabled(history.can_go_forward());
                up.set_enabled(library.is_none() && folder.parent().is_some());
            }
        }
    ));
    let file_controls = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    file_controls.set_hexpand(true);
    controls.append(&file_controls);
    file_controls.append(&search.entry);
    file_controls.append(&search.scope);
    search.entry.connect_stop_search(glib::clone!(
        #[weak]
        search,
        move |_| {
            search.reset();
            focus_files();
        }
    ));
    let focus_filter = gio::SimpleAction::new("filter", None);
    let recursive = gio::SimpleAction::new("search-subfolders", None);
    for (action, include_subfolders) in [(&focus_filter, false), (&recursive, true)] {
        action.connect_activate(glib::clone!(
            #[weak]
            search,
            move |_, _| search.focus(include_subfolders)
        ));
        actions.add_action(action);
    }
    let search_access = glib::clone!(
        #[weak]
        search,
        #[weak]
        recursive,
        move |dir: &Directory| {
            let enabled = dir.is_local() || network::remote(dir);
            search.scope.set_sensitive(enabled);
            recursive.set_enabled(enabled);
        }
    );
    directory.watch_folder(search_access.clone());
    directory.connect_status_notify(search_access);
    app.set_accels_for_action("win.filter", &["<Control>f"]);
    app.set_accels_for_action("win.search-subfolders", &["<Control><Shift>f"]);
    // The toolbar, contextual actions, and reveal operations all toggle this
    // page's button. A shortcut on the active pane uses the same transition.
    let show_hidden = gio::SimpleAction::new("show-hidden", None);
    show_hidden.connect_activate(glib::clone!(
        #[weak]
        hidden,
        move |_, _| hidden.set_active(!hidden.is_active())
    ));
    hidden.connect_toggled(glib::clone!(
        #[weak]
        directory,
        move |button| directory.show_hidden(button.is_active())
    ));
    directory.watch_folder(glib::clone!(
        #[weak]
        hidden,
        #[weak]
        show_hidden,
        move |directory| {
            let enabled = !directory.is_trash() && !directory.is_library();
            hidden.set_sensitive(enabled);
            show_hidden.set_enabled(enabled);
        }
    ));
    actions.add_action(&show_hidden);
    app.set_accels_for_action("win.show-hidden", &["<Control>h"]);
    let refresh = gio::SimpleAction::new("refresh", None);
    refresh.connect_activate(glib::clone!(
        #[weak]
        directory,
        #[weak]
        search,
        #[weak]
        hidden,
        move |_, _| {
            if search.scope.is_active() {
                search.update(&directory, &hidden);
            } else {
                directory.refresh();
            }
        }
    ));
    actions.add_action(&refresh);
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    file_controls.append(&hidden);
    let factory = files::entry_rows(&view);
    let rows = context_menu::install(&list, &factory, &directory, &hidden, jobs);
    history::install(&history, &directory, &list, &rows, &view, &toolbar);
    list.set_factory(Some(&factory));
    directory.connect_local(
        "sort-applied",
        false,
        glib::clone!(
            #[weak]
            list,
            #[upgrade_or]
            None,
            move |_| {
                if list.model().is_some_and(|model| model.n_items() > 0) {
                    // Reset GTK's previous scroll anchor so the new largest,
                    // newest or first item is visible, preserving selection.
                    let _ = list.activate_action("list.scroll-to-item", Some(&0u32.to_variant()));
                }
                None
            }
        ),
    );

    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .overlay_scrolling(false)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let pane = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .css_classes(["odyssey-main"])
        .build();
    pane.append(&toolbar);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_start(24)
        .margin_end(24)
        .vexpand(true)
        .build();
    let heading = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .margin_top(20)
        .margin_bottom(18)
        .css_classes(["odyssey-folder-header"])
        .build();
    heading.append(&title);
    address.append_to(&heading);
    body.append(&heading);
    let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&files);
    files.append(&view.headings);
    files.append(&scroller);
    convert::install(&files, &directory, jobs);
    pane.append(&body);
    let footer_line = gtk::Separator::new(gtk::Orientation::Horizontal);
    pane.append(&footer_line);
    let selected = gtk::Label::builder()
        .css_classes(["odyssey-status"])
        .margin_end(24)
        .visible(false)
        .build();
    let update_selected = glib::clone!(
        #[weak]
        selected,
        move |model: &selection::FileSelection| {
            let count = model.selection().size();
            selected.set_visible(count > 0);
            if count > 0 {
                selected.set_label(&format!("{count} selected"));
            }
        }
    );
    selection.connect_selection_changed({
        let update_selected = update_selected.clone();
        move |model, _, _| update_selected(model)
    });
    selection.connect_items_changed(move |model, _, _, _| update_selected(model));
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    status.set_hexpand(true);
    footer.append(&status);
    footer.append(&selected);
    footer::install(&footer, &directory, &selection);
    footer.append(&pattern::menu(app, window, &actions, &directory));
    pane.append(&footer);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&sidebar);
    content.append(&pane);
    transfer_ui::shortcuts(&content, &list, &files);
    // Let popovers handle Escape first. A filter remains active when focus
    // moves to a row, a sort heading or the hidden-files toggle.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        search,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && (search.scope.is_active() || !search.entry.text().is_empty())
            {
                search.entry.emit_stop_search();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    content.add_controller(keys);
    app.set_accels_for_action("win.location", &["<Control>l"]);
    actions.add_action(&address.action());
    edit::install(window, &actions, &list, &directory, &hidden, &rows, jobs);
    let reveal_file = glib::clone!(
        #[weak]
        toolbar,
        #[weak]
        directory,
        #[weak]
        list,
        #[weak]
        hidden,
        #[weak]
        view,
        #[strong]
        rows,
        move |file: &gio::File| {
            let Some(folder) = file.parent() else { return };
            let Some(name) = file.basename() else { return };
            let rows = rows.clone();
            // A disconnected visit can wait indefinitely for Retry. It must
            // not keep a closed pane or its toolbar alive.
            let list = list.downgrade();
            let hidden = hidden.downgrade();
            let toolbar = toolbar.downgrade();
            let view = Rc::downgrade(&view);
            directory.open_then(&folder, move |directory| {
                let (Some(list), Some(hidden)) = (list.upgrade(), hidden.upgrade()) else {
                    return;
                };
                // Opening the current folder skips loading, leaving any previous
                // status message in place until the next scan.
                if directory.is_ready() {
                    directory.update_count();
                }

                edit::reveal_with_focus(
                    directory,
                    &list,
                    &hidden,
                    name,
                    (!directory.is_local()).then_some("Requested item unavailable"),
                    move |list, pos| {
                        let Some(view) = view.upgrade() else {
                            return;
                        };
                        let widget = view.file_widget(list);
                        if widget.is_mapped()
                            && toolbar.upgrade().is_some_and(|bar| bar.is_mapped())
                        {
                            view.file_rows(&rows).focus_position(widget, pos);
                        }
                    },
                );
            });
        }
    );
    let reveal = {
        let reveal_file = reveal_file.clone();
        move |path: &std::path::Path| reveal_file(&gio::File::for_path(path))
    };
    siblings::install(&files, &directory, jobs, reveal.clone());
    duplicates::install(window, &actions, &directory, reveal.clone());
    actions.add_action(&back);
    actions.add_action(&forward);
    view.install(app, &actions, &file_controls, &files, &list, &rows);
    job_ui::install(app, window, &actions, &controls, jobs, &list, &directory);
    controls.append(&tabs::menu());
    // Navigation and leaving a search can independently change availability.
    let update_actions = glib::clone!(
        #[weak]
        files,
        #[weak]
        actions,
        move |directory: &Directory| {
            let visible = files.get_visible();
            let local = visible && directory.is_local();
            let trash = visible
                && directory.is_trash()
                && directory.file().is_some_and(|f| f.parent().is_none());
            for (names, enabled) in [
                (&["select-pattern", "invert-selection"][..], visible),
                (
                    &["rename", "new-folder"][..],
                    local || (visible && network::writable(directory)),
                ),
                (
                    &["copy-files-to"][..],
                    local || (visible && network::remote(directory)),
                ),
                (
                    &["move-to-trash", "compress", "extract", "find-duplicates"][..],
                    local,
                ),
                (
                    &[
                        "restore-trash",
                        "restore-trash-to",
                        "empty-trash",
                        "discard-trash",
                    ][..],
                    trash,
                ),
            ] {
                for name in names {
                    if let Some(action) = actions
                        .lookup_action(name)
                        .and_downcast::<gio::SimpleAction>()
                    {
                        action.set_enabled(enabled);
                    }
                }
            }
        }
    );
    directory.watch_folder(update_actions.clone());
    directory.connect_status_notify(update_actions.clone());
    directory.connect_read_only_notify(update_actions.clone());
    let show_folder = glib::clone!(
        #[weak]
        files,
        #[weak]
        footer,
        #[weak]
        footer_line,
        #[weak]
        directory,
        move |visible: bool| {
            files.set_visible(visible);
            footer.set_visible(visible);
            footer_line.set_visible(visible);
            update_actions(&directory);
        }
    );
    search.install(
        &directory,
        &body,
        &hidden,
        show_folder.clone(),
        reveal_file.clone(),
    );
    let library = places::library::install(
        window,
        &actions,
        &directory,
        reveal_file,
        &body,
        glib::clone!(
            #[weak]
            file_controls,
            #[weak]
            focus_filter,
            move |open| {
                show_folder(!open);
                file_controls.set_visible(!open);
                focus_filter.set_enabled(!open);
            }
        ),
    );
    tabs::Page {
        search,
        library,
        hidden,
        view,
        pane,
        toolbar,
        history,
        content,
        title,
        places,
        list,
        rows,
        directory,
        actions,
    }
}

#[cfg(test)]
mod tests;
