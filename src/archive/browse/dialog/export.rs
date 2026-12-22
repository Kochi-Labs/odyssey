//! Lazily export only the confirmed selection. An unused clipboard offer or
//! cancelled drag has no filesystem cost. URI consumers open paths after GDK
//! finishes the transfer, so the private files outlive the stream.
use super::Pane;
use crate::{
    archive::{Transfer, extract, request::Version},
    transfer_ui::{COPIED, URIS},
};
use gtk::{gdk, gdk::subclass::prelude::*, gio, glib, prelude::*};
use std::{
    cell::OnceCell,
    future::Future,
    io,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    pin::Pin,
    rc::{Rc, Weak},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const GRACE: Duration = Duration::from_secs(120);
const CLIPBOARD_LIFETIME: Duration = Duration::from_secs(600);

struct Offer {
    source: PathBuf,
    version: Version,
    members: super::Selection,
    // A clipboard manager must not keep an unlocked session alive.
    password: Option<std::sync::Weak<str>>,
    cancelled: AtomicBool,
    files: OnceLock<io::Result<Export>>,
}

struct Export {
    _private: tempfile::TempDir,
    uris: String,
}

impl Offer {
    fn prepare(&self) -> io::Result<Export> {
        self.version.check(&self.source)?;
        let members = self.members.paths()?;
        let private = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .prefix(".odyssey-copy-")
            .tempdir()?;
        let out = private.path().join("files");
        let mut transfer = Transfer {
            creation: None,
            reviewed: Some(self.version),
            cancel: &self.cancelled,
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        };
        let secret = self.password.as_ref().and_then(std::sync::Weak::upgrade);
        extract::selected_with_password(
            &self.source,
            &out,
            &members,
            &mut transfer,
            secret.as_deref(),
        )?;
        self.version.check(&self.source)?;
        let mut uris = String::new();
        let mut paths: Vec<_> = members.iter().collect();
        paths.sort_unstable();
        let mut previous = None;
        for path in paths {
            transfer.checkpoint()?;
            if previous.is_some_and(|prior| path.starts_with(prior)) {
                continue;
            }
            previous = Some(path);
            let uri = gio::File::for_path(out.join(path)).uri();
            if uris.len() + uri.len() + 2 > 32 * 1024 * 1024 {
                return Err(io::Error::other(
                    "Too many files to copy. Use Extract Selected.",
                ));
            }
            uris.push_str(&uri);
            uris.push_str("\r\n");
        }
        Ok(Export {
            _private: private,
            uris,
        })
    }

    fn encode(&self, gnome: bool) -> io::Result<String> {
        let files = self
            .files
            .get_or_init(|| self.prepare())
            .as_ref()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(if gnome {
            format!(
                "copy\n{}",
                files.uris.trim_end_matches("\r\n").replace("\r\n", "\n")
            )
        } else {
            files.uris.clone()
        })
    }
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Provider {
        pub(super) offer: OnceCell<Arc<Offer>>,
        pub(super) pane: OnceCell<Weak<Pane>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Provider {
        const NAME: &'static str = "OdysseyArchiveCopyProvider";
        type Type = super::Provider;
        type ParentType = gdk::ContentProvider;
    }
    impl ObjectImpl for Provider {}
    impl Drop for Provider {
        fn drop(&mut self) {
            if let Some(offer) = self.offer.take() {
                offer.cancelled.store(true, Ordering::Relaxed);
                // Recursive cleanup of large directory selections can be slow.
                drop(gio::spawn_blocking(move || drop(offer)));
            }
        }
    }
    impl ContentProviderImpl for Provider {
        fn formats(&self) -> gdk::ContentFormats {
            gdk::ContentFormats::new(&[URIS, COPIED])
        }
        fn storable_formats(&self) -> gdk::ContentFormats {
            // Never persist temporary paths through a clipboard manager.
            gdk::ContentFormats::new(&[])
        }
        fn write_mime_type_future(
            &self,
            mime_type: &str,
            stream: &gio::OutputStream,
            priority: glib::Priority,
        ) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>> + 'static>> {
            if !matches!(mime_type, URIS | COPIED) {
                return Box::pin(async {
                    Err(glib::Error::new(
                        gio::IOErrorEnum::NotSupported,
                        "Unsupported transfer format",
                    ))
                });
            }
            let gnome = mime_type == COPIED;
            let stream = stream.clone();
            let offer = self.offer.get().unwrap().clone();
            let pane = self.pane.get().unwrap().clone();
            Box::pin(async move {
                let batch = offer.clone();
                let result = gio::spawn_blocking(move || batch.encode(gnome))
                    .await
                    .unwrap_or_else(|_| {
                        Err(io::Error::other("Could not export archive selection."))
                    });
                let payload = result.map_err(|error| {
                    if let Some(pane) = pane.upgrade() {
                        pane.error(&error);
                    }
                    glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string())
                })?;
                let (_, _, error) = stream
                    .write_all_future(payload, priority)
                    .await
                    .map_err(|(_, e)| e)?;
                if let Some(error) = error {
                    return Err(error);
                }
                glib::timeout_add_local_once(GRACE, move || {
                    drop(gio::spawn_blocking(move || drop(offer)));
                });
                Ok(())
            })
        }
    }
}
glib::wrapper! {
    pub struct Provider(ObjectSubclass<imp::Provider>) @extends gdk::ContentProvider;
}

