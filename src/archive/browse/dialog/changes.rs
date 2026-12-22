//! Member changes are a draft until confirmed. The background job owns an
//! immutable copy. Failed or cancelled saves leave the draft available.
use super::{Pane, display};
use crate::{
    archive::{
        Format, Transfer, archive_name,
        edit::{self, Change},
        request::{Destination, Version},
        validate,
    },
    job_ui,
    jobs::Operation,
};
use gtk::{gio, glib, prelude::*};
use std::{
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Copy)]
enum Action {
    Add,
    Replace,
    Rename,
    Remove,
    Undo,
    Clear,
    Save,
    SaveAs,
}

impl Pane {
    pub(super) fn edit_controls(self: &Rc<Self>, toolbar: &gtk::Box) {
        let menu = gtk::Popover::new();
        let items = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for (name, action) in [
            ("Add File…", Action::Add),
            ("Replace File…", Action::Replace),
            ("Rename…", Action::Rename),
            ("Remove from Archive", Action::Remove),
            ("Undo Last Edit", Action::Undo),
            ("Clear Pending Edits", Action::Clear),
            ("Review and Save…", Action::Save),
            ("Save As…", Action::SaveAs),
        ] {
            let button = gtk::Button::with_label(name);
            button.add_css_class("flat");
            if matches!(action, Action::Save)
                && !Format::of(&self.source).is_ok_and(|f| f.capabilities().rewrite)
            {
                button.set_sensitive(false);
                button.set_tooltip_text(Some("This format is read-only. Use Save As."));
            }
            let this = Rc::downgrade(self);
            button.connect_clicked(glib::clone!(
                #[weak]
                menu,
                move |_| {
                    menu.popdown();
                    if let Some(pane) = this.upgrade() {
                        pane.edit(action);
                    }
                }
            ));
            items.append(&button);
        }
        menu.set_child(Some(&items));
        self.edit_menu.set_popover(Some(&menu));
        toolbar.append(&self.edit_menu);
        self.update_count();
    }

    pub(super) fn rename(self: &Rc<Self>) {
        self.edit(Action::Rename);
    }

    pub(super) fn update_count(&self) {
        let count = self.changes.borrow().len();
        if count == 0 {
            self.edit_menu.set_label("Edit");
        } else {
            self.edit_menu.set_label(&format!("Edit ({count})"));
            self.status
                .set_label(&format!("{count} pending edits. Review and save in Edit."));
        }
    }

