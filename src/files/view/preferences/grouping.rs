//! Grouping is a per-folder choice independent of an explicit mode/zoom save.
use super::*;
use crate::directory::GroupBy;

fn path(key: String) -> PathBuf {
    config().join("groups").join(key)
}

pub(super) fn install(
    view: &Rc<View>,
    directory: &crate::Directory,
    app: &gtk::Application,
    actions: &impl IsA<gio::ActionMap>,
) {
    let menu = gio::Menu::new();
    for (_, key, label) in GroupBy::CHOICES {
        menu.append(Some(label), Some(&format!("win.group-by::{key}")));
    }
    view.menu.append_submenu(Some("Group By"), &menu);
    let action = gio::SimpleAction::new_stateful(
        "group-by",
        Some(glib::VariantTy::STRING),
        &"none".to_variant(),
    );
    let revision = Rc::new(Cell::new(0u64));
    directory.watch_folder(glib::clone!(
        #[weak]
        action,
        #[strong]
        revision,
        move |directory| {
            let request = revision.get() + 1;
            revision.set(request);
            action.set_state(&"none".to_variant());
            let Some(key) = directory.file().as_ref().and_then(folder_key) else {
                return;
            };
            let directory = directory.downgrade();
            let revision = revision.clone();
            enqueue(async move {
                if revision.get() != request || directory.upgrade().is_none() {
                    return;
                }
                let value = gio::spawn_blocking(move || read_setting(&path(key)))
                    .await
                    .expect("group preference worker panicked");
                if revision.get() == request
                    && let Some(directory) = directory.upgrade()
                    && let Some(value) = value.as_deref().and_then(|s| s.trim().strip_prefix("v1 "))
                    && let Some(choice) = GroupBy::parse(value)
                {
                    action.set_state(&value.to_variant());
                    directory.group_by(choice);
                }
            });
        }
    ));
    action.connect_activate(glib::clone!(
        #[weak]
        view,
        #[weak]
        app,
        #[weak]
        directory,
        move |action, target| {
            let Some(value) = target.and_then(|v| v.str()) else {
                return;
            };
            let Some(choice) = GroupBy::parse(value) else {
                return;
            };
            revision.set(revision.get() + 1);
            action.set_state(&value.to_variant());
            directory.group_by(choice);
            let Some(key) = directory.file().as_ref().and_then(folder_key) else {
                return;
            };
            let hold = app.hold();
            let view = Rc::downgrade(&view);
            let line = format!("v1 {value}");
            enqueue(async move {
                let result = gio::spawn_blocking(move || {
                    if choice == GroupBy::None {
                        match fs::remove_file(path(key)) {
                            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                            result => result,
                        }
                    } else {
                        write_setting(&path(key), &line)
                    }
                })
                .await
                .expect("group preference worker panicked");
                if let Err(error) = result
                    && let Some(view) = view.upgrade()
                {
                    report(&view, error);
                }
                drop(hold);
            });
        }
    ));
    actions.add_action(&action);
}
