//! Event-driven disk space and selection totals. No periodic filesystem reads.
mod remote;

use std::{
    cell::Cell,
    collections::HashSet,
    ffi::{CStr, OsStr},
    os::fd::AsFd,
    os::unix::ffi::OsStrExt,
    path::Path,
    rc::Rc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fstat, lstat, open, openat, statat,
};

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
    let mut label =
        match info.filter(|info| info.has_attribute(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE)) {
            Some(info) => {
                let bytes = info.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE);
                format!("{} free", glib::format_size(bytes))
            }
            None => "Free space unknown".into(),
        };
    if info.is_some_and(|info| info.boolean(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY)) {
        label.push_str(" · Read only");
    }
    label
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
    fn measure<'a>(
        folder: &Path,
        names: impl Iterator<Item = &'a CStr>,
        recursive: bool,
        cancel: &gio::Cancellable,
    ) -> Option<Self> {
        if cancel.is_cancelled() {
            return None;
        }
        let mut total = Self::default();
        let mut pending = Vec::new();
        let mut visited = HashSet::new();
        // Check the directory identity again when we take it off the stack.
        let mut visit = |total: &mut Self, result: rustix::io::Result<Stat>| {
            match result {
                Ok(meta) if FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile => {
                    total.bytes += meta.st_size as u128;
                    total.files += 1;
                }
                Ok(meta) if FileType::from_raw_mode(meta.st_mode) == FileType::Directory => {
                    total.folders = true;
                    if recursive && visited.insert((meta.st_dev, meta.st_ino)) {
                        return Some((meta.st_dev, meta.st_ino));
                    }
                    total.skipped = true;
                }
                Ok(_) => total.skipped = true,
                Err(_) => total.unavailable = true,
            }
            None
        };
        // Resolve the user's folder once, including an explicit symlink.
        // A descriptor can be unavailable even when individual lookups work.
        #[cfg(target_os = "linux")]
        let access = OFlags::PATH;
        #[cfg(not(target_os = "linux"))]
        let access = OFlags::RDONLY;
        let parent = open(
            folder,
            access | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok();
        for name in names {
            if cancel.is_cancelled() {
                return None;
            }
            let path = || folder.join(OsStr::from_bytes(name.to_bytes()));
            let metadata = match &parent {
                Some(fd) => statat(fd, name, AtFlags::SYMLINK_NOFOLLOW),
                None => lstat(path()),
            };
            if let Some(id) = visit(&mut total, metadata) {
                let relative = match parent {
                    Some(_) => Path::new(OsStr::from_bytes(name.to_bytes())).to_owned(),
                    None => path(),
                };
                pending.push((relative, id));
            }
        }
        // Keep one anchor, regardless of depth or fan-out. Never follow a
        // replacement link or enumerate a different directory after a rename.
        let anchor = parent.as_ref().map_or(CWD, AsFd::as_fd);
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        while let Some((path, id)) = pending.pop() {
            if cancel.is_cancelled() {
                return None;
            }
            let Ok(fd) = openat(anchor, &path, flags, Mode::empty()) else {
                total.unavailable = true;
                continue;
            };
            if !fstat(&fd).is_ok_and(|s| (s.st_dev, s.st_ino) == id) {
                total.unavailable = true;
                continue;
            }
            let Ok(mut entries) = Dir::new(fd) else {
                total.unavailable = true;
                continue;
            };
            while let Some(entry) = entries.next() {
                if cancel.is_cancelled() {
                    return None;
                }
                let Ok(entry) = entry else {
                    total.unavailable = true;
                    break;
                };
                let name = entry.file_name();
                if name == c"." || name == c".." {
                    continue;
                }
                let metadata = entries
                    .fd()
                    .and_then(|fd| statat(fd, name, AtFlags::SYMLINK_NOFOLLOW));
                if let Some(child) = visit(&mut total, metadata) {
                    pending.push((path.join(OsStr::from_bytes(name.to_bytes())), child));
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
        let directory = self.directory.clone();
        let space = self.space.clone();
        self.capacity.start(async move |_| {
            let info = match &folder {
                Some(folder) if folder.is_native() || crate::inspect::remote(folder) => folder
                    .query_filesystem_info_future(
                        "filesystem::free,filesystem::readonly",
                        glib::Priority::LOW,
                    )
                    .await
                    .ok(),
                _ => None,
            };
            if let (Some(dir), Some(folder), Some(info)) =
                (directory.upgrade(), folder, info.as_ref())
                && !folder.is_native()
                && dir.file().is_some_and(|f| f.equal(&folder))
            {
                let read_only = info.boolean(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY);
                if read_only != dir.read_only() {
                    dir.set_read_only(read_only);
                }
            }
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
            let Some(dir) = directory.upgrade() else {
                return;
            };
            let measured = if let Some(folder) = dir.file().filter(crate::inspect::remote) {
                remote::measure(&dir, folder, recursive, cancel, &total).await
            } else if let Some(paths) = dir.selected_paths(&dir.selection_model().selection()) {
                gio::spawn_blocking(move || {
                    let (folder, names) = paths.basenames();
                    Sizes::measure(folder, names, recursive, &cancel)
                })
                .await
                .expect("selection measurement worker panicked")
            } else {
                total.set_label("Size unknown");
                return;
            };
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
        move |_, _, _| {
            if state.directory.upgrade().is_some_and(|d| d.is_local()) {
                state.refresh();
            } else {
                state.selection(false);
            }
        }
    ));
    selection.connect_items_changed(move |_, _, _, _| state.refresh());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CString, fs};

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
        info.set_attribute_boolean(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY, true);
        assert!(free_space(Some(&info)).ends_with("Read only"));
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
        let measure = |names: &[&CStr], recursive| {
            Sizes::measure(&root, names.iter().copied(), recursive, &cancel).unwrap()
        };
        assert_eq!(
            measure(&[c"empty"], false).summary(false),
            glib::format_size(0)
        );
        assert_eq!(measure(&[c"gone"], false).summary(false), "Size unknown");
        let selected = [c"empty", c"file", c"folder"];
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
    fn selection_totals_stay_in_the_open_folder_when_a_root_link_changes() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let other = tmp.path().join("other");
        let alias = tmp.path().join("alias");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        symlink(&root, &alias).unwrap();
        fs::write(root.join("first"), b"abc").unwrap();
        let raw = OsStr::from_bytes(b"name-\xff");
        fs::hard_link(root.join("first"), root.join(raw)).unwrap();
        symlink("first", root.join("link")).unwrap();
        fs::write(other.join(raw), b"different").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/item"), b"original").unwrap();
        symlink(".", other.join("sub")).unwrap();
        let selected = [c"sub", c"first", c"name-\xff", c"link", c"missing"];
        let names = selected.into_iter().inspect(|name| {
            if name.to_bytes() == raw.as_bytes() {
                fs::remove_file(&alias).unwrap();
                symlink(&other, &alias).unwrap();
            }
        });
        let totals = Sizes::measure(&alias, names, true, &gio::Cancellable::new()).unwrap();
        assert_eq!((totals.files, totals.bytes), (3, 14));
        assert!(totals.skipped && totals.unavailable);
    }

    #[test]
    fn large_selection_can_be_cancelled_between_files() {
        let file = std::env::current_exe().unwrap();
        let size = fs::metadata(&file).unwrap().len();
        let folder = file.parent().unwrap();
        let name = CString::new(file.file_name().unwrap().as_bytes()).unwrap();
        let names = std::iter::repeat_n(name.as_c_str(), 100_000);
        let cancel = gio::Cancellable::new();
        let measured = Sizes::measure(folder, names.clone(), false, &cancel).unwrap();
        assert_eq!(measured.files, 100_000);
        assert_eq!(measured.bytes, u128::from(size) * 100_000);
        let mut seen = 0;
        let interrupted = names.inspect(|_| {
            seen += 1;
            if seen == 5 {
                cancel.cancel();
            }
        });
        assert!(Sizes::measure(folder, interrupted, false, &cancel).is_none());
        assert_eq!(seen, 5);
    }
}
