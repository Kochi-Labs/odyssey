use super::*;
use crate::{
    archive::{Transfer, extract, folder_name, request::Destination},
    job_ui,
    jobs::Operation,
};

impl Pane {
    pub(super) fn extract_selection(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(version) = self.version.get() else {
            return;
        };
        let members = match self.selected() {
            Ok(paths) => paths,
            Err(e) => return self.error(e),
        };
        let dialog = gtk::FileChooserNative::new(
            Some("Extract selected paths into a new folder"),
            Some(&window),
            gtk::FileChooserAction::Save,
            Some("Extract"),
            Some("Cancel"),
        );
        if let Some(parent) = self.source.parent() {
            let _ = dialog.set_current_folder(Some(&gio::File::for_path(parent)));
        }
        dialog.set_current_name(
            &folder_name(&self.source)
                .map(|n| n.to_string_lossy())
                .unwrap_or("Extracted".into()),
        );
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let accepted = dialog.run_future().await == gtk::ResponseType::Accept;
            let file = dialog
                .file()
                .filter(|f| f.is_native())
                .and_then(|f| f.path());
            dialog.destroy();
            if !accepted {
                return;
            }
            let Some(pane) = weak.upgrade() else { return };
            let Some(path) = file else {
                return pane.error("Choose a local destination");
            };
            let output = path.clone();
            let target = match gio::spawn_blocking(move || Destination::new(output)).await {
                Ok(Ok(dest)) => dest,
                Ok(Err(e)) => return pane.error(e),
                _ => return pane.error("Cannot open the destination"),
            };
            let source = pane.source.clone();
            let password = pane.password.borrow().clone();
            let op = Operation::Extract(path.clone().into());
            let retryable = password.is_none();
            let run = move |_: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)| {
                version.check(&source)?;
                let (_dir, out) = target.pinned()?;
                extract::selected_with_password(
                    &source,
                    &out,
                    &members.paths()?,
                    &mut Transfer {
                        creation: None,
                        reviewed: Some(version),
                        cancel,
                        progress,
                        buffer: Vec::new(),
                    },
                    password.as_deref(),
                )
            };
            let job = if retryable {
                pane.jobs.enqueue_archive(op, [path], run)
            } else {
                pane.jobs.enqueue_operation(op, [path], run)
            };
            pane.track(job, "Selected files extracted");
        });
    }

    pub(super) fn test(self: &Rc<Self>) {
        let Some(version) = self.version.get() else {
            return;
        };
        let source = self.source.clone();
        let password = self.password.borrow().clone();
        let op = Operation::TestArchive(source.clone().into());
        let job = self
            .jobs
            .enqueue_operation(op, [source], move |path, cancel, progress| {
                version.check(path)?;
                extract::test_with_password(
                    path,
                    &mut Transfer {
                        creation: None,
                        reviewed: Some(version),
                        cancel,
                        progress,
                        buffer: Vec::new(),
                    },
                    password.as_deref(),
                )
            });
        self.track(
            job,
            "Archive test passed · All entries read and available checksums checked",
        );
    }
    fn track(self: &Rc<Self>, job: io::Result<crate::jobs::JobId>, done: &'static str) {
        let id = match job {
            Ok(id) => id,
            Err(e) => return self.error(e),
        };
        if let Some(window) = self.window.upgrade() {
            if let Some(app) = window.application() {
                job_ui::track(&app, &self.jobs, &self.holding);
            }
            let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.operations", None);
        }
        let jobs = self.jobs.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let success = jobs.wait_for_success(id).await;
            if let Some(pane) = weak.upgrade() {
                if success {
                    pane.status.set_label(done)
                } else {
                    pane.error(
                        jobs.errors(id, 0, 1)
                            .pop()
                            .map(|e| e.1)
                            .unwrap_or_else(|| "Operation cancelled".into()),
                    );
                }
            }
        });
    }

    pub(super) fn dismiss_preview(&self) {
        self.preview_cancel.borrow().store(true, Ordering::Relaxed);
        self.preview.set_visible(false);
        self.preview.set_child(None::<&gtk::Widget>);
    }
    pub(super) fn preview_selected(self: &Rc<Self>) {
        match self.one() {
            Ok(path) => self.preview_path(path),
            _ => self.error("Select one file to preview."),
        }
    }
    pub(super) fn preview_path(self: &Rc<Self>, path: PathBuf) {
        let Some(version) = self.version.get() else {
            return self.error("Preview is available after validation.");
        };
        self.dismiss_preview();
        let cancel = Arc::new(AtomicBool::new(false));
        self.preview_cancel.replace(cancel.clone());
        let worker = cancel.clone();
        let password = self.password.borrow().clone();
        let source = self.source.clone();
        self.status.set_label("Checking file for preview…");
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                version.check(&source)?;
                extract::preview_with_password(
                    &source,
                    &path,
                    &mut Transfer {
                        creation: None,
                        reviewed: Some(version),
                        cancel: &worker,
                        progress: &mut |_, _| {},
                        buffer: Vec::new(),
                    },
                    password.as_deref(),
                )
            })
            .await;
            let Some(pane) = weak.upgrade().filter(|_| !cancel.load(Ordering::Relaxed)) else {
                return;
            };
            let bytes = match result {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => return pane.error(e),
                _ => return pane.error("Preview failed"),
            };
            let preview = gtk::Box::new(gtk::Orientation::Vertical, 8);
            let close = gtk::Button::with_label("Close preview");
            close.connect_clicked(glib::clone!(
                #[weak]
                pane,
                move |_| pane.dismiss_preview()
            ));
            preview.append(&close);
            let text = gtk::TextView::builder()
                .editable(false)
                .cursor_visible(false)
                .monospace(true)
                .wrap_mode(gtk::WrapMode::WordChar)
                .vexpand(true)
                .build();
            let value = if bytes.contains(&0) {
                format!("Binary file · First {} bytes\n\n", bytes.len().min(512))
                    + &bytes
                        .chunks(16)
                        .take(32)
                        .map(|chunk| format!("{chunk:02x?}"))
                        .collect::<Vec<_>>()
                        .join("\n")
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            };
            text.buffer().set_text(&value);
            preview.append(&text);
            pane.preview.set_child(Some(&preview));
            pane.preview.set_visible(true);
            pane.status.set_label("Read-only preview · Up to 128 KiB");
        });
    }
}
