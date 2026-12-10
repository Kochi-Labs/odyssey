mod files;
mod history;
mod places;
mod style;

use std::{
    cell::{Cell, RefCell},
    cmp::Ordering,
    env,
    path::Path,
    rc::Rc,
};

use history::FolderHistory;

use gtk::{gio, glib, prelude::*};

const ATTRIBUTES: &str = concat!(
    "standard::name,standard::display-name,standard::type,standard::is-hidden,",
    "standard::size,standard::fast-content-type,time::modified"
);

fn main() -> glib::ExitCode {
    let mut args = env::args_os().skip(1);
    let initial = args.next();
    if args.next().is_some() {
        eprintln!("Usage: odyssey [DIRECTORY]");
        return glib::ExitCode::FAILURE;
    }
    if initial.as_deref() == Some(std::ffi::OsStr::new("--help")) {
        println!("Usage: odyssey [DIRECTORY]\nOpen a folder, or your home directory by default.");
        return glib::ExitCode::SUCCESS;
    }
    let folder = gio::File::for_path(initial.map(Into::into).unwrap_or_else(glib::home_dir));
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| show_browser(app, &folder));
    app.run_with_args(&["odyssey"])
}

fn file_order(left: &gio::FileInfo, right: &gio::FileInfo) -> Ordering {
    let is_dir = |info: &gio::FileInfo| info.file_type() == gio::FileType::Directory;
    is_dir(right).cmp(&is_dir(left)).then_with(|| {
        // SAFETY: DirectoryList requests standard::display-name. Each FileInfo owns
        // its NUL-terminated name and stays alive and unmodified throughout this
        // main-thread comparison. Neither pointer escapes the call.
        unsafe {
            glib::ffi::g_strcmp0(
                gio::ffi::g_file_info_get_display_name(left.as_ptr()),
                gio::ffi::g_file_info_get_display_name(right.as_ptr()),
            )
        }
        .cmp(&0)
    })
}

fn activate_entry(info: &gio::FileInfo, directory: &gtk::DirectoryList, status: &gtk::Label) {
    // DirectoryList supplies the GFile so activation preserves the original filename bytes.
    let Some(file) = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
    else {
        return;
    };
    match info.file_type() {
        gio::FileType::Directory => directory.set_file(Some(&file)),
        gio::FileType::Regular => {
            let status = status.downgrade();
            let directory = directory.downgrade();
            let folder = file.parent();
            let name = info.display_name();
            gio::AppInfo::launch_default_for_uri_async(
                &file.uri(),
                None::<&gio::AppLaunchContext>,
                None::<&gio::Cancellable>,
                move |result| {
                    if let (Err(error), Some(status), Some(directory), Some(folder)) =
                        (result, status.upgrade(), directory.upgrade(), folder)
                        && directory
                            .file()
                            .is_some_and(|current| current.equal(&folder))
                        && directory.error().is_none()
                    {
                        status.set_label(&format!("Could not open {name}: {error}"));
                    }
                },
            );
        }
        _ => status.set_label("This type of file cannot be opened here."),
    }
}

fn update_status(
    directory: &gtk::DirectoryList,
    visible: &gtk::FilterListModel,
    status: &gtk::Label,
) {
    if let Some(error) = directory.error() {
        status.set_label(&format!("Could not read folder: {error}"));
    } else if directory.is_loading() {
        status.set_label("Loading…");
    } else {
        match visible.n_items() {
            0 if directory.n_items() > 0 => status.set_label("Only hidden items"),
            0 => status.set_label("Empty folder"),
            1 => status.set_label("1 item"),
            count => status.set_label(&format!("{count} items")),
        }
    }
}

