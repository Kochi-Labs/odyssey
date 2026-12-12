//! Event-driven disk space and selection totals. No periodic filesystem reads.
use std::{
    cell::Cell, collections::HashSet, fs, os::unix::fs::MetadataExt, path::PathBuf, rc::Rc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*};

use crate::{Directory, selection::FileSelection};

#[derive(Default)]
struct Pending(Cell<Option<(gio::Cancellable, glib::JoinHandle<()>)>>);

impl Pending {
    fn cancel(&self) {
        if let Some((cancel, task)) = self.0.take() {
            cancel.cancel();
            task.abort();
        }
    }

    fn start(&self, read: impl AsyncFnOnce(gio::Cancellable) + 'static) {
        self.cancel();
        let cancel = gio::Cancellable::new();
        let worker = cancel.clone();
        let task = glib::spawn_future_local(async move {
            // Collapse a burst of selection edits or monitor events before
            // snapshotting names, especially after Select All.
            glib::timeout_future(Duration::from_millis(100)).await;
            read(worker).await;
        });
        self.0.set(Some((cancel, task)));
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn free_space(info: Option<&gio::FileInfo>) -> String {
    match info.filter(|info| info.has_attribute(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE)) {
        Some(info) => {
            let bytes = info.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE);
            format!("{} free", glib::format_size(bytes))
        }
        None => "Free space unknown".into(),
    }
}

#[derive(Default, Debug)]
struct Sizes {
    bytes: u128,
    files: u64,
    folders: bool,
    skipped: bool,
    unavailable: bool,
}

impl Sizes {
    fn measure(
        paths: impl Iterator<Item = PathBuf>,
        recursive: bool,
        cancel: &gio::Cancellable,
    ) -> Option<Self> {
        let mut total = Self::default();
        let mut pending = Vec::new();
        let mut visited = HashSet::new();
        let mut visit = |total: &mut Self, path: PathBuf, pending: &mut Vec<PathBuf>| {
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    total.bytes += u128::from(meta.len());
                    total.files += 1;
                }
                Ok(meta) if meta.is_dir() => {
                    total.folders = true;
                    if recursive && visited.insert((meta.dev(), meta.ino())) {
                        pending.push(path);
                    } else {
                        total.skipped = true;
                    }
                }
                Ok(_) => total.skipped = true,
                Err(_) => total.unavailable = true,
            }
        };
        for path in paths {
            if cancel.is_cancelled() {
                return None;
            }
            visit(&mut total, path, &mut pending);
        }
        while let Some(folder) = pending.pop() {
            if cancel.is_cancelled() {
                return None;
            }
            let Ok(entries) = fs::read_dir(folder) else {
                total.unavailable = true;
                continue;
            };
            for entry in entries {
                if cancel.is_cancelled() {
                    return None;
                }
                match entry {
                    Ok(entry) => visit(&mut total, entry.path(), &mut pending),
                    Err(_) => total.unavailable = true,
                }
            }
        }
        Some(total)
    }

    fn summary(&self, recursive: bool) -> String {
        if self.bytes > u128::from(u64::MAX) || self.files == 0 && self.unavailable {
            return "Size unknown".into();
        }
        if self.files == 0 && !recursive {
            return "No regular files".into();
        }
        let size = glib::format_size(self.bytes as u64);
        if self.skipped || self.unavailable {
            format!("{size} (partial)")
        } else {
            size.to_string()
        }
    }
}

struct Indicators {
    directory: glib::WeakRef<Directory>,
    space: gtk::Label,
    total: gtk::Label,
    folders: gtk::ToggleButton,
    capacity: Pending,
    sizes: Pending,
}

impl Indicators {
    fn refresh(&self) {
        self.selection(false);
        if !self.space.is_mapped() {
            return;
        }
        let folder = self.directory.upgrade().and_then(|dir| dir.file());
        let space = self.space.clone();
        self.capacity.start(async move |_| {
            let info = match folder {
                Some(folder) if folder.is_native() => folder
                    .query_filesystem_info_future(
                        gio::FILE_ATTRIBUTE_FILESYSTEM_FREE,
                        glib::Priority::LOW,
                    )
                    .await
                    .ok(),
                _ => None,
            };
            space.set_label(&free_space(info.as_ref()));
        });
    }

