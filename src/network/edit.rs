//! Remote edits are explicit single requests. A failed reply can arrive
//! after the server committed, so refresh on both success and failure.
use super::{copy, refresh, selection, writable};
use crate::{Directory, context_menu::FileMenu};
use gtk::{gio, glib, prelude::*};
use std::{path::PathBuf, rc::Rc};

#[derive(Clone, Copy)]
pub(crate) enum Edit {
    Folder,
    Document,
    Rename,
}

fn unchanged(
    file: &gio::File,
    expected: &str,
    cancel: &gio::Cancellable,
) -> Result<gio::FileInfo, glib::Error> {
    let info = copy::info(file, cancel)?;
    if copy::revision(&info).as_deref() != Some(expected) {
        return Err(copy::error("The selected item changed."));
    }
    Ok(info)
}

fn editable(meta: &gio::FileInfo) -> bool {
    matches!(
        meta.file_type(),
        gio::FileType::Directory | gio::FileType::Regular
    ) && !meta.boolean("standard::is-symlink")
}

pub(super) fn may_rename(meta: &gio::FileInfo) -> bool {
    editable(meta)
        && (!meta.has_attribute("access::can-rename") || meta.boolean("access::can-rename"))
}

fn submit(
    kind: Edit,
    source: Option<(gio::File, String)>,
    target: &gio::File,
) -> Result<PathBuf, &'static str> {
    let cancel = gio::Cancellable::new();
    let result = match kind {
        Edit::Rename => {
            let (file, version) = source.ok_or("No verified rename source.")?;
            if !unchanged(&file, &version, &cancel).is_ok_and(|meta| may_rename(&meta)) {
                return Err(
                    "The item changed or rename access could not be verified. Nothing was renamed.",
                );
            }
            copy::publish(&file, target)
        }
        Edit::Folder => target.make_directory(Some(&cancel)),
        Edit::Document => target
            .create(gio::FileCreateFlags::NONE, Some(&cancel))
            .and_then(|stream| stream.close(Some(&cancel))),
    };
    reconcile(result, target, &cancel)
}

// A lost close or rename reply is ambiguous. Look up the final name once,
// without replaying the request or claiming that an existing item is ours.
fn reconcile(
    result: Result<(), glib::Error>,
    target: &gio::File,
    cancel: &gio::Cancellable,
) -> Result<PathBuf, &'static str> {
    if let Err(e) = &result {
        if e.matches(gio::IOErrorEnum::Exists) {
            return Err("That name is in use. Nothing was replaced.");
        }
        if e.matches(gio::IOErrorEnum::PermissionDenied) || e.matches(gio::IOErrorEnum::ReadOnly) {
            return Err("The server denied the edit. Check the folder and write permissions.");
        }
        if e.matches(gio::IOErrorEnum::InvalidFilename) {
            return Err("The server does not allow that name.");
        }
    }
    match copy::info(target, cancel) {
        Ok(meta) if result.is_ok() && editable(&meta) => Ok(meta.name()),
        Ok(_) => {
            Err("An item now exists at that name. Check the refreshed folder before retrying.")
        }
        Err(_) => {
            Err("Could not confirm the edit. Reconnect and check the folder before retrying.")
        }
    }
}

