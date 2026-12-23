//! A depth-first walk retains only open ancestors. Never materialize a folder tree.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

#[derive(Default)]
struct Counts {
    updated: AtomicUsize,
    unchanged: AtomicUsize,
    failed: AtomicUsize,
}

impl Counts {
    fn summary(&self) -> String {
        format!(
            "{} changed · {} unchanged or skipped · {} failed",
            self.updated.load(Relaxed),
            self.unchanged.load(Relaxed),
            self.failed.load(Relaxed)
        )
    }
}

struct Job<'a> {
    store: &'a std::path::Path,
    tags: &'a str,
    cancel: &'a gio::Cancellable,
    counts: &'a Counts,
    errors: Vec<String>,
}

impl Job<'_> {
    fn failure(&mut self, uri: &str, reason: impl std::fmt::Display) {
        if self.cancel.is_cancelled() {
            return;
        }
        self.counts.failed.fetch_add(1, Relaxed);
        if self.errors.len() < 4 {
            self.errors
                .push(format!("{} — {reason}", super::super::label_for_uri(uri)));
        }
    }
    fn apply_one(&mut self, uri: &str) {
        let result = (|| -> io::Result<bool> {
            let item = stars::for_edit(self.store, uri)?;
            let edit = stars::Annotation::parse(
                item.annotation.rating,
                &format!("{}, {}", item.annotation.tags, self.tags),
            )
            .map_err(io::Error::other)?;
            if edit == item.annotation {
                return Ok(false);
            }
            if self.cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            stars::update(self.store, &item, Some(edit))?;
            Ok(true)
        })();
        match result {
            Ok(true) => {
                self.counts.updated.fetch_add(1, Relaxed);
            }
            Ok(false) => {
                self.counts.unchanged.fetch_add(1, Relaxed);
            }
            Err(e) => self.failure(uri, e),
        }
    }
    // Tagging a record creates another record in the same directory. Exclude
    // it before applying the tag, including aliases of the store on disk.
    fn skip_store(&self, folder: &gio::File, info: &gio::FileInfo, store_id: Option<&str>) -> bool {
        if info.file_type() == gio::FileType::Directory
            && (folder
                .path()
                .is_some_and(|path| path.starts_with(self.store))
                || store_id
                    .is_some_and(|id| info.attribute_string("id::file").as_deref() == Some(id)))
        {
            self.counts.unchanged.fetch_add(1, Relaxed);
            return true;
        }
        false
    }
    fn walk(&mut self, folder: &gio::File, fs: &str, depth: usize, store_id: Option<&str>) {
        if depth > 64 {
            self.failure(&folder.uri(), "Folder depth limit reached");
            return;
        }
        // A directory may have been replaced since the editor, or since
        // enumeration of its parent. Only descend into the folder we tagged.
        let record = stars::existing(self.store, &folder.uri());
        if !matches!(record, Ok(Some(ref item)) if item.is_bound() && stars::validate(item).is_ok())
        {
            self.failure(&folder.uri(), "The tagged folder is no longer available.");
            return;
        }
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let entries = match folder.enumerate_children(
            "standard::name,standard::type,standard::is-symlink,id::filesystem,id::file",
            flags,
            Some(self.cancel),
        ) {
            Ok(entries) => entries,
            Err(e) => {
                self.failure(&folder.uri(), e);
                return;
            }
        };
        while !self.cancel.is_cancelled() {
            let info = match entries.next_file(Some(self.cancel)) {
                Ok(Some(info)) => info,
                Ok(None) => break,
                Err(e) => {
                    self.failure(&folder.uri(), e);
                    break;
                }
            };
            if info.is_symlink()
                || !matches!(
                    info.file_type(),
                    gio::FileType::Regular | gio::FileType::Directory
                )
                || info.attribute_string("id::filesystem").as_deref() != Some(fs)
            {
                self.counts.unchanged.fetch_add(1, Relaxed);
                continue;
            }
            let child = entries.child(&info);
            if self.skip_store(&child, &info, store_id) {
                continue;
            }
            self.apply_one(&child.uri());
            if info.file_type() == gio::FileType::Directory && !self.cancel.is_cancelled() {
                self.walk(&child, fs, depth + 1, store_id);
            }
        }
    }
    fn recurse(&mut self, uri: &str) {
        let file = gio::File::for_uri(uri);
        let result = file.query_info(
            "standard::type,standard::is-symlink,id::filesystem,id::file",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(self.cancel),
        );
        if let Ok(info) = result
            && !info.is_symlink()
            && info.file_type() == gio::FileType::Directory
            && let Some(fs) = info
                .attribute_string("id::filesystem")
                .filter(|id| !id.is_empty())
        {
            let store_id = gio::File::for_path(self.store)
                .query_info(
                    "id::file",
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    Some(self.cancel),
                )
                .ok()
                .and_then(|info| info.attribute_string("id::file"));
            if !self.skip_store(&file, &info, store_id.as_deref()) {
                self.walk(&file, &fs, 0, store_id.as_deref())
            }
        } else {
            self.failure(uri, "Cannot verify the source folder and filesystem.")
        }
    }
}