    fn edit(self: &Rc<Self>, action: Action) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(stamp) = self.version.get() else {
            self.error("Wait for the archive scan to finish.");
            return;
        };
        if self.saving.replace(true) {
            return;
        }
        self.edit_menu.set_sensitive(false);
        let pane = self.clone();
        glib::spawn_future_local(async move {
            let result = pane.apply_edit(action, &window, stamp).await;
            pane.saving.set(false);
            pane.edit_menu.set_sensitive(true);
            pane.update_count();
            if let Err(error) = result {
                pane.error(error);
            }
        });
    }

    async fn apply_edit(
        self: &Rc<Self>,
        action: Action,
        window: &gtk::ApplicationWindow,
        stamp: Version,
    ) -> io::Result<()> {
        let (change, version) = match action {
            Action::Undo | Action::Clear => {
                let mut pending = self.changes.borrow_mut();
                if matches!(action, Action::Clear) {
                    pending.clear();
                } else {
                    pending.pop();
                }
                self.status.set_label("Pending edits updated.");
                return Ok(());
            }
            Action::Remove => {
                let selected = self.selected()?;
                let paths = gio::spawn_blocking(move || -> io::Result<_> {
                    let mut paths = selected.paths()?;
                    paths.sort_unstable();
                    Ok(paths)
                })
                .await
                .map_err(|_| io::Error::other("Could not read the selected paths."))??;
                if self.version.get() != Some(stamp) {
                    return Err(io::Error::other("Archive changed. Review the selection."));
                }
                let mut pending = self.changes.borrow_mut();
                let mut last: Option<PathBuf> = None;
                for path in paths {
                    if last.as_ref().is_some_and(|p| path.starts_with(p)) {
                        continue;
                    }
                    last = Some(path.clone());
                    pending.push((Change::Remove(path), None));
                }
                return Ok(());
            }
            Action::Rename => {
                let path = self.one()?;
                let dialog = gtk::Dialog::builder()
                    .title("Rename in Archive")
                    .transient_for(window)
                    .modal(true)
                    .destroy_with_parent(true)
                    .default_width(360)
                    .build();
                let initial = display(Path::new(
                    path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
                ));
                let entry = gtk::Entry::builder()
                    .text(&initial)
                    .activates_default(true)
                    .margin_start(12)
                    .margin_end(12)
                    .margin_top(12)
                    .margin_bottom(12)
                    .build();
                dialog.content_area().append(&entry);
                dialog.add_button("Cancel", gtk::ResponseType::Cancel);
                dialog.add_button("Rename", gtk::ResponseType::Accept);
                dialog.set_default_response(gtk::ResponseType::Accept);
                let response = dialog.run_future().await;
                dialog.close();
                let name = entry.text();
                if response != gtk::ResponseType::Accept || name.as_str() == initial {
                    return Ok(());
                }
                if name.is_empty() || name.contains('/') {
                    return Err(io::Error::other("Enter a single filename."));
                }
                let new = path.with_file_name(name.as_str());
                validate(&new)?;
                (Change::Rename(path, new), None)
            }
            Action::Add | Action::Replace => {
                let replacement = if matches!(action, Action::Replace) {
                    Some(self.one()?)
                } else {
                    None
                };
                let folder = self.folder.borrow().clone();
                let Some(path) = choose(window, false, &self.source).await? else {
                    return Ok(());
                };
                let input = path.clone();
                let version = gio::spawn_blocking(move || Version::read(&input))
                    .await
                    .map_err(|_| io::Error::other("Cannot inspect the selected file."))??;
                let edit = if let Some(target) = replacement {
                    Change::Replace(target, path)
                } else {
                    let name = folder.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
                    validate(&name)?;
                    Change::Add(name, path)
                };
                (edit, Some(version))
            }
            Action::Save | Action::SaveAs => {
                return self
                    .review(window, stamp, matches!(action, Action::SaveAs))
                    .await;
            }
        };
        if self.version.get() != Some(stamp) {
            return Err(io::Error::other("Archive changed. Review the selection."));
        }
        self.changes.borrow_mut().push((change, version));
        Ok(())
    }

    async fn review(
        self: &Rc<Self>,
        window: &gtk::ApplicationWindow,
        stamp: Version,
        copy: bool,
    ) -> io::Result<()> {
        let password = self.password.borrow().clone();
        // The worker checks effective permissions again before any exchange.
        // Route known read-only and unlocked sessions directly to Save As.
        let copy = copy || !stamp.can_replace() || password.is_some();
        if !copy && self.changes.borrow().is_empty() {
            return Err(io::Error::other("There are no pending edits."));
        }
        let output = if copy {
            let Some(chosen) = choose(window, true, &self.source).await? else {
                return Ok(());
            };
            let path = archive_name(chosen)?;
            if path == self.source || !Format::of(&path)?.capabilities().rewrite {
                return Err(io::Error::other(
                    "Choose a new ZIP, TAR, TAR.GZ or TAR.XZ file.",
                ));
            }
            path
        } else {
            self.source.clone()
        };
        let target = output.clone();
        let destination = if copy {
            Some(
                gio::spawn_blocking(move || Destination::new(target))
                    .await
                    .map_err(|_| io::Error::other("Cannot inspect the destination."))??,
            )
        } else {
            None
        };
        let count = self.changes.borrow().len();
        let dialog = gtk::Dialog::builder()
            .transient_for(window)
            .modal(true)
            .destroy_with_parent(true)
            .title("Review Archive Changes")
            .default_width(510)
            .build();
        let body = dialog.content_area();
        body.set_spacing(10);
        for side in ["margin-top", "margin-start", "margin-end", "margin-bottom"] {
            body.set_property(side, 12)
        }
        let outcome = if copy {
            "The original is unchanged."
        } else {
            "The original will be replaced after verification. This cannot be undone."
        };
        let summary = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.)
            .max_width_chars(60)
            .label(format!(
                "{count} edits • {}\nRebuilding resets permissions and timestamps and discards comments and extra metadata. The output is unencrypted. {outcome}",
                display(&output)
            ))
            .build();
        body.append(&summary);
        if count != 0 {
            let rows: super::model::Rows = glib::Object::new();
            let selection = gtk::MultiSelection::new(Some(rows.clone()));
            rows.replace((0..count as u32).collect(), &selection);
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_setup(|_, item| {
                item.set_child(Some(
                    &gtk::Label::builder()
                        .xalign(0.)
                        .ellipsize(gtk::pango::EllipsizeMode::Middle)
                        .build(),
                ));
            });
            let pane = Rc::downgrade(self);
            factory.connect_bind(move |_, item| {
                let Some(pane) = pane.upgrade() else { return };
                let Some(label) = item.child().and_downcast::<gtk::Label>() else {
                    return;
                };
                if let Some((change, _)) = pane.changes.borrow().get(item.position() as usize) {
                    let text = describe(change);
                    label.set_label(&text);
                    label.set_tooltip_text(Some(&text));
                }
            });
            let list = gtk::ListView::new(Some(selection), Some(factory));
            body.append(
                &gtk::ScrolledWindow::builder()
                    .min_content_height(140)
                    .child(&list)
                    .build(),
            );
        }
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        let commit = dialog.add_button(
            if copy { "Save As" } else { "Replace Original" },
            gtk::ResponseType::Accept,
        );
        commit.add_css_class(if copy {
            "suggested-action"
        } else {
            "destructive-action"
        });
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let response = dialog.run_future().await;
        dialog.close();
        if response != gtk::ResponseType::Accept {
            return Ok(());
        }
        if self.version.get() != Some(stamp) {
            return Err(io::Error::other("Archive changed. Review your edits."));
        }
        let source = self.source.clone();
        let (changes, versions): (Vec<_>, Vec<_>) = self.changes.borrow().iter().cloned().unzip();
        let id = self.jobs.enqueue_operation(
            Operation::SaveArchive(output.clone().into()),
            [output],
            move |out, cancel, progress| {
                stamp.check(&source)?;
                for (change, version) in changes.iter().zip(&versions) {
                    if let (Change::Add(_, file) | Change::Replace(_, file), Some(input)) =
                        (change, version)
                    {
                        input.check(file)?;
                    }
                }
                let pinned = destination.as_ref().map(Destination::pinned).transpose()?;
                let path = pinned.as_ref().map_or(out, |(_, p)| p.as_path());
                edit::save_reviewed(
                    &source,
                    path,
                    &changes,
                    &versions,
                    password.as_deref(),
                    &mut Transfer {
                        creation: None,
                        reviewed: Some(stamp),
                        cancel,
                        progress,
                        buffer: Vec::new(),
                    },
                )
            },
        )?;
        if let Some(app) = window.application() {
            job_ui::track(&app, &self.jobs, &self.holding);
        }
        self.status.set_label("Saving archive…");
        if self.jobs.wait_for_success(id).await {
            self.changes.borrow_mut().clear();
            if copy {
                self.status
                    .set_label("Saved a copy. The original is unchanged.");
            } else {
                self.reload();
            }
            Ok(())
        } else {
            Err(io::Error::other(
                self.jobs
                    .errors(id, 0, 1)
                    .pop()
                    .map(|error| error.1)
                    .unwrap_or_else(|| {
                        "Archive save cancelled. Pending edits were kept.".to_string()
                    }),
            ))
        }
    }
}