pub(crate) fn prompt(
    window: &gtk::Window,
    directory: &Directory,
    list: &impl IsA<gtk::Widget>,
    hidden: &gtk::ToggleButton,
    rows: &Rc<FileMenu>,
    kind: Edit,
) {
    if !writable(directory) {
        return;
    }
    let Some(folder) = directory.file() else {
        return;
    };
    let rename = matches!(kind, Edit::Rename);
    let source = if rename {
        let Some(files) = selection(directory) else {
            return;
        };
        if files.len() != 1 {
            return;
        }
        Some(files[0].clone())
    } else {
        None
    };
    let title = match kind {
        Edit::Folder => "New Folder",
        Edit::Document => "New Document",
        Edit::Rename => "Rename",
    };
    let list = list.as_ref().downgrade();
    let directory = directory.downgrade();
    let rows = rows.clone();
    let hidden = hidden.downgrade();
    let dialog = gtk::MessageDialog::builder()
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .text(title)
        .secondary_text(folder.uri())
        .build();
    let entry = gtk::Entry::builder()
        .activates_default(true)
        .placeholder_text("Name")
        .build();
    let original = source.as_ref().and_then(|f| f.basename());
    if let Some(name) = original.as_ref().and_then(|name| name.to_str()) {
        entry.set_text(name);
    }
    dialog.content_area().append(&entry);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let ok = dialog.add_button(
        if rename { "Rename" } else { "Create" },
        gtk::ResponseType::Accept,
    );
    dialog.set_default_response(gtk::ResponseType::Accept);
    let valid = move |name: &str| {
        crate::edit::valid_name(name) && original.as_deref() != Some(std::path::Path::new(name))
    };
    ok.set_sensitive(valid(&entry.text()));
    entry.connect_changed({
        let valid = valid.clone();
        move |e| ok.set_sensitive(valid(&e.text()))
    });
    glib::spawn_future_local(async move {
        let version = if let Some(file) = &source {
            let result = file
                .query_info_future(
                    copy::ATTRS,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await;
            let Some(ver) = result
                .ok()
                .filter(may_rename)
                .and_then(|m| copy::revision(&m))
            else {
                if let Some(dir) = directory.upgrade() {
                    dir.set_status_text("Cannot verify rename access or the file version.");
                }
                return;
            };
            Some(ver)
        } else {
            None
        };
        let current = |dir: &Directory| {
            writable(dir)
                && dir.file().is_some_and(|f| f.equal(&folder))
                && source.as_ref().is_none_or(|file| {
                    selection(dir).is_some_and(|files| files.len() == 1 && files[0].equal(file))
                })
        };
        if dialog.transient_for().is_none() || !directory.upgrade().as_ref().is_some_and(current) {
            return;
        }
        entry.grab_focus();
        let answer = dialog.run_future().await;
        dialog.close();
        let name = entry.text();
        if answer != gtk::ResponseType::Accept || !valid(&name) {
            return;
        }
        let Some(dir) = directory.upgrade() else {
            return;
        };
        if !current(&dir) {
            return;
        }
        let target = folder.child(name.as_str());
        let _busy = super::Editing::start(&folder);
        let _hold = gio::Application::default().map(|app| app.hold());
        let result = gio::spawn_blocking(move || submit(kind, source.zip(version), &target)).await;
        refresh(&folder);
        if dir.file().is_some_and(|f| f.equal(&folder)) {
            match result {
                Ok(Ok(name)) => {
                    if let (Some(list), Some(hidden)) = (list.upgrade(), hidden.upgrade()) {
                        let active = hidden.downgrade();
                        crate::edit::reveal_with_focus(
                            &dir,
                            &list,
                            &hidden,
                            name,
                            None,
                            move |list, pos| {
                                if list.is_mapped()
                                    && active.upgrade().is_some_and(|button| button.is_mapped())
                                {
                                    rows.focus_position(list, pos);
                                }
                            },
                        );
                    }
                }
                Ok(Err(message)) => dir.set_status_text(message),
                Err(_) => dir.set_status_text("Edit interrupted. Check the refreshed folder."),
            }
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Removal {
    Trash,
    Permanent,
}

impl Removal {
    fn allowed(self, meta: &gio::FileInfo) -> bool {
        let key = match self {
            Self::Trash => "access::can-trash",
            Self::Permanent => "access::can-delete",
        };
        meta.has_attribute(key) && meta.boolean(key)
    }

    fn submit(self, file: &gio::File, cancel: &gio::Cancellable) -> Result<(), glib::Error> {
        match self {
            Self::Trash => file.trash(Some(cancel)),
            Self::Permanent => file.delete(Some(cancel)),
        }
    }
}

struct RemovalPlan {
    items: Vec<(gio::File, String)>,
    trash: bool,
    permanent: bool,
}

impl RemovalPlan {
    fn inspect(
        files: Vec<gio::File>,
        mut info: impl FnMut(&gio::File) -> Option<gio::FileInfo>,
    ) -> Option<Self> {
        let mut plan = Self {
            items: Vec::with_capacity(files.len()),
            trash: true,
            permanent: true,
        };
        for file in files {
            let meta = info(&file)?;
            if !editable(&meta) || !copy::identifiable(&meta) {
                return None;
            }
            plan.trash &= Removal::Trash.allowed(&meta);
            plan.permanent &= Removal::Permanent.allowed(&meta);
            if !plan.trash && !plan.permanent {
                return None;
            }
            plan.items.push((file, copy::revision(&meta)?));
        }
        (!plan.items.is_empty()).then_some(plan)
    }

    fn current(&self, dir: &Directory, folder: &gio::File) -> bool {
        if !writable(dir) || !dir.file().is_some_and(|f| f.equal(folder)) {
            return false;
        }
        let selected = dir.selection_model().selection();
        selected.size() == self.items.len() as u64
            && gtk::BitsetIter::init_first(&selected).is_some_and(|(iter, first)| {
                std::iter::once(first)
                    .chain(iter)
                    .zip(&self.items)
                    .all(|(pos, (file, _))| {
                        !dir.is_symlink_at(pos)
                            && dir.may_open(pos)
                            && dir.file_at(pos).is_some_and(|f| f.equal(file))
                    })
            })
    }

    async fn confirm(&self, window: &gtk::Window, folder: &gio::File) -> Option<Removal> {
        let count = self.items.len();
        let noun = if count == 1 { "item" } else { "items" };
        let mut details = folder.uri().to_string();
        for (file, _) in self.items.iter().take(3) {
            details.push('\n');
            details.push_str(&file.uri());
        }
        if count > 3 {
            details.push_str(&format!("\n… and {} more", count - 3));
        }
        if self.trash {
            // GFile::trash returns no remote key for a safe restore or Undo.
            // Local trash:/// belongs to a different namespace.
            let dialog = gtk::MessageDialog::builder()
                .transient_for(window)
                .destroy_with_parent(true)
                .modal(true)
                .text(format!("Move {count} {noun} to Server Trash?"))
                .secondary_text(format!("{details}\nRecover from this account’s Trash on the server. Odyssey cannot undo this move."))
                .build();
            dialog.add_button("Cancel", gtk::ResponseType::Cancel);
            if self.permanent {
                dialog.add_button("Delete Permanently…", gtk::ResponseType::Accept);
            }
            dialog.add_button("Move to Server Trash", gtk::ResponseType::Apply);
            dialog.set_default_response(gtk::ResponseType::Cancel);
            let answer = dialog.run_future().await;
            dialog.close();
            match answer {
                gtk::ResponseType::Apply => return Some(Removal::Trash),
                gtk::ResponseType::Accept if self.permanent => (),
                _ => return None,
            }
        }
        if !self.permanent || !window.is_visible() {
            return None;
        }
        let dialog = gtk::MessageDialog::builder()
            .transient_for(window)
            .destroy_with_parent(true)
            .modal(true)
            .text(format!("Permanently delete {count} {noun} from the share?"))
            .secondary_text(format!(
                "{details}\nThis bypasses Trash and cannot be undone."
            ))
            .build();
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        dialog
            .add_button("Delete Permanently", gtk::ResponseType::Accept)
            .add_css_class("destructive-action");
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let answer = dialog.run_future().await;
        dialog.close();
        (answer == gtk::ResponseType::Accept).then_some(Removal::Permanent)
    }

    fn execute(
        self,
        action: Removal,
        mut info: impl FnMut(&gio::File) -> Option<gio::FileInfo>,
        mut submit: impl FnMut(Removal, &gio::File) -> Result<(), glib::Error>,
    ) -> Result<(), String> {
        let total = self.items.len();
        for (done, (file, version)) in self.items.into_iter().enumerate() {
            let valid = info(&file).is_some_and(|meta| {
                editable(&meta)
                    && copy::identifiable(&meta)
                    && action.allowed(&meta)
                    && copy::revision(&meta).as_ref() == Some(&version)
            });
            if !valid {
                return Err(format!(
                    "Confirmed {done} of {total}. {} not attempted. Identity or permissions could not be verified for {}.",
                    total - done,
                    file.uri()
                ));
            }
            if let Err(error) = submit(action, &file) {
                let reason = match error.kind::<gio::IOErrorEnum>() {
                    Some(
                        gio::IOErrorEnum::PermissionDenied
                        | gio::IOErrorEnum::NotSupported
                        | gio::IOErrorEnum::ReadOnly
                        | gio::IOErrorEnum::NotEmpty,
                    ) => "The server refused the request",
                    _ => "The outcome is unknown. Check the server before retrying",
                };
                return Err(format!(
                    "Confirmed {done} of {total}. {} not attempted. {reason}.\n{}",
                    total - done - 1,
                    file.uri()
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn remove(parent: &gtk::Widget, directory: &Directory) {
    if !writable(directory) {
        return;
    }
    let Some(files) = selection(directory) else {
        return;
    };
    let Some(folder) = directory.file() else {
        return;
    };
    let Some(window) = parent.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let window = window.downgrade();
    let dir = directory.downgrade();
    glib::spawn_future_local(async move {
        let plan = gio::spawn_blocking(move || {
            let cancel = gio::Cancellable::new();
            RemovalPlan::inspect(files, |file| copy::info(file, &cancel).ok())
        })
        .await;
        let Some(dir) = dir
            .upgrade()
            .filter(|dir| dir.file().is_some_and(|f| f.equal(&folder)))
        else {
            return;
        };
        let Some(window) = window.upgrade().filter(|w| w.is_visible()) else {
            return;
        };
        let Ok(Some(plan)) = plan else {
            dir.set_status_text(
                "Cannot verify one safe removal method for every item. Select items separately.",
            );
            return;
        };
        if !plan.current(&dir, &folder) {
            return;
        }
        let Some(action) = plan.confirm(&window, &folder).await else {
            return;
        };
        if !window.is_visible() || !plan.current(&dir, &folder) {
            return;
        }
        let total = plan.items.len();
        let _busy = super::Editing::start(&folder);
        let _hold = gio::Application::default().map(|app| app.hold());
        let result = gio::spawn_blocking(move || {
            let cancel = gio::Cancellable::new();
            plan.execute(
                action,
                |file| copy::info(file, &cancel).ok(),
                |op, file| op.submit(file, &cancel),
            )
        })
        .await;
        refresh(&folder);
        if !window.is_visible() {
            return;
        }
        let message = match result {
            Ok(Ok(())) => {
                if dir.file().is_some_and(|f| f.equal(&folder)) {
                    dir.set_status_text(&format!("Confirmed {total} removals."));
                }
                return;
            }
            Ok(Err(message)) => message,
            Err(_) => format!("Outcome unknown. Check {} before retrying.", folder.uri()),
        };
        let dialog = gtk::MessageDialog::builder()
            .transient_for(&window)
            .destroy_with_parent(true)
            .modal(true)
            .text(match action {
                Removal::Trash => "Move to Server Trash stopped",
                Removal::Permanent => "Permanent deletion stopped",
            })
            .secondary_text(message)
            .buttons(gtk::ButtonsType::Close)
            .build();
        dialog.connect_response(|dialog, _| dialog.close());
        dialog.present();
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn rename_rechecks_version_permissions_and_conflicts() {
        let folder = tempfile::tempdir().unwrap();
        let source = gio::File::for_path(folder.path().join("Å #%.txt"));
        let target = gio::File::for_path(folder.path().join("å #%.txt"));
        let cancel = gio::Cancellable::new();
        submit(Edit::Document, None, &source).unwrap();
        let info = copy::info(&source, &cancel).unwrap();
        let version = copy::revision(&info).unwrap();
        info.set_attribute_boolean("access::can-rename", false);
        assert!(!may_rename(&info));
        let rename = || {
            submit(
                Edit::Rename,
                Some((source.clone(), version.clone())),
                &target,
            )
        };
        fs::write(target.path().unwrap(), b"other client").unwrap();
        assert!(rename().is_err());
        assert!(submit(Edit::Document, None, &target).is_err());
        assert_eq!(fs::read(target.path().unwrap()).unwrap(), b"other client");
        fs::remove_file(target.path().unwrap()).unwrap();
        fs::write(source.path().unwrap(), b"changed").unwrap();
        assert!(rename().is_err());
        assert!(submit(Edit::Rename, None, &target).is_err());
        assert!(!target.path().unwrap().exists());
    }

    #[test]
    fn lost_edit_reply_never_replays_or_claims_the_target() {
        let folder = tempfile::tempdir().unwrap();
        let target = gio::File::for_path(folder.path().join("created"));
        fs::write(target.path().unwrap(), b"server data").unwrap();
        let lost = Err(glib::Error::new(gio::IOErrorEnum::TimedOut, "lost reply"));
        let message = reconcile(lost, &target, &gio::Cancellable::new()).unwrap_err();
        assert!(message.contains("exists"));
        assert_eq!(fs::read(target.path().unwrap()).unwrap(), b"server data");
    }

    fn metadata(trash: bool, permanent: bool) -> gio::FileInfo {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_attribute_string("id::file", "test-object");
        info.set_attribute_string("etag::value", "test-version");
        info.set_attribute_boolean("access::can-trash", trash);
        info.set_attribute_boolean("access::can-delete", permanent);
        info
    }

    #[test]
    fn removal_requires_common_permissions_and_stable_identity() {
        let folder = gio::File::for_uri("sftp://reader@example.org/share");
        let first = folder.child("first");
        let second = folder.child("second");
        assert!(RemovalPlan::inspect(Vec::new(), |_| unreachable!()).is_none());
        assert!(
            RemovalPlan::inspect(vec![first.clone(), second], |file| Some(metadata(
                file.equal(&first),
                !file.equal(&first)
            )))
            .is_none()
        );
        let weak = metadata(true, true);
        weak.remove_attribute("id::file");
        assert!(RemovalPlan::inspect(vec![first.clone()], |_| Some(weak.clone())).is_none());

        let replaced = metadata(true, true);
        replaced.set_attribute_string("id::file", "replacement");
        let link = metadata(true, true);
        link.set_attribute_boolean("standard::is-symlink", true);
        for changed in [replaced, link, metadata(true, false)] {
            let plan =
                RemovalPlan::inspect(vec![first.clone()], |_| Some(metadata(false, true))).unwrap();
            assert!(plan.permanent && !plan.trash);
            let report = plan
                .execute(
                    Removal::Permanent,
                    |_| Some(changed.clone()),
                    |_, _| panic!("must not submit a removal after the object or access changed"),
                )
                .unwrap_err();
            assert!(report.contains("1 not attempted"));
        }
    }

    #[test]
    fn interrupted_trash_stops_at_first_unknown_without_delete_fallback() {
        let folder = gio::File::for_uri("sftp://reader@example.org/share");
        let files = ["first", "second", "last"].map(|name| folder.child(name));
        let plan = RemovalPlan::inspect(files.to_vec(), |_| Some(metadata(true, true))).unwrap();
        let mut calls = 0;
        let report = plan
            .execute(
                Removal::Trash,
                |_| Some(metadata(true, true)),
                |op, file| {
                    assert_eq!(op, Removal::Trash);
                    calls += 1;
                    if file.equal(&files[1]) {
                        Err(glib::Error::new(gio::IOErrorEnum::TimedOut, "lost reply"))
                    } else {
                        Ok(())
                    }
                },
            )
            .unwrap_err();
        assert_eq!(calls, 2);
        assert!(report.contains("Confirmed 1 of 3. 1 not attempted"));
        assert!(report.contains("unknown") && report.contains("second"));
    }

    fn cancel_removal(window: &gtk::Window, file: gio::File) {
        use crate::tests::wait_for;
        use std::cell::Cell;
        let current = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                .find(|d| d.is_mapped())
        };
        for trash in [true, false] {
            let plan =
                RemovalPlan::inspect(vec![file.clone()], |_| Some(metadata(trash, true))).unwrap();
            let cancelled = Rc::new(Cell::new(false));
            let done = cancelled.clone();
            let folder = file.parent().unwrap();
            let window = window.clone();
            glib::spawn_future_local(async move {
                let choice = plan.confirm(&window, &folder).await;
                done.set(choice.is_none());
            });
            wait_for(|| current().is_some());
            let dialog = current().unwrap();
            assert_eq!(
                dialog
                    .widget_for_response(gtk::ResponseType::Apply)
                    .is_some(),
                trash
            );
            if trash {
                dialog.response(gtk::ResponseType::Accept);
                wait_for(|| current().is_some_and(|d| d != dialog));
            }
            let permanent = current().unwrap();
            assert!(
                permanent
                    .widget_for_response(gtk::ResponseType::Apply)
                    .is_none()
            );
            permanent.response(gtk::ResponseType::Cancel);
            wait_for(|| cancelled.get());
        }
    }

    // Called only in the disposable writable SFTP session.
    pub(crate) fn remote_edits(share: &gio::File) {
        use crate::tests::{find, wait_for};
        let app = gtk::Application::builder()
            .application_id("io.github.kochi_labs.Odyssey.RemoteEditTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let tabs = crate::show_browser(
            &app,
            Directory::for_folder(share),
            &crate::jobs::Jobs::default(),
        );
        let page = tabs.initial_page();
        wait_for(|| writable(&page.directory));
        let window = app.windows().pop().unwrap();
        let browser = window.upcast_ref::<gtk::Widget>();
        browser.activate_action("win.new-tab", None).unwrap();
        let book = find::<gtk::Notebook>(browser, &|_| true).unwrap();
        let second = book.nth_page(Some(1)).unwrap();
        let other = find::<gtk::ListView>(&second, &|w| w.has_css_class("odyssey-list")).unwrap();
        let model = other.model().unwrap();
        wait_for(|| model.n_items() == page.directory.n_items());
        book.set_current_page(Some(0));
        wait_for(|| page.list.is_mapped());
        let edit = |action: &str, name: &str| {
            page.list.activate_action(action, None).unwrap();
            let current = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                    .find(|d| d.is_mapped())
            };
            wait_for(|| current().is_some());
            let dialog = current().unwrap();
            let entry = find::<gtk::Entry>(dialog.upcast_ref(), &|_| true).unwrap();
            let ok = dialog
                .widget_for_response(gtk::ResponseType::Accept)
                .unwrap();
            assert!(!ok.is_sensitive());
            entry.set_text(name);
            assert!(ok.is_sensitive());
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| {
                page.list.focus_child().is_some_and(|child| {
                    find(&child, &|label: &gtk::Label| label.text() == name).is_some()
                }) && page
                    .directory
                    .find_child(Path::new(name))
                    .is_some_and(|(_, pos)| {
                        pos.is_some_and(|pos| page.directory.selection_model().is_selected(pos))
                    })
                    && (0..model.n_items()).any(|i| {
                        model
                            .item(i)
                            .and_downcast::<gio::FileInfo>()
                            .is_some_and(|info| info.name() == Path::new(name))
                    })
            });
        };
        edit("win.new-folder", "Folder # α");
        edit("document.new", "New %20 # α");
        edit("win.rename", "new %20 # α");
        assert_eq!(
            copy::info(&share.child("new %20 # α"), &gio::Cancellable::new())
                .unwrap()
                .size(),
            0
        );
        assert!(
            !share
                .child("New %20 # α")
                .query_exists(gio::Cancellable::NONE)
        );
        cancel_removal(&window, share.child("new %20 # α"));
        window.close();
    }
}