fn history_action(
    name: &str,
    history: Rc<RefCell<FolderHistory>>,
    directory: &gtk::DirectoryList,
    step: fn(&mut FolderHistory) -> Option<&Path>,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.set_enabled(false);
    action.connect_activate(glib::clone!(
        #[weak]
        directory,
        move |_, _| {
            let target = step(&mut history.borrow_mut()).map(gio::File::for_path);
            if let Some(folder) = target {
                directory.set_file(Some(&folder));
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

fn show_browser(app: &gtk::Application, initial: &gio::File) {
    style::install();
    let directory = gtk::DirectoryList::new(Some(ATTRIBUTES), None::<&gio::File>);
    let filter =
        gtk::CustomFilter::new(|item| !item.downcast_ref::<gio::FileInfo>().unwrap().is_hidden());
    let visible = gtk::FilterListModel::new(Some(directory.clone()), Some(filter.clone()));
    let sorter = gtk::CustomSorter::new(|left, right| {
        file_order(left.downcast_ref().unwrap(), right.downcast_ref().unwrap()).into()
    });
    let sorted = gtk::SortListModel::new(Some(visible.clone()), Some(sorter));
    sorted.set_incremental(true);
    let selection = gtk::SingleSelection::new(Some(sorted));
    let list = gtk::ListView::new(Some(selection), Some(files::entry_rows()));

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
        move |list, pos| {
            if let Some(info) = list
                .model()
                .and_then(|model| model.item(pos))
                .and_downcast::<gio::FileInfo>()
            {
                activate_entry(&info, &directory, &status);
            }
        }
    ));
    directory.connect_loading_notify(glib::clone!(
        #[weak]
        visible,
        #[weak]
        status,
        move |directory| update_status(directory, &visible, &status)
    ));
    directory.connect_error_notify(glib::clone!(
        #[weak]
        visible,
        #[weak]
        status,
        move |directory| update_status(directory, &visible, &status)
    ));
    directory.connect_items_changed(glib::clone!(
        #[weak]
        visible,
        #[weak]
        status,
        move |directory, _, _, _| update_status(directory, &visible, &status)
    ));
    visible.connect_items_changed(glib::clone!(
        #[weak]
        directory,
        #[weak]
        status,
        move |visible, _, _, _| update_status(&directory, visible, &status)
    ));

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
    let sidebar = places::sidebar(&directory);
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
    let history = Rc::new(RefCell::new(FolderHistory::default()));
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
    ] {
        app.set_accels_for_action(name, &[accel]);
        let button: gtk::Button = tool_button(label, icon);
        button.set_action_name(Some(name));
        controls.append(&button);
    }

    let up: gtk::Button = tool_button("Up", "go-up-symbolic");
    up.connect_clicked(glib::clone!(
        #[strong]
        directory,
        move |_| {
            if let Some(parent) = directory.file().and_then(|file| file.parent()) {
                directory.set_file(Some(&parent));
            }
        }
    ));
    controls.append(&up);
    let title = gtk::Label::builder()
        .xalign(0.0)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["odyssey-folder-title"])
        .build();
    let location = gtk::Label::builder()
        .xalign(0.0)
        .selectable(true)
        .single_line_mode(true)
        .css_classes(["odyssey-path"])
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    let home = glib::home_dir();
    directory.connect_file_notify(glib::clone!(
        #[weak]
        up,
        #[weak]
        location,
        #[weak]
        title,
        #[weak]
        back,
        #[weak]
        forward,
        move |directory| {
            if let Some(folder) = directory.file() {
                let full_path = folder.parse_name();
                let mut displayed = full_path.clone();
                if let Some(path) = folder.path() {
                    if let Ok(relative) = path.strip_prefix(&home) {
                        displayed = if relative.as_os_str().is_empty() {
                            "~".into()
                        } else {
                            format!("~/{}", glib::filename_display_name(relative)).into()
                        };
                    }
                    if path.parent().is_none() {
                        title.set_label("File System");
                    } else if path == home {
                        title.set_label("Home");
                    } else {
                        title.set_label(&glib::filename_display_basename(&path));
                    }
                    let mut history = history.borrow_mut();
                    history.visit(path);
                    back.set_enabled(history.can_go_back());
                    forward.set_enabled(history.can_go_forward());
                }
                location.set_label(&displayed);
                location.set_tooltip_text(Some(&full_path));
                up.set_sensitive(folder.parent().is_some());
            }
        }
    ));
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    controls.append(&spacer);
    let hidden: gtk::ToggleButton = tool_button("Show hidden", "view-reveal-symbolic");
    hidden.connect_toggled(move |button| {
        let show_hidden = button.is_active();
        filter.set_filter_func(move |item| {
            show_hidden || !item.downcast_ref::<gio::FileInfo>().unwrap().is_hidden()
        });
    });
    controls.append(&hidden);

    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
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
    heading.append(&location);
    body.append(&heading);
    body.append(&files::column_headings());
    body.append(&scroller);
    pane.append(&body);
    pane.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    pane.append(&status);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&sidebar);
    content.append(&pane);
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(960)
        .default_height(620)
        .css_classes(["odyssey-window"])
        .child(&content)
        .build();
    title
        .bind_property("label", &window, "title")
        .sync_create()
        .build();
    window.connect_realize(glib::clone!(
        #[weak]
        places,
        move |window| {
            if let Some(surface) = window.surface() {
                let previous = Cell::new(None);
                surface.connect_layout(move |_, width, _| {
                    let wide = width >= 700;
                    if previous.replace(Some(wide)) != Some(wide) {
                        places.set_active(wide);
                    }
                });
            }
        }
    ));
    window.add_action(&back);
    window.add_action(&forward);
    directory.set_file(Some(initial));
    window.present();
}

#[cfg(test)]
mod tests;