    fn selection(&self, recursive: bool) {
        self.sizes.cancel();
        if !self.space.is_mapped() {
            return;
        }
        self.folders.set_active(recursive);
        self.folders.set_visible(recursive);
        let Some(directory) = self.directory.upgrade() else {
            return;
        };
        let selection = directory.selection_model();
        let empty = selection.selection().is_empty();
        self.total.set_visible(!empty);
        if empty {
            return;
        }
        self.total.set_label("Calculating…");
        self.total.set_tooltip_text(None);
        let total = self.total.clone();
        let folders = self.folders.clone();
        let directory = self.directory.clone();
        self.sizes.start(async move |cancel| {
            let paths = directory
                .upgrade()
                .and_then(|dir| dir.selected_paths(&dir.selection_model().selection()));
            let Some(paths) = paths else {
                total.set_label("Size unknown");
                return;
            };
            let measured = gio::spawn_blocking(move || Sizes::measure(paths, recursive, &cancel))
                .await
                .expect("selection measurement worker panicked");
            if let Some(sizes) = measured {
                folders.set_visible(sizes.folders);
                total.set_label(&sizes.summary(recursive));
                if sizes.files > 0 {
                    total.set_tooltip_text(Some(&format!(
                        "Regular files counted: {}. Total bytes: {}.",
                        sizes.files, sizes.bytes
                    )));
                }
            }
        });
    }
}

pub(super) fn install(footer: &gtk::Box, directory: &Directory, selection: &FileSelection) {
    let label = || {
        gtk::Label::builder()
            .css_classes(["odyssey-status"])
            .margin_end(16)
            .wrap(true)
            .build()
    };
    let state = Rc::new(Indicators {
        directory: directory.downgrade(),
        space: label(),
        total: label(),
        folders: crate::tool_button("Include folder contents", "accessories-calculator-symbolic"),
        capacity: Pending::default(),
        sizes: Pending::default(),
    });
    state.space.set_label("Checking space…");
    state.folders.set_visible(false);
    state.total.set_visible(false);
    footer.append(&state.folders);
    footer.append(&state.total);
    footer.append(&state.space);
    state.folders.connect_clicked(glib::clone!(
        #[weak]
        state,
        move |button| state.selection(button.is_active())
    ));
    state.space.connect_map(glib::clone!(
        #[weak]
        state,
        move |_| state.refresh()
    ));
    state.space.connect_unmap(glib::clone!(
        #[weak]
        state,
        move |_| {
            state.capacity.cancel();
            state.sizes.cancel();
        }
    ));
    directory.connect_file_notify(glib::clone!(
        #[strong]
        state,
        move |_| {
            state.space.set_label("Checking space…");
            state.refresh();
        }
    ));
    selection.connect_selection_changed(glib::clone!(
        #[strong]
        state,
        move |_, _, _| state.refresh()
    ));
    selection.connect_items_changed(move |_, _, _, _| state.refresh());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_free_space_differs_from_a_full_filesystem() {
        let info = gio::FileInfo::new();
        assert_eq!(free_space(None), "Free space unknown");
        assert_eq!(free_space(Some(&info)), "Free space unknown");
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 0);
        assert_eq!(
            free_space(Some(&info)),
            format!("{} free", glib::format_size(0))
        );
    }

    #[test]
    fn mixed_selection_skips_links_and_only_walks_folders_on_request() {
        let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-size-XXXXXX")).unwrap();
        let file = root.join("file");
        let empty = root.join("empty");
        let folder = root.join("folder");
        fs::write(&file, b"abc").unwrap();
        fs::write(&empty, []).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(".child"), b"contents").unwrap();
        std::os::unix::fs::symlink(&root, folder.join("loop")).unwrap();
        std::os::unix::fs::symlink(&file, folder.join("link")).unwrap();
        let cancel = gio::Cancellable::new();
        let measure = |paths: &[&PathBuf], recursive| {
            Sizes::measure(paths.iter().copied().cloned(), recursive, &cancel).unwrap()
        };
        assert_eq!(
            measure(&[&empty], false).summary(false),
            glib::format_size(0)
        );
        assert_eq!(
            measure(&[&root.join("gone")], false).summary(false),
            "Size unknown"
        );
        let selected = [&empty, &file, &folder];
        let initial = measure(&selected, false);
        assert_eq!((initial.files, initial.bytes), (2, 3));
        assert!(initial.folders);
        assert_eq!(
            initial.summary(false),
            format!("{} (partial)", glib::format_size(3))
        );
        let recursive = measure(&selected, true);
        assert_eq!((recursive.files, recursive.bytes), (3, 11));
        assert!(recursive.skipped);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn large_selection_can_be_cancelled_between_files() {
        let file = std::env::current_exe().unwrap();
        let size = fs::metadata(&file).unwrap().len();
        let paths = std::iter::repeat_n(file, 100_000);
        let cancel = gio::Cancellable::new();
        let measured = Sizes::measure(paths.clone(), false, &cancel).unwrap();
        assert_eq!(measured.files, 100_000);
        assert_eq!(measured.bytes, u128::from(size) * 100_000);
        let mut seen = 0;
        let interrupted = paths.inspect(|_| {
            seen += 1;
            if seen == 5 {
                cancel.cancel();
            }
        });
        assert!(Sizes::measure(interrupted, false, &cancel).is_none());
        assert_eq!(seen, 5);
    }
}