pub(in crate::places::library) fn start(
    parent: gtk::ApplicationWindow,
    uris: Vec<String>,
    tags: String,
    recursive: bool,
) {
    glib::spawn_future_local(async move {
        let cancel = gio::Cancellable::new();
        let counts = Arc::new(Counts::default());
        let progress = (recursive || uris.len() > 64).then(|| {
            let dialog = gtk::Dialog::builder()
                .transient_for(&parent)
                .modal(true)
                .destroy_with_parent(true)
                .title("Applying tags")
                .build();
            dialog.add_button("Stop", gtk::ResponseType::Cancel);
            let label = gtk::Label::new(Some("Applying tags…"));
            dialog.content_area().append(&label);
            dialog.connect_response(glib::clone!(
                #[strong]
                cancel,
                move |d, _| {
                    cancel.cancel();
                    d.set_sensitive(false);
                }
            ));
            dialog.present();
            let id = glib::timeout_add_local(
                std::time::Duration::from_millis(200),
                glib::clone!(
                    #[strong]
                    counts,
                    move || {
                        label.set_label(&counts.summary());
                        glib::ControlFlow::Continue
                    }
                ),
            );
            (dialog, id)
        });
        let worker = cancel.clone();
        let totals = counts.clone();
        let result = gio::spawn_blocking(move || {
            let store = stars_dir();
            let mut job = Job {
                store: &store,
                counts: &totals,
                tags: &tags,
                cancel: &worker,
                errors: Vec::new(),
            };
            for uri in uris {
                if worker.is_cancelled() {
                    break;
                }
                if recursive {
                    job.recurse(&uri)
                } else {
                    job.apply_one(&uri)
                }
            }
            job.errors
        })
        .await;
        let report = progress.is_some();
        if let Some((dialog, id)) = progress {
            id.remove();
            dialog.close()
        }
        if !parent.is_visible() {
            return;
        }
        match result {
            Ok(errors) if report || !errors.is_empty() => {
                let status = if cancel.is_cancelled() {
                    "Stopped. Completed changes were kept."
                } else {
                    "Tag update"
                };
                alert(
                    &parent,
                    &format!("{status}\n{}\n{}", counts.summary(), errors.join("\n")),
                );
            }
            Err(_) => alert(
                &parent,
                "Could not complete tag changes. Check the selection before retrying.",
            ),
            _ => (),
        }
    });
}

#[test]
fn recursive_tags_skip_the_starred_store() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let store = root.join("odyssey/starred");
    let sibling = root.join("odyssey/starred-backup");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::write(sibling.join("photo"), b"test").unwrap();
    let root_uri = gio::File::for_path(root).uri();
    let counts = Counts::default();
    let mut job = Job {
        store: &store,
        tags: "Blue",
        cancel: &gio::Cancellable::new(),
        counts: &counts,
        errors: Vec::new(),
    };
    job.apply_one(&root_uri);
    job.recurse(&root_uri);
    job.recurse(&gio::File::for_path(&store).uri());
    assert!(job.errors.is_empty(), "{:?}", job.errors);
    assert_eq!(counts.unchanged.load(Relaxed), 2);
    let records = stars::all(&store).unwrap();
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|item| {
        !gio::File::for_uri(&item.uri)
            .path()
            .unwrap()
            .starts_with(&store)
    }));
}
