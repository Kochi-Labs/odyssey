use super::scan;
use crate::Directory;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

struct Match {
    group: usize,
    size: u64,
    path: PathBuf,
}

pub(crate) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
    reveal: impl Fn(&Path) + 'static,
) {
    let action = gio::SimpleAction::new("find-duplicates", None);
    let current = Rc::new(glib::WeakRef::<gtk::Window>::new());
    directory.watch_folder(glib::clone!(
        #[weak]
        action,
        #[strong]
        current,
        move |directory| {
            if let Some(dialog) = current.upgrade() {
                dialog.close();
            }
            action.set_enabled(directory.file().is_some_and(|f| f.path().is_some()));
        }
    ));
    let reveal: Rc<dyn Fn(&Path)> = Rc::new(reveal);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        #[weak]
        directory,
        move |_, _| {
            if let Some(dialog) = current.upgrade().filter(|d| d.is_visible()) {
                dialog.present();
            } else if let Some(folder) = directory.file().and_then(|f| f.path()) {
                let dialog = dialog(&window, folder, reveal.clone());
                current.set(Some(&dialog));
                dialog.present();
            }
        }
    ));
    actions.add_action(&action);
}

fn dialog(
    window: &gtk::ApplicationWindow,
    folder: PathBuf,
    reveal: Rc<dyn Fn(&Path)>,
) -> gtk::Window {
    let dialog = gtk::Window::builder()
        .title("Find Identical Files")
        .transient_for(window)
        .destroy_with_parent(true)
        .default_width(580)
        .default_height(440)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    dialog.set_child(Some(&content));
    let root = gtk::Label::builder()
        .label(glib::filename_display_name(&folder))
        .xalign(0.)
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .build();
    content.append(&root);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let recursive = gtk::CheckButton::with_label("Include subfolders");
    let start = gtk::Button::with_label("Scan");
    let cancel = gtk::Button::with_label("Cancel Scan");
    cancel.set_sensitive(false);
    controls.append(&recursive);
    controls.append(&start);
    controls.append(&cancel);
    content.append(&controls);
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        item.set_child(Some(
            &gtk::Label::builder()
                .xalign(0.)
                .margin_top(4)
                .margin_bottom(4)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
        ));
    });
    factory.connect_bind(|_, item| {
        let obj = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let row = obj.borrow::<Match>();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        let path = glib::filename_display_name(&row.path);
        label.set_label(&format!(
            "Group {} · {}\n{}",
            row.group,
            glib::format_size(row.size),
            path
        ));
        label.set_tooltip_text(Some(&path));
    });
    let list = gtk::ListView::new(Some(selection.clone()), Some(factory));
    content.append(
        &gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build(),
    );
    let status = gtk::Label::builder().xalign(0.).wrap(true).build();
    content.append(&status);
    let show = gtk::Button::with_label("Reveal in Folder");
    show.set_sensitive(false);
    content.append(&show);
    selection.connect_selected_notify(glib::clone!(
        #[weak]
        show,
        move |s| {
            show.set_sensitive(s.selected_item().is_some());
        }
    ));
    show.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        selection,
        move |_| {
            if let Some(item) = selection
                .selected_item()
                .and_downcast::<glib::BoxedAnyObject>()
            {
                dialog.close();
                reveal(&item.borrow::<Match>().path);
            }
        }
    ));
    list.connect_activate(move |_, pos| {
        selection.set_selected(pos);
        show.emit_clicked();
    });
    let active = Rc::new(RefCell::new(None::<gio::Cancellable>));
    dialog.connect_hide(glib::clone!(
        #[strong]
        active,
        move |_| {
            if let Some(token) = active.borrow().as_ref() {
                token.cancel();
            }
        }
    ));
    cancel.connect_clicked(glib::clone!(
        #[strong]
        active,
        move |button| {
            if let Some(token) = active.borrow().as_ref() {
                token.cancel();
            }
            button.set_sensitive(false);
        }
    ));
    start.connect_clicked(glib::clone!(
        #[weak]
        recursive,
        #[weak]
        cancel,
        move |start| {
            store.remove_all();
            start.set_sensitive(false);
            recursive.set_sensitive(false);
            cancel.set_sensitive(true);
            status.set_label("Scanning…");
            let token = gio::Cancellable::new();
            active.replace(Some(token.clone()));
            let worker_token = token.clone();
            let folder = folder.clone();
            let subfolders = recursive.is_active();
            let worker = gio::spawn_blocking(move || scan(&folder, subfolders, &worker_token));
            glib::spawn_future_local(glib::clone!(
                #[weak]
                start,
                #[weak]
                cancel,
                #[weak]
                recursive,
                #[strong]
                status,
                #[strong]
                store,
                #[strong]
                active,
                async move {
                    let result = worker.await;
                    let message = if token.is_cancelled() {
                        "Scan cancelled".into()
                    } else {
                        match result {
                            Ok(Ok(report)) => publish(&store, report, &token).await,
                            Ok(Err(err)) => format!("Scan failed: {err}"),
                            Err(_) => "Scan worker failed".into(),
                        }
                    };
                    status.set_label(&message);
                    active.take();
                    start.set_sensitive(true);
                    recursive.set_sensitive(true);
                    cancel.set_sensitive(false);
                }
            ));
        }
    ));
    dialog
}

async fn publish(
    store: &gio::ListStore,
    report: super::Report,
    token: &gio::Cancellable,
) -> String {
    let n = report.groups.len();
    let mut batch = Vec::with_capacity(256);
    for (index, (size, paths)) in report.groups.into_iter().enumerate() {
        for path in paths {
            if token.is_cancelled() {
                store.remove_all();
                return "Scan cancelled".into();
            }
            batch.push(glib::BoxedAnyObject::new(Match {
                group: index + 1,
                size,
                path,
            }));
            if batch.len() == 256 {
                store.extend_from_slice(&batch);
                batch.clear();
                glib::timeout_future(std::time::Duration::from_millis(1)).await;
            }
        }
    }
    store.extend_from_slice(&batch);
    format!(
        "{n} matching groups · {} changed or inaccessible items skipped",
        report.skipped
    )
}
