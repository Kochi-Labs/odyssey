//! Name edits stay within the current folder.
mod bulk;

use std::{
    cell::RefCell,
    io,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};

use crate::style::dialog as review;
use crate::{Directory, context_menu::FileMenu, job_copy::CopyBatch, jobs::Jobs, undo::Batch};

pub(super) fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

fn result_name(original: &Path, text: &str, extension_only: bool) -> Option<PathBuf> {
    if !valid_name(text) {
        return None;
    }
    let name = if extension_only {
        original.with_extension(text.strip_prefix('.').unwrap_or(text))
    } else {
        PathBuf::from(text)
    };
    (name != original && name.file_name().is_some()).then_some(name)
}

fn apply(folder: &Path, original: &Path, name: &Path, copy: bool) -> io::Result<Batch> {
    if original.as_os_str().is_empty() {
        return Batch::create_folder(folder, name);
    }
    let target = folder.join(name);
    if copy {
        CopyBatch::copy_as(&folder.join(original), &target)?;
    } else {
        return Batch::rename(folder.join(original), target);
    }
    Ok(Batch::default())
}

// Observe the published snapshot instead of inserting a provisional row. The
// monitor can finish before the worker callback, and hidden edits need not
// emit items-changed, so check immediately and on each new status.
pub(super) fn reveal(
    directory: &Directory,
    list: &impl IsA<gtk::Widget>,
    hidden: &gtk::ToggleButton,
    rows: &Rc<FileMenu>,
    name: PathBuf,
) {
    let rows = rows.clone();
    reveal_with_focus(
        directory,
        list.as_ref(),
        hidden,
        name,
        None,
        move |list, pos| {
            rows.focus_position(list, pos);
        },
    );
}

pub(super) fn reveal_with_focus<W: IsA<gtk::Widget>>(
    directory: &Directory,
    list: &W,
    hidden: &gtk::ToggleButton,
    name: PathBuf,
    missing: Option<&'static str>,
    focus: impl FnOnce(&W, u32) + 'static,
) {
    let folder = directory.file();
    let (tx, mut updates) = mpsc::channel(1);
    let tx = RefCell::new(tx);
    let handler = directory.connect_status_notify(move |_| {
        let _ = tx.borrow_mut().try_send(());
    });
    let directory = directory.downgrade();
    let list = list.downgrade();
    let hidden = hidden.downgrade();
    glib::spawn_future_local(async move {
        let _ = glib::future_with_timeout(Duration::from_secs(10), async {
            crate::files::View::wait_for_preferences().await;
            loop {
                if let (Some(dir), Some(list), Some(hidden)) =
                    (directory.upgrade(), list.upgrade(), hidden.upgrade())
                {
                    if dir.file() != folder || dir.has_error() {
                        break;
                    }
                    if dir.ready_for_reveal() {
                        if let Some((is_hidden, mut position)) = dir.find_child(&name) {
                            if is_hidden && !hidden.is_active() {
                                hidden.set_active(true);
                                position = dir.find_child(&name).and_then(|(_, pos)| pos);
                            }
                            if position.is_none() && dir.is_filtered() {
                                dir.set_filter_text("");
                                position = dir.find_child(&name).and_then(|(_, pos)| pos);
                            }
                            if let Some(pos) = position {
                                dir.selection_model().select_item(pos, true);
                                focus(&list, pos);
                            }
                            break;
                        }
                        // New edits wait for a monitor event. A freshly opened
                        // parent already answers an explicit reveal request.
                        if let Some(message) = missing {
                            dir.set_status_text(message);
                            break;
                        }
                    }
                } else {
                    break;
                }
                if updates.next().await.is_none() {
                    break;
                }
            }
        })
        .await;
        if let Some(directory) = directory.upgrade() {
            directory.disconnect(handler);
        }
    });
}