async fn choose(
    window: &gtk::ApplicationWindow,
    save: bool,
    source: &Path,
) -> io::Result<Option<PathBuf>> {
    let chooser = gtk::FileChooserNative::new(
        Some(if save {
            "Save as .zip, .tar, .tar.gz or .tar.xz"
        } else {
            "Choose a file"
        }),
        Some(window),
        if save {
            gtk::FileChooserAction::Save
        } else {
            gtk::FileChooserAction::Open
        },
        Some(if save { "Save As" } else { "Choose" }),
        Some("Cancel"),
    );
    chooser.set_modal(true);
    if let Some(parent) = source.parent() {
        let _ = chooser.set_current_folder(Some(&gio::File::for_path(parent)));
    }
    if save {
        chooser.set_current_name("Archive copy.zip");
    }
    let response = chooser.run_future().await;
    let file = chooser.file();
    chooser.destroy();
    if response != gtk::ResponseType::Accept {
        return Ok(None);
    }
    file.filter(|f| f.is_native())
        .and_then(|f| f.path())
        .map(Some)
        .ok_or_else(|| io::Error::other("Choose a local file."))
}

fn describe(change: &Change) -> String {
    match change {
        Change::Rename(a, b) => format!("Rename {} → {}", display(a), display(b)),
        Change::Remove(path) => format!("Remove {}", display(path)),
        Change::Add(path, source) => format!("Add {} → {}", display(source), display(path)),
        Change::Replace(path, source) => {
            format!("Replace {} with {}", display(path), display(source))
        }
    }
}
