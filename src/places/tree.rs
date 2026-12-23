use std::{cell::OnceCell, path::PathBuf, rc::Rc};

use gtk::{gdk, gio, glib, prelude::*};

use super::Location;

pub(super) enum Node {
    Folder(PathBuf),
    Loading(gio::Cancellable),
    Notice(String),
}

fn read_children(
    path: PathBuf,
    show_hidden: bool,
    cancel: &gio::Cancellable,
) -> Result<Vec<PathBuf>, glib::Error> {
    let folder = gio::File::for_path(&path);
    let entries = folder.enumerate_children(
        "standard::name,standard::type,standard::is-symlink,standard::is-hidden",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel),
    )?;
    let mut paths = Vec::new();
    while let Some(entry) = entries.next_file(Some(cancel))? {
        if entry.file_type() == gio::FileType::Directory
            && !entry.is_symlink()
            && (show_hidden || !entry.is_hidden())
        {
            paths.push(path.join(entry.name()));
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

// GTK may ask whether a row is expandable without opening it. Supply a
// placeholder here and start work only when that row enters the flat model.
fn children(item: &glib::Object) -> Option<gio::ListModel> {
    let item = item.downcast_ref::<glib::BoxedAnyObject>()?;
    if !matches!(*item.borrow::<Node>(), Node::Folder(_)) {
        return None;
    }
    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    let cancel = gio::Cancellable::new();
    model.append(&glib::BoxedAnyObject::new(Node::Loading(cancel.clone())));
    model.add_weak_ref_notify_local(move || cancel.cancel());
    Some(model.upcast())
}

fn populate(row: &gtk::TreeListRow, show_hidden: bool) {
    let Some(item) = row.item().and_downcast::<glib::BoxedAnyObject>() else {
        return;
    };
    let Node::Loading(cancel) = &*item.borrow::<Node>() else {
        return;
    };
    let cancel = cancel.clone();
    let parent = row.parent().expect("loading row has a parent");
    let item = parent
        .item()
        .and_downcast::<glib::BoxedAnyObject>()
        .unwrap();
    let Node::Folder(path) = &*item.borrow::<Node>() else {
        return;
    };
    let path = path.clone();
    let store = parent
        .children()
        .and_downcast::<gio::ListStore>()
        .unwrap()
        .downgrade();
    glib::spawn_future_local(async move {
        if cancel.is_cancelled() {
            return;
        }
        let result = gio::spawn_blocking(move || read_children(path, show_hidden, &cancel)).await;
        // Collapsing any ancestor drops this exact model and cancels its
        // request. Re-expansion creates a new model even for the same path.
        let Some(store) = store.upgrade() else { return };
        let nodes = match result {
            Ok(Ok(paths)) if paths.is_empty() => vec![Node::Notice("No subfolders".into())],
            Ok(Ok(paths)) => paths.into_iter().map(Node::Folder).collect(),
            Ok(Err(error)) => vec![Node::Notice(format!("Unavailable. {error}"))],
            Err(_) => vec![Node::Notice("Could not read this folder".into())],
        };
        let rows: Vec<_> = nodes.into_iter().map(glib::BoxedAnyObject::new).collect();
        store.splice(0, 1, &rows);
    });
}

fn roots(location: &Location) -> gio::ListStore {
    // Direct shortcuts to the starting location and its siblings avoid an
    // eager series of reads through every ancestor from the filesystem root.
    let mut paths = Vec::new();
    if let Some(path) = location
        .directory
        .file()
        .filter(|f| f.is_native())
        .and_then(|f| f.path())
    {
        paths.push(path.clone());
        if let Some(parent) = path.parent() {
            paths.push(parent.to_owned());
        }
    }
    for path in [glib::home_dir(), PathBuf::from("/")] {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for path in paths {
        store.append(&glib::BoxedAnyObject::new(Node::Folder(path)));
    }
    store
}

fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let label = gtk::Label::builder()
            .xalign(0.)
            .hexpand(true)
            .single_line_mode(true)
            .margin_top(6)
            .margin_bottom(6)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let expander = gtk::TreeExpander::new();
        expander.set_child(Some(&label));
        item.set_child(Some(&expander));
    });
    factory.connect_bind(|_, item| {
        let expander = item.child().and_downcast::<gtk::TreeExpander>().unwrap();
        let label = expander.child().and_downcast::<gtk::Label>().unwrap();
        let row = item.item().and_downcast::<gtk::TreeListRow>().unwrap();
        let object = row.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let node = object.borrow::<Node>();
        let folder = matches!(*node, Node::Folder(_));
        item.set_activatable(folder);
        item.set_selectable(folder);
        expander.set_list_row(Some(&row));
        match &*node {
            Node::Folder(path) => {
                let display = glib::filename_display_name(path);
                if row.depth() == 0 {
                    label.set_text(&display);
                } else {
                    label.set_text(&glib::filename_display_basename(path));
                }
                label.set_tooltip_text(Some(&display));
            }
            Node::Loading(_) => {
                label.set_text("Loading…");
                label.set_tooltip_text(None);
            }
            Node::Notice(message) => {
                label.set_text(message);
                label.set_tooltip_text(Some(message));
            }
        }
    });
    factory.connect_unbind(|_, item| {
        let expander = item.child().and_downcast::<gtk::TreeExpander>().unwrap();
        expander.set_list_row(None);
    });
    factory
}