async fn edit_name(
    window: &gtk::ApplicationWindow,
    folder: &Path,
    original: &Path,
    regular: bool,
    jobs: &Jobs,
) -> Option<PathBuf> {
    let creating = original.as_os_str().is_empty();
    let dialog = gtk::Dialog::builder()
        .title(if creating { "New Folder" } else { "Rename" })
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    let content = review::body(&dialog, 448);
    review::button(&dialog, "Cancel", gtk::ResponseType::Cancel);
    let copy = review::button(&dialog, "Save a copy", gtk::ResponseType::Apply);
    copy.set_visible(regular);
    let accept = review::button(
        &dialog,
        if creating {
            "Create"
        } else if regular {
            "Rename original"
        } else {
            "Rename"
        },
        gtk::ResponseType::Accept,
    );
    dialog.set_default_response(gtk::ResponseType::Accept);
    accept.add_css_class("suggested-action");
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon = gtk::Image::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .pixel_size(36)
        .build();
    if creating {
        icon.set_paintable(Some(&crate::finder_icons::folder_paintable()));
    } else if !regular {
        icon.set_icon_name(Some("edit-rename-symbolic"));
    } else {
        let (mime, _) = gio::content_type_guess(Some(original), None);
        if let Some(paper) = crate::finder_icons::document(&mime) {
            icon.set_paintable(Some(&paper));
        } else {
            icon.set_from_gicon(&gio::content_type_get_icon(&mime));
        }
    }
    heading.append(&icon);
    let title = gtk::Label::new(dialog.title().as_deref());
    title.add_css_class("title-3");
    heading.append(&title);
    content.append(&heading);
    let prompt = if creating { "Folder name" } else { "New name" };
    let entry = gtk::Entry::builder()
        .activates_default(true)
        .placeholder_text(prompt)
        .build();
    crate::accessibility::set_label(entry.upcast_ref(), prompt);
    let suffix = gtk::CheckButton::with_mnemonic("Change only the _extension");
    review::wrap_check(&suffix);
    suffix.set_visible(regular);
    let preview = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(48)
        .build();
    let warning = gtk::Label::builder()
        .label("Changing the extension may change the app that opens the file. The contents stay the same. For a different image format, use Convert Image.")
        .xalign(0.)
        .max_width_chars(48)
        .wrap(true)
        .build();
    content.append(&entry);
    content.append(&suffix);
    content.append(&preview);
    content.append(&warning);

    let original_name = glib::filename_display_name(original);
    entry.set_text(&original_name);
    suffix.connect_toggled(glib::clone!(
        #[weak]
        entry,
        #[strong]
        original_name,
        move |suffix| {
            let text = if suffix.is_active() {
                Path::new(original_name.as_str())
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
            } else {
                original_name.as_str()
            };
            entry.set_text(text);
            entry.grab_focus();
            entry.select_region(0, -1);
        }
    ));
    let update = glib::clone!(
        #[strong(rename_to = original)]
        original.to_owned(),
        #[strong]
        original_name,
        #[strong]
        preview,
        #[strong]
        suffix,
        move |entry: &gtk::Entry| {
            let text = entry.text();
            let name = result_name(&original, &text, suffix.is_active());
            let valid = name.is_some() && (suffix.is_active() || text != original_name);
            accept.set_sensitive(valid);
            copy.set_sensitive(valid);
            warning.set_visible(
                regular
                    && name
                        .as_ref()
                        .is_some_and(|n| n.extension() != original.extension()),
            );
            preview.set_visible(
                (!valid && !text.is_empty() && text != original_name) || suffix.is_active(),
            );
            if !valid {
                preview.set_label(if text.is_empty() || text == original_name {
                    "Enter a new name."
                } else {
                    "Choose a different name without a slash, other than . or .."
                });
            } else if let Some(name) = name {
                preview.set_label(&format!("New name: {}", glib::filename_display_name(name)));
            }
        }
    );
    update(&entry);
    entry.connect_changed(update);
    entry.grab_focus();
    let end = if regular {
        Path::new(original_name.as_str())
            .file_stem()
            .and_then(|s| s.to_str())
            .map_or(-1, |s| s.chars().count() as i32)
    } else {
        -1
    };
    entry.select_region(0, end);
    loop {
        let response = dialog.run_future().await;
        if !matches!(
            response,
            gtk::ResponseType::Accept | gtk::ResponseType::Apply
        ) {
            dialog.close();
            return None;
        }
        let Some(name) = result_name(original, &entry.text(), suffix.is_active()) else {
            continue;
        };
        let save_copy = response == gtk::ResponseType::Apply;
        dialog.set_sensitive(false);
        dialog.set_deletable(false);
        let dir = folder.to_owned();
        let source = original.to_owned();
        let target = name.clone();
        let result = gio::spawn_blocking(move || apply(&dir, &source, &target, save_copy))
            .await
            .expect("name edit worker panicked");
        let error = match result {
            Ok(batch) => {
                dialog.close();
                remember_edit(window.upcast_ref(), jobs, batch, creating);
                return Some(name);
            }
            Err(_) if !dialog.is_visible() => return None,
            Err(error) => error,
        };
        dialog.set_sensitive(true);
        dialog.set_deletable(true);
        preview.set_visible(true);
        preview.set_label(&if error.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "{} already exists. Choose another name.",
                glib::filename_display_name(&name)
            )
        } else {
            format!("Could not save the name: {error}")
        });
        crate::accessibility::describe(entry.upcast_ref(), &preview);
        entry.grab_focus();
    }
}