fn provider(pane: &Rc<Pane>) -> io::Result<gdk::ContentProvider> {
    let members = pane.selected()?;
    let version = pane
        .version
        .get()
        .ok_or_else(|| io::Error::other("Wait for the scan to finish."))?;
    let provider: Provider = glib::Object::new();
    provider.imp().offer.get_or_init(|| {
        Arc::new(Offer {
            source: pane.source.clone(),
            version,
            members,
            password: pane.password.borrow().as_ref().map(Arc::downgrade),
            cancelled: AtomicBool::new(false),
            files: OnceLock::new(),
        })
    });
    provider.imp().pane.get_or_init(|| Rc::downgrade(pane));
    Ok(provider.upcast())
}

pub(super) fn copy(pane: &Rc<Pane>) {
    let clipboard = pane.root.clipboard();
    let content = match provider(pane) {
        Ok(content) => content,
        Err(error) => {
            pane.error(error);
            return;
        }
    };
    if let Err(error) = clipboard.set_content(Some(&content)) {
        pane.error(error);
        return;
    }
    let weak = content.downgrade();
    glib::timeout_add_local_once(CLIPBOARD_LIFETIME, move || {
        if let Some(content) = weak.upgrade()
            && clipboard.content().as_ref() == Some(&content)
        {
            let _ = clipboard.set_content(None::<&gdk::ContentProvider>);
        }
    });
}

pub(super) fn attach(pane: &Rc<Pane>, view: &impl IsA<gtk::Widget>) {
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(pane);
    drag.connect_prepare(move |drag, x, y| {
        let widget = drag.widget()?;
        let row = widget.pick(x, y, gtk::PickFlags::DEFAULT)?;
        if !crate::transfer_ui::on_drag_content(&widget, x, y, &row) {
            return None;
        }
        provider(&weak.upgrade()?).ok()
    });
    crate::transfer_ui::install_file_drag(view.as_ref(), drag);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_is_lazy_reuses_checked_files_and_only_exports_top_level_uris() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("some folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("report"), b"only me").unwrap();
        let source = tmp.path().join("files.zip");
        let cancel = AtomicBool::new(false);
        crate::archive::compress(
            [folder].into_iter(),
            &source,
            &mut Transfer {
                creation: None,
                reviewed: None,
                cancel: &cancel,
                progress: &mut |_, _| {},
                buffer: Vec::new(),
            },
        )
        .unwrap();
        let index = crate::archive::browse::scan_progress(&source, &cancel, |_| Ok(())).unwrap();
        let offer = Offer {
            version: Version::read(&source).unwrap(),
            source,
            members: super::super::Selection {
                ids: (0..index.len() as u32).collect(),
                index: Arc::new(index),
            },
            password: None,
            cancelled: cancel,
            files: OnceLock::new(),
        };
        assert!(offer.files.get().is_none());
        let uri = offer.encode(false).unwrap();
        assert_eq!(uri.lines().count(), 1);
        let path = gio::File::for_uri(uri.trim()).path().unwrap();
        assert_eq!(std::fs::read(path.join("report")).unwrap(), b"only me");
        assert_eq!(offer.encode(true).unwrap(), format!("copy\n{}", uri.trim()));
        drop(offer);
        assert!(!path.exists());
    }
}
