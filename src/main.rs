mod history;

use std::{cell::RefCell, cmp::Ordering, env, path::Path, rc::Rc};

use history::FolderHistory;

use gtk::{gio, glib, prelude::*};

const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden";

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
    is_dir(right)
        .cmp(&is_dir(left))
        .then_with(|| left.display_name().cmp(&right.display_name()))
}

fn entry_rows() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let row = gtk::Box::builder()
            .spacing(12)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        row.append(&gtk::Image::new());
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        row.append(&label);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let info = item.item().and_downcast::<gio::FileInfo>().unwrap();
        let row = item.child().and_downcast::<gtk::Box>().unwrap();
        let icon = row.first_child().and_downcast::<gtk::Image>().unwrap();
        let label = row.last_child().and_downcast::<gtk::Label>().unwrap();
        let icon_name = match info.file_type() {
            gio::FileType::Directory => "folder-symbolic",
            _ => "text-x-generic-symbolic",
        };
        icon.set_icon_name(Some(icon_name));
        label.set_label(&info.display_name());
    });
    factory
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

fn show_browser(app: &gtk::Application, initial: &gio::File) {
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
    let list = gtk::ListView::new(Some(selection), Some(entry_rows()));

    let status = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(6)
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

    let header = gtk::HeaderBar::new();
    let history = Rc::new(RefCell::new(FolderHistory::default()));
    let back = history_action("back", history.clone(), &directory, FolderHistory::back);
    let forward = history_action(
        "forward",
        history.clone(),
        &directory,
        FolderHistory::forward,
    );
    for (label, name, accel) in [
        ("Back", "win.back", "<Alt>Left"),
        ("Forward", "win.forward", "<Alt>Right"),
    ] {
        app.set_accels_for_action(name, &[accel]);
        let button = gtk::Button::builder()
            .label(label)
            .action_name(name)
            .build();
        header.pack_start(&button);
    }

    let up = gtk::Button::builder()
        .label("Up")
        .tooltip_text("Up")
        .build();
    up.connect_clicked(glib::clone!(
        #[strong]
        directory,
        move |_| {
            if let Some(parent) = directory.file().and_then(|file| file.parent()) {
                directory.set_file(Some(&parent));
            }
        }
    ));
    header.pack_start(&up);
    let location = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    header.set_title_widget(Some(&location));
    directory.connect_file_notify(glib::clone!(
        #[weak]
        up,
        #[weak]
        location,
        #[weak]
        back,
        #[weak]
        forward,
        move |directory| {
            if let Some(folder) = directory.file() {
                if let Some(path) = folder.path() {
                    let mut history = history.borrow_mut();
                    history.visit(path);
                    back.set_enabled(history.can_go_back());
                    forward.set_enabled(history.can_go_forward());
                }
                location.set_label(&folder.parse_name());
                location.set_tooltip_text(Some(&folder.parse_name()));
                up.set_sensitive(folder.parent().is_some());
            }
        }
    ));
    let hidden = gtk::ToggleButton::with_label("Show hidden");
    hidden.connect_toggled(move |button| {
        let show_hidden = button.is_active();
        filter.set_filter_func(move |item| {
            show_hidden || !item.downcast_ref::<gio::FileInfo>().unwrap().is_hidden()
        });
    });
    header.pack_end(&hidden);

    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&scroller);
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&status);
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Odyssey")
        .default_width(760)
        .default_height(500)
        .child(&content)
        .build();
    window.add_action(&back);
    window.add_action(&forward);
    window.set_titlebar(Some(&header));
    directory.set_file(Some(initial));
    window.present();
}

#[cfg(test)]
mod tests;
