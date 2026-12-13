//! New Document is local to one file list. Only opening the dialog reads Templates.
use std::{
    cell::OnceCell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gtk::{gdk, gio, glib, prelude::*};

use crate::{Directory, context_menu::FileMenu, edit, job_copy::CopyBatch};

fn templates(root: &Path, home: &Path) -> Vec<PathBuf> {
    // XDG disables a special directory by pointing it at home.
    let Ok(resolved) = root.canonicalize() else {
        return Vec::new();
    };
    if !root.is_absolute()
        || resolved.parent().is_none()
        || home
            .canonicalize()
            .is_ok_and(|home| home.starts_with(&resolved))
    {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() {
                files.push(entry.path());
            } else if kind.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    files.sort_unstable();
    files
}

fn create(folder: &Path, name: &str, template: Option<&Path>) -> io::Result<()> {
    if !edit::valid_name(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let target = folder.join(name);
    match template {
        Some(source) => CopyBatch::copy_as(source, &target),
        None => fs::File::create_new(target).map(drop),
    }
}

async fn prompt(window: &gtk::Window, folder: &Path) -> Option<PathBuf> {
    let dialog = gtk::Dialog::builder()
        .title("New Document")
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let accept = dialog.add_button("Create", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(8);
    for margin in ["margin-top", "margin-start", "margin-end", "margin-bottom"] {
        content.set_property(margin, 16);
    }

    let options = gtk::StringList::new(&["Empty File"]);
    let choice = gtk::DropDown::new(Some(options.clone()), None::<gtk::Expression>);
    let entry = gtk::Entry::builder()
        .width_chars(38)
        .activates_default(true)
        .text("Untitled")
        .build();
    let message = gtk::Label::builder()
        .xalign(0.)
        .max_width_chars(48)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .visible(false)
        .build();
    for (label, widget) in [
        ("Start _from", choice.upcast_ref::<gtk::Widget>()),
        ("File _name", entry.upcast_ref::<gtk::Widget>()),
    ] {
        let label = gtk::Label::with_mnemonic(label);
        label.set_xalign(0.);
        label.set_mnemonic_widget(Some(widget));
        content.append(&label);
        content.append(widget);
    }
    content.append(&message);

    // Empty File remains usable while an unavailable or slow Templates
    // folder is being read. Keep raw paths separate from display names.
    let files = Rc::new(OnceCell::new());
    glib::spawn_future_local(glib::clone!(
        #[strong]
        files,
        async move {
            let (root, paths) = gio::spawn_blocking(|| {
                let home = glib::home_dir();
                let root = glib::user_special_dir(glib::UserDirectory::Templates)
                    .unwrap_or_else(|| home.join("Templates"));
                let paths = templates(&root, &home);
                (root, paths)
            })
            .await
            .expect("template enumeration worker panicked");
            let names: Vec<_> = files
                .get_or_init(|| paths)
                .iter()
                .map(|path| glib::filename_display_name(path.strip_prefix(&root).unwrap()))
                .collect();
            options.splice(1, 0, &names.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        }
    ));
    choice.connect_selected_notify(glib::clone!(
        #[weak]
        entry,
        #[strong]
        files,
        move |choice| {
            let source = choice
                .selected()
                .checked_sub(1)
                .and_then(|index| files.get()?.get(index as usize));
            if let Some(path) = source {
                entry.set_text(&glib::filename_display_basename(path));
            } else {
                entry.set_text("Untitled");
            }
            entry.grab_focus();
            entry.select_region(0, -1);
        }
    ));
    entry.connect_changed(glib::clone!(
        #[strong]
        message,
        move |entry| {
            let valid = edit::valid_name(&entry.text());
            accept.set_sensitive(valid);
            message.set_visible(!valid);
            if !valid {
                message.set_label("Enter a filename without a slash, other than . or ..");
            }
        }
    ));
    entry.grab_focus();
    entry.select_region(0, -1);
    loop {
        if dialog.run_future().await != gtk::ResponseType::Accept {
            dialog.close();
            return None;
        }
        let name = entry.text();
        if !edit::valid_name(&name) {
            continue;
        }
        let template = choice
            .selected()
            .checked_sub(1)
            .and_then(|index| files.get()?.get(index as usize))
            .cloned();
        dialog.set_sensitive(false);
        dialog.set_deletable(false);
        let parent = folder.to_owned();
        let filename = name.to_string();
        let result = gio::spawn_blocking(move || create(&parent, &filename, template.as_deref()))
            .await
            .expect("new document worker panicked");
        if result.is_ok() || !dialog.is_visible() {
            dialog.close();
            return result.ok().map(|_| PathBuf::from(name.as_str()));
        }
        let error = result.unwrap_err();
        dialog.set_sensitive(true);
        dialog.set_deletable(true);
        message.set_label(&match error.kind() {
            io::ErrorKind::AlreadyExists => format!("{name} already exists. Choose another name."),
            _ => format!("Could not create {name}: {error}"),
        });
        message.set_visible(true);
        entry.grab_focus();
    }
}

pub(super) fn install(
    list: &gtk::Widget,
    directory: &Directory,
    hidden: &gtk::ToggleButton,
    rows: &Rc<FileMenu>,
) {
    let actions = gio::SimpleActionGroup::new();
    let action = gio::SimpleAction::new("new", None);
    action.connect_activate(glib::clone!(
        #[weak]
        list,
        #[weak]
        directory,
        #[weak]
        hidden,
        #[strong]
        rows,
        move |_, _| {
            let Some(window) = list.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let Some(folder) = directory.local_path() else {
                crate::network::edit::prompt(
                    &window,
                    &directory,
                    &list,
                    &hidden,
                    &rows,
                    crate::network::edit::Edit::Document,
                );
                return;
            };
            let rows = rows.clone();
            glib::spawn_future_local(async move {
                if let Some(name) = prompt(&window, &folder).await
                    && directory.local_path().as_ref() == Some(&folder)
                {
                    directory.refresh_if_unmonitored();
                    edit::reveal(&directory, &list, &hidden, &rows, name);
                }
            });
        }
    ));
    actions.add_action(&action);
    crate::network::bind(directory, &actions);
    list.insert_action_group("document", Some(&actions));
    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Managed);
    keys.add_shortcut(gtk::Shortcut::new(
        Some(gtk::KeyvalTrigger::new(
            gdk::Key::n,
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK,
        )),
        Some(gtk::NamedAction::new("document.new")),
    ));
    list.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn empty_and_nested_templates_preserve_bytes_and_never_overwrite() {
        let home = glib::mkdtemp(std::env::temp_dir().join("odyssey-doc-XXXXXX")).unwrap();
        let root = home.join("Templates");
        fs::create_dir(&root).unwrap();
        assert!(templates(&root, &home).is_empty());
        create(&home, "Empty notes", None).unwrap();
        assert_eq!(fs::metadata(home.join("Empty notes")).unwrap().len(), 0);

        let nested = root.join("Work files");
        fs::create_dir(&nested).unwrap();
        let file = nested.join("Report template.odt");
        let bytes = [0, 255, 28, 17];
        fs::write(&file, bytes).unwrap();
        fs::write(root.join(".hidden"), b"ignored").unwrap();
        symlink(&root, nested.join("loop")).unwrap();
        assert_eq!(templates(&root, &home), std::slice::from_ref(&file));
        assert!(templates(&home, &home).is_empty());

        create(&home, "New report.odt", Some(&file)).unwrap();
        fs::write(&file, b"edited").unwrap();
        for template in [None, Some(file.as_path())] {
            for invalid in ["", ".", "..", "a/b"] {
                assert_eq!(
                    create(&home, invalid, template).unwrap_err().kind(),
                    io::ErrorKind::InvalidInput
                );
            }
            assert_eq!(
                create(&home, "New report.odt", template)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(home.join("New report.odt")).unwrap(), bytes);
        }
        // SAFETY: geteuid has no arguments. Root bypasses file permissions.
        if unsafe { libc::geteuid() } != 0 {
            fs::set_permissions(&home, fs::Permissions::from_mode(0o555)).unwrap();
            assert_eq!(
                create(&home, "denied", None).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::remove_dir_all(home).unwrap();
    }
}