fn view(location: &Rc<Location>) -> gtk::ListView {
    let tree = gtk::TreeListModel::new(roots(location), false, false, children);
    tree.connect_items_changed(glib::clone!(
        #[weak]
        location,
        move |model, first, _, added| {
            if added == 1
                && let Some(row) = model.row(first)
            {
                populate(&row, location.directory.shows_hidden());
            }
        }
    ));
    let selection = gtk::SingleSelection::new(Some(tree.clone()));
    let list = gtk::ListView::new(Some(selection.clone()), Some(factory()));
    list.add_css_class("odyssey-tree");
    list.connect_activate(glib::clone!(
        #[weak]
        location,
        move |_, index| {
            if let Some(item) = tree
                .row(index)
                .and_then(|r| r.item())
                .and_downcast::<glib::BoxedAnyObject>()
                && let Node::Folder(path) = &*item.borrow::<Node>()
            {
                location.open(path);
            }
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, mods| {
        if matches!(key, gdk::Key::Left | gdk::Key::Right)
            && (mods & gtk::accelerator_get_default_mod_mask()).is_empty()
            && let Some(row) = selection.selected_item().and_downcast::<gtk::TreeListRow>()
        {
            row.set_expanded(key == gdk::Key::Right);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    list.add_controller(keys);
    list
}

pub(super) fn install(
    sidebar: &gtk::Box,
    places: &gtk::ScrolledWindow,
    location: &Rc<Location>,
    actions: &gio::SimpleActionGroup,
) {
    let toggle = gio::SimpleAction::new_stateful("folder-tree", None, &false.to_variant());
    let widgets = OnceCell::new();
    toggle.connect_change_state(glib::clone!(
        #[weak]
        places,
        #[weak]
        sidebar,
        #[weak]
        location,
        move |toggle, value| {
            let Some(active) = value.and_then(glib::Variant::get::<bool>) else {
                return;
            };
            if toggle.state().as_ref() == value {
                return;
            }
            if active && !sidebar.get_visible() {
                let _ = sidebar.activate_action("win.toggle-places", None);
            }
            toggle.set_state(&active.to_variant());
            let (current, scroll) = widgets.get_or_init(|| {
                let current = gtk::Label::builder()
                    .ellipsize(gtk::pango::EllipsizeMode::Start)
                    .margin_top(10)
                    .margin_bottom(8)
                    .margin_start(10)
                    .margin_end(10)
                    .css_classes(["odyssey-section-label"])
                    .build();
                let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
                sidebar.insert_child_after(&current, Some(&places));
                sidebar.insert_child_after(&scroll, Some(&current));
                location.directory.connect_file_notify(glib::clone!(
                    #[weak]
                    current,
                    move |directory| update_current(&current, directory)
                ));
                (current, scroll)
            });
            places.set_visible(!active);
            scroll.set_visible(active);
            current.set_visible(active);
            if active {
                update_current(current, &location.directory);
                let tree = view(&location);
                scroll.set_child(Some(&tree));
                tree.grab_focus();
            } else {
                scroll.set_child(gtk::Widget::NONE);
            }
        }
    ));
    actions.add_action(&toggle);
    sidebar.connect_visible_notify(move |sidebar| {
        if !sidebar.get_visible() {
            toggle.change_state(&false.to_variant());
        }
    });
}

fn update_current(current: &gtk::Label, directory: &crate::Directory) {
    if current.is_visible()
        && let Some(file) = directory.file()
    {
        let path = file.parse_name();
        current.set_label(&format!("Current folder · {path}"));
        current.set_tooltip_text(Some(&path));
    }
}
