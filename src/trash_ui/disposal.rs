//! Permanent disposal is available only at the root of the desktop Trash.
use super::*;

pub(super) fn install(
    group: &gio::SimpleActionGroup,
    list: &gtk::ListView,
    directory: &Directory,
    actions: &Rc<Actions>,
) {
    for (name, all) in [("empty-trash", true), ("discard-trash", false)] {
        let command = gio::SimpleAction::new(name, None);
        command.connect_activate(glib::clone!(
            #[weak]
            directory,
            #[weak]
            list,
            #[strong]
            actions,
            move |_, _| {
                if !directory
                    .file()
                    .is_some_and(|f| f.has_uri_scheme("trash") && f.parent().is_none())
                {
                    return;
                }
                let selected = if all {
                    None
                } else {
                    let Some((keys, generations)) = list
                        .model()
                        .and_then(|m| directory.selected_trash_keys(&m.selection()))
                    else {
                        return;
                    };
                    Some(keys.zip(generations).collect())
                };
                glib::spawn_future_local(confirm(actions.clone(), selected));
            }
        ));
        group.add_action(&command);
    }
}

async fn confirm(
    actions: Rc<Actions>,
    selected: Option<Vec<(PathBuf, Option<trash::Generation>)>>,
) {
    let all = selected.is_none();
    let items = match selected {
        Some(items) => items,
        None => match gio::spawn_blocking(trash::disposal_snapshot).await {
            Ok(Ok(items)) => items,
            Ok(Err(error)) => {
                actions.submitted(Err(error));
                return;
            }
            Err(_) => {
                actions.submitted(Err(io::Error::other("Could not read the desktop Trash")));
                return;
            }
        },
    };
    let Some(window) = actions.window.upgrade().filter(|w| w.is_visible()) else {
        return;
    };
    let count = items.len();
    let scope = if all {
        "across the desktop Trash"
    } else {
        "in the selection"
    };
    let message = if count == 0 {
        "Trash is empty.".into()
    } else {
        format!(
            "Permanently delete {count} {} {scope}? Contents of folders will also be deleted. This cannot be undone.",
            if count == 1 { "item" } else { "items" }
        )
    };
    let dialog = gtk::MessageDialog::builder()
        .transient_for(&window)
        .destroy_with_parent(true)
        .modal(true)
        .text(if all {
            "Empty Trash"
        } else {
            "Delete from Trash"
        })
        .secondary_text(message)
        .build();
    dialog.add_button(
        if count == 0 { "Close" } else { "Cancel" },
        gtk::ResponseType::Cancel,
    );
    if count > 0 {
        dialog
            .add_button("Delete Permanently", gtk::ResponseType::Accept)
            .add_css_class("destructive-action");
    }
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let answer = dialog.run_future().await;
    dialog.close();
    if count > 0 && answer == gtk::ResponseType::Accept {
        let (keys, generations): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let mut generations = generations.into_iter();
        actions.submitted(actions.jobs.enqueue_operation(
            Operation::DiscardTrash,
            keys,
            move |key, _, _| trash::discard(key, generations.next().flatten()),
        ));
    }
}