fn remember_edit(parent: &gtk::Window, jobs: &Jobs, batch: Batch, creating: bool) {
    if creating && batch.len() == 0 && batch.omitted() != 0 {
        if parent.is_visible() {
            let notice = gtk::MessageDialog::builder()
                .transient_for(parent)
                .destroy_with_parent(true)
                .modal(true)
                .text("Folder created without Undo support")
                .secondary_text("Odyssey could not safely record this folder. Ctrl+Z still refers to an earlier action, if available.")
                .buttons(gtk::ButtonsType::Close)
                .build();
            notice.connect_response(|notice, _| notice.close());
            notice.present();
        }
    } else {
        jobs.remember(batch);
    }
}

pub(super) fn install(
    window: &gtk::ApplicationWindow,
    actions: &gio::SimpleActionGroup,
    list: &gtk::ListView,
    directory: &Directory,
    hidden: &gtk::ToggleButton,
    rows: &Rc<FileMenu>,
    jobs: &Jobs,
) {
    for (name, accel, rename) in [
        ("new-folder", "<Control><Shift>n", false),
        ("rename", "F2", true),
    ] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            list,
            #[weak]
            directory,
            #[weak]
            hidden,
            #[strong]
            rows,
            #[strong]
            jobs,
            move |_, _| {
                let Some(folder) = directory.local_path() else {
                    use crate::network::edit::{Edit, prompt};
                    prompt(
                        window.upcast_ref(),
                        &directory,
                        &list,
                        &hidden,
                        &rows,
                        if rename { Edit::Rename } else { Edit::Folder },
                    );
                    return;
                };
                let (original, regular) = if rename {
                    let selected = directory.selection_model().selection();
                    if selected.size() > 1 {
                        if let Some(paths) = directory.selected_paths(&selected) {
                            glib::spawn_future_local(bulk::show(
                                window,
                                directory,
                                paths,
                                jobs.clone(),
                            ));
                        }
                        return;
                    }
                    if selected.is_empty() {
                        return;
                    }
                    let pos = selected.minimum();
                    let Some(name) = directory.file_at(pos).and_then(|f| f.basename()) else {
                        return;
                    };
                    (name, directory.is_regular_file_at(pos))
                } else {
                    (PathBuf::new(), false)
                };
                let rows = rows.clone();
                let jobs = jobs.clone();
                glib::spawn_future_local(async move {
                    if let Some(name) = edit_name(&window, &folder, &original, regular, &jobs).await
                        && directory.local_path().as_ref() == Some(&folder)
                    {
                        directory.refresh_if_unmonitored();
                        reveal(&directory, &list, &hidden, &rows, name);
                    }
                });
            }
        ));
        actions.add_action(&action);
        window
            .application()
            .unwrap()
            .set_accels_for_action(&format!("win.{name}"), &[accel]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn new_folder_fallback_notifies_without_replacing_older_history() {
        use crate::tests::{in_private_trash_session, wait_for};
        in_private_trash_session(
            "edit::tests::new_folder_fallback_notifies_without_replacing_older_history",
            |home| {
                gtk::init().unwrap();
                let parent = gtk::Window::new();
                parent.present();
                wait_for(|| parent.is_mapped());
                let jobs = Jobs::default();
                let old = home.join("old");
                fs::write(&old, "item").unwrap();
                jobs.remember(Batch::rename(old, home.join("new")).unwrap());
                let mut omitted = Batch::default();
                omitted.omit();
                remember_edit(&parent, &jobs, omitted, true);
                let notice = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                        .find(|d| d.is_visible() && d.transient_for().as_ref() == Some(&parent))
                };
                wait_for(|| notice().is_some());
                let notice = notice().unwrap();
                assert_eq!(
                    notice.text().as_deref(),
                    Some("Folder created without Undo support")
                );
                assert_eq!(jobs.latest_undo().unwrap().title(), "Undo Rename");
                notice.response(gtk::ResponseType::Close);
                parent.close();
            },
        );
    }

    #[test]
    fn new_folder_preserves_mode_and_never_overwrites_or_leaks_staging() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let reference = folder.join("reference");
        fs::create_dir(&reference).unwrap();
        let create = |name: &str| apply(folder, Path::new(""), Path::new(name), false);
        let name = "Résumé 1";
        let batch = create(name).unwrap();
        assert_eq!(batch.title(), "Undo New Folder");
        let path = folder.join(name);
        assert_eq!(
            path.metadata().unwrap().mode(),
            reference.metadata().unwrap().mode()
        );
        fs::write(path.join("existing"), b"retain").unwrap();
        assert_eq!(
            create(name).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(path.join("existing")).unwrap(), b"retain");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
        for invalid in ["", ".", "..", "one/two", "../other"] {
            assert!(create(invalid).is_err());
        }
    }

    #[test]
    fn suffix_keeps_the_stem_and_rejects_invalid_components() {
        let source = Path::new("résumé.1.txt");
        for invalid in ["", ".", "..", "/", "foo/bar", "a\0b"] {
            for extension in [false, true] {
                assert!(result_name(source, invalid, extension).is_none());
            }
        }
        for suffix in ["md", ".md"] {
            assert_eq!(
                result_name(source, suffix, true).unwrap(),
                Path::new("résumé.1.md")
            );
        }
        assert!(result_name(source, "txt", true).is_none());
    }

    #[test]
    fn edits_refuse_collisions_and_read_only_sources_and_preserve_bytes() {
        let dir = glib::mkdtemp(std::env::temp_dir().join("odyssey-edits-XXXXXX")).unwrap();
        let source = Path::new("notes.txt");
        let target = Path::new("notes.md");
        let bytes = [8, 0, 255];
        fs::write(dir.join(source), bytes).unwrap();
        fs::write(dir.join(target), b"keep").unwrap();
        for copy in [false, true] {
            assert_eq!(
                apply(&dir, source, target, copy).unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(dir.join(source)).unwrap(), bytes);
            assert_eq!(fs::read(dir.join(target)).unwrap(), b"keep");
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        // SAFETY: geteuid takes no arguments. Root bypasses directory permissions.
        if unsafe { libc::geteuid() } != 0 {
            for old in [source, Path::new("")] {
                assert_eq!(
                    apply(&dir, old, Path::new("new"), false)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::PermissionDenied
                );
            }
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(dir.join(target)).unwrap();
        apply(&dir, source, target, true).unwrap();
        apply(&dir, source, Path::new("new.txt"), false).unwrap();
        assert_eq!(fs::read(dir.join(target)).unwrap(), bytes);
        assert_eq!(fs::read(dir.join("new.txt")).unwrap(), bytes);
        assert!(!dir.join(source).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
