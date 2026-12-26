//! Event-driven disk space and selection totals. No periodic filesystem reads.
mod remote;
mod storage;

use std::{
    cell::{Cell, OnceCell, RefCell},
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

use crate::{
    Directory,
    i18n::{plural, tr},
    selection::FileSelection,
};

#[derive(Default)]
struct Pending(RefCell<Option<(gio::Cancellable, glib::JoinHandle<()>)>>);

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
        self.0.replace(Some((cancel, task)));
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
            tr("{size} available").replace("{size}", &glib::format_size(bytes))
        }
        None => tr("Free space unknown").to_string(),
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
            return tr("Size unknown").to_string();
        }
        if self.files == 0 && !recursive {
            return tr("No regular files").to_string();
        }
        let size = glib::format_size(self.bytes as u64);
        if self.skipped || self.unavailable {
            tr("{size} (partial)").replace("{size}", &size)
        } else {
            size.to_string()
        }
    }
}

fn item_count(count: u32) -> String {
    plural("{count} item", "{count} items", count as usize).replace("{count}", &count.to_string())
}

fn status_text(count: u32, selected: u64, space: &str) -> String {
    let items = if selected == 0 {
        item_count(count)
    } else {
        plural(
            // Translators: agreement depends on the number selected, not the total.
            "{selected} of {count} selected",
            "{selected} of {count} selected",
            selected as usize,
        )
        .replace("{selected}", &selected.to_string())
        .replace("{count}", &count.to_string())
    };
    // Translators: {items} is a count or selection, {space} is a free space status.
    tr("{items}, {space}")
        .replace("{items}", &items)
        .replace("{space}", space)
}

fn summary_label() -> gtk::Label {
    gtk::Label::builder()
        .css_classes(["odyssey-status"])
        .name("odyssey-summary")
        .hexpand(true)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .margin_start(8)
        .margin_end(8)
        .build()
}

// Each panel owns a different result model. Its count label goes away with
// the panel, so a late search packet cannot replace the next view's summary.
pub(super) fn show_results(host: &gtk::Box, list: Option<gtk::ListView>) {
    if let Some(previous) = host.first_child() {
        host.remove(&previous);
    }
    let Some(model) = list.and_then(|list| list.model()) else {
        return;
    };
    let label = summary_label();
    label.set_label(&item_count(model.n_items()));
    model.connect_items_changed(glib::clone!(
        #[weak]
        label,
        move |model, _, _, _| label.set_label(&item_count(model.n_items()))
    ));
    host.append(&label);
}

struct SelectionTools {
    total: gtk::Label,
    folders: gtk::ToggleButton,
}

struct Indicators {
    directory: glib::WeakRef<Directory>,
    tools: glib::WeakRef<gtk::Box>,
    summary: gtk::Label,
    storage: storage::Storage,
    space: RefCell<String>,
    read_only: gtk::Label,
    selection_tools: OnceCell<SelectionTools>,
    capacity: Pending,
    capacity_dirty: Cell<bool>,
    sizes: Pending,
}

impl Indicators {
    fn render(&self) {
        let Some(dir) = self.directory.upgrade() else {
            return;
        };
        let count = dir.n_items();
        if dir.is_trash() || dir.is_library() {
            self.summary.set_label(&item_count(count));
            return;
        }
        let selected = dir.selection_model().selection().size();
        self.summary
            .set_label(&status_text(count, selected, &self.space.borrow()));
    }

    fn reset_space(self: &Rc<Self>) {
        self.capacity.cancel();
        self.storage.update(None, false);
        let show = self.tools.upgrade().is_some_and(|t| t.is_mapped())
            && self
                .directory
                .upgrade()
                .is_some_and(|dir| dir.file().is_some() && !dir.is_trash() && !dir.is_library());
        self.storage.grid.set_visible(show);
        self.space.replace(tr("Checking space…").to_string());
        self.render();
        self.refresh_space();
    }

    fn refresh_space(self: &Rc<Self>) {
        // Don't postpone a reading indefinitely in a busy folder. A change
        // during the query queues just one follow-up after it finishes.
        if self.capacity.0.borrow().is_some() {
            self.capacity_dirty.set(true);
            return;
        }
        let Some(dir) = self.directory.upgrade() else {
            return;
        };
        let Some(folder) = dir.file() else { return };
        if dir.is_trash()
            || dir.is_library()
            || !self.tools.upgrade().is_some_and(|t| t.is_mapped())
        {
            return;
        }
        let remote = crate::inspect::remote(&folder);
        let weak = Rc::downgrade(self);
        self.capacity.start(async move |cancel| {
            let Some(state) = weak.upgrade() else { return };
            // A panel may have opened or closed during the debounce interval.
            // Always check read-only status, even if both space displays are hidden.
            let sidebar = state.storage.grid.is_mapped();
            let visible = state.summary.is_mapped() || sidebar;
            let attributes = if visible {
                "filesystem::free,filesystem::size,filesystem::used,filesystem::readonly,filesystem::type"
            } else {
                "filesystem::readonly"
            };
            state.capacity_dirty.set(false);
            drop(state);
            let info = if folder.is_native() || remote {
                #[cfg(test)]
                if visible {
                    tests::SPACE_QUERIES.set(tests::SPACE_QUERIES.get() + 1);
                }
                folder
                    .query_filesystem_info_future(attributes, glib::Priority::LOW)
                    .await
                    .ok()
            } else {
                None
            };
            // Query the root only for a visible panel on a local RAM mount.
            // Keep the active folder's read-only flag and available bytes separate.
            let system = sidebar && folder.is_native() && info.as_ref().is_some_and(storage::memory_backed);
            let drive = if system {
                gio::File::for_path(std::path::MAIN_SEPARATOR_STR)
                    .query_filesystem_info_future(attributes, glib::Priority::LOW)
                    .await
                    .ok()
                    .filter(|info| !storage::memory_backed(info))
            } else {
                None
            };
            let Some(state) = weak.upgrade() else { return };
            let Some(dir) = state.directory.upgrade() else {
                return;
            };
            if cancel.is_cancelled() || !dir.file().is_some_and(|file| file.equal(&folder)) {
                return;
            }
            state.capacity.0.take();
            if let Some(info) = &info
                && info.has_attribute(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY)
            {
                let read_only = info.boolean(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY);
                if dir.read_only() != read_only {
                    dir.set_read_only(read_only);
                }
                state.read_only.set_visible(read_only);
            }
            if visible {
                if sidebar {
                    state.storage.update(if system { drive.as_ref() } else { info.as_ref() }, system);
                }
                state.space.replace(free_space(info.as_ref()));
                state.render();
            }
            if state.capacity_dirty.get() {
                state.refresh_space();
            }
        });
    }

    fn selection(self: &Rc<Self>, recursive: bool) {
        self.sizes.cancel();
        let Some(tools) = self.tools.upgrade().filter(|tools| tools.is_mapped()) else {
            return;
        };
        let Some(directory) = self.directory.upgrade() else {
            return;
        };
        if directory.selection_model().selection().is_empty() {
            if let Some(controls) = self.selection_tools.get() {
                controls.folders.set_active(false);
                controls.folders.set_visible(false);
                controls.total.set_visible(false);
            }
            return;
        }
        // A normal folder opens without a selection. Keep the read-only
        // warning independent and insert totals ahead of the pattern menu.
        let controls = self.selection_tools.get_or_init(|| {
            let total = gtk::Label::builder()
                .css_classes(["odyssey-status"])
                .wrap(true)
                .build();
            let folders: gtk::ToggleButton = crate::tool_button(
                &tr("Include folder contents"),
                "accessories-calculator-symbolic",
            );
            folders.connect_clicked(glib::clone!(
                #[weak(rename_to = state)]
                self,
                move |button| state.selection(button.is_active())
            ));
            tools.insert_child_after(&folders, Some(&self.read_only));
            tools.insert_child_after(&total, Some(&folders));
            SelectionTools { total, folders }
        });
        controls.folders.set_active(recursive);
        controls.folders.set_visible(recursive);
        controls.total.set_visible(true);
        controls.total.set_label(&tr("Calculating…"));
        controls.total.set_tooltip_text(None);
        let total = controls.total.clone();
        let folders = controls.folders.clone();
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
                total.set_label(&tr("Size unknown"));
                return;
            };
            if let Some(sizes) = measured {
                folders.set_visible(sizes.folders);
                total.set_label(&sizes.summary(recursive));
                if sizes.files > 0 {
                    let detail = tr("Regular files counted: {files}. Total bytes: {bytes}.")
                        .replace("{files}", &sizes.files.to_string())
                        .replace("{bytes}", &sizes.bytes.to_string());
                    total.set_tooltip_text(Some(&detail));
                }
            }
        });
    }
}

pub(super) fn install(
    tools: &gtk::Box,
    directory: &Directory,
    selection: &FileSelection,
    sidebar: &gtk::Box,
) -> gtk::Label {
    let state = Rc::new(Indicators {
        directory: directory.downgrade(),
        tools: tools.downgrade(),
        summary: summary_label(),
        storage: storage::Storage::new(sidebar),
        space: RefCell::new(tr("Checking space…").to_string()),
        read_only: gtk::Label::new(Some(&tr("Read only"))),
        selection_tools: OnceCell::new(),
        capacity: Pending::default(),
        capacity_dirty: Cell::new(false),
        sizes: Pending::default(),
    });
    state.read_only.set_visible(false);
    tools.append(&state.read_only);
    tools.connect_map(glib::clone!(
        #[weak]
        state,
        move |_| {
            state.selection(false);
            state.reset_space();
        }
    ));
    tools.connect_unmap(glib::clone!(
        #[weak]
        state,
        move |_| {
            state.storage.grid.set_visible(false);
            state.capacity.cancel();
            state.sizes.cancel();
        }
    ));
    state.storage.grid.connect_map(glib::clone!(
        #[weak]
        state,
        move |_| {
            // A status-only read may have skipped the system drive.
            state.refresh_space();
        }
    ));
    state.summary.connect_map(glib::clone!(
        #[weak]
        state,
        move |_| state.reset_space()
    ));
    state.summary.connect_unmap(glib::clone!(
        #[weak]
        state,
        move |_| state.reset_space()
    ));
    directory.connect_file_notify(glib::clone!(
        #[strong]
        state,
        move |_| {
            state.read_only.set_visible(false);
            state.reset_space();
        }
    ));
    directory.connect_space_refresh(glib::clone!(
        #[strong]
        state,
        move |_| state.refresh_space()
    ));
    selection.connect_selection_changed(glib::clone!(
        #[strong]
        state,
        move |_, _, _| {
            state.render();
            state.selection(false);
        }
    ));
    let summary = state.summary.clone();
    selection.connect_items_changed(move |_, _, _, _| {
        state.render();
        state.selection(false);
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CString, fs};

    thread_local! {
        pub(super) static SPACE_QUERIES: Cell<u32> = const { Cell::new(0) };
    }

    #[test]
    fn translated_storage_counts_and_selection_use_catalog_order() {
        use crate::i18n::tests::with_catalog;

        assert_eq!(status_text(0, 0, "…"), "0 items, …");
        assert_eq!(status_text(1, 0, "…"), "1 item, …");
        assert_eq!(status_text(7, 2, "…"), "2 of 7 selected, …");
        with_catalog("de", || {
            assert_eq!(
                status_text(1, 0, &free_space(None)),
                "1 Eintrag, Freier Speicherplatz unbekannt"
            );
            assert_eq!(tr("Read only"), "Schreibgeschützt");
            assert_eq!(tr("Show Status Bar"), "Statusleiste anzeigen");
        });
        with_catalog("fr", || {
            assert_eq!(item_count(0), "0 élément");
            assert_eq!(item_count(1), "1 élément");
            assert_eq!(item_count(2), "2 éléments");
        });
        with_catalog("es", || {
            assert_eq!(status_text(7, 1, "…"), "1 de 7 seleccionado, …");
            assert_eq!(status_text(7, 2, "…"), "2 de 7 seleccionados, …");
            let full = gio::FileInfo::new();
            full.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 0);
            assert_eq!(
                free_space(Some(&full)),
                format!("Espacio disponible: {}", glib::format_size(0))
            );
            assert_eq!(free_space(None), "Espacio libre desconocido");
        });
        with_catalog("ml", || {
            assert_eq!(
                status_text(7, 2, &free_space(None)),
                "7 ഇനങ്ങളിൽ 2 എണ്ണം തിരഞ്ഞെടുത്തു, ലഭ്യമായ ഇടം അറിയില്ല"
            );
        });
    }

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn status_bar_reads_space_only_when_needed() {
        use crate::tests::{find, in_private_trash_session, summary, wait_for};

        in_private_trash_session(
            "footer::tests::status_bar_reads_space_only_when_needed",
            |home| {
                gtk::init().unwrap();
                let app = gtk::Application::builder()
                    .application_id("io.github.kochi_labs.Odyssey.StatusTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                let folder = home.join("folder");
                fs::create_dir(&folder).unwrap();
                fs::write(folder.join("file"), b"entry").unwrap();
                let directory = Directory::for_folder(&gio::File::for_path(&folder));
                let tabs =
                    crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
                let page = tabs.initial_page();
                let pane = page.pane.upcast_ref::<gtk::Widget>();
                let settle = || {
                    glib::MainContext::default()
                        .block_on(glib::timeout_future(Duration::from_millis(250)))
                };
                wait_for(|| summary(pane).ends_with(" available") && directory.is_ready());
                settle();
                let window = app.active_window().unwrap();
                let grid = find(window.upcast_ref(), &|g: &gtk::Grid| {
                    g.has_css_class("odyssey-storage")
                })
                .unwrap();
                let value = |row| {
                    grid.child_at(1, row + 1)
                        .and_downcast::<gtk::Label>()
                        .unwrap()
                        .text()
                };
                assert!(grid.is_mapped());
                for row in 0..3 {
                    assert_ne!(value(row), "—");
                }
                let check_drive = |location: &gio::File| {
                    let snapshot = |file: &gio::File| {
                        file.query_filesystem_info(
                            "filesystem::type,filesystem::size",
                            gio::Cancellable::NONE,
                        )
                        .unwrap()
                    };
                    let current = snapshot(location);
                    let (expected, name) = if storage::memory_backed(&current) {
                        (snapshot(&gio::File::for_path("/")), "System Drive")
                    } else {
                        (current, "Drive Storage")
                    };
                    assert_eq!(
                        grid.child_at(0, 0)
                            .and_downcast::<gtk::Label>()
                            .unwrap()
                            .text(),
                        name
                    );
                    assert_eq!(
                        value(0),
                        glib::format_size(
                            expected.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE)
                        )
                    );
                };
                check_drive(&gio::File::for_path(&folder));
                let bar = grid
                    .child_at(0, 4)
                    .and_downcast::<gtk::ProgressBar>()
                    .unwrap();
                assert!(bar.is_mapped());
                assert!((0.0..=1.0).contains(&bar.fraction()));
                let initial = SPACE_QUERIES.get();
                assert!(initial > 0);
                let calculator = || {
                    find(pane, &|button: &gtk::ToggleButton| {
                        button.tooltip_text().as_deref() == Some("Include folder contents")
                    })
                };
                assert!(calculator().is_none());
                directory.selection_model().select_item(0, true);
                let button = calculator().unwrap();
                assert!(summary(pane).starts_with("1 of 1 selected,"));
                directory.selection_model().unselect_all();
                assert!(!button.is_visible());
                assert!(!button.is_active());
                settle();
                assert_eq!(SPACE_QUERIES.get(), initial, "selection and idle");
                for _ in 0..20 {
                    directory.refresh_space();
                }
                settle();
                assert_eq!(SPACE_QUERIES.get(), initial + 1, "burst");
                for _ in 0..10 {
                    directory.refresh_space();
                    glib::MainContext::default()
                        .block_on(glib::timeout_future(Duration::from_millis(50)));
                }
                let busy = SPACE_QUERIES.get();
                assert!(busy > initial + 1, "continuous changes starved space reads");

                pane.activate_action("app.show-status-bar", None).unwrap();
                directory.set_status_text("Transfer failed");
                assert!(summary(pane).is_empty());
                assert!(
                    find(pane, &|l: &gtk::Label| l.is_mapped()
                        && l.text() == "Transfer failed")
                    .is_some()
                );
                assert!(
                    find(pane, &|row: &gtk::Box| row.is_mapped()
                        && row.has_css_class("od-path-bar"))
                    .is_some()
                );
                directory.refresh_space();
                settle();
                assert!(SPACE_QUERIES.get() > busy, "sidebar reads independently");
                assert_ne!(value(0), "—");
                pane.activate_action("win.toggle-places", None).unwrap();
                assert!(!grid.is_mapped());
                let hidden = SPACE_QUERIES.get();
                directory.refresh_space();
                settle();
                assert_eq!(SPACE_QUERIES.get(), hidden, "both hidden");
                pane.activate_action("app.show-status-bar", None).unwrap();
                wait_for(|| summary(pane).ends_with(" available"));

                pane.activate_action("win.toggle-places", None).unwrap();
                assert!(grid.is_mapped());

                // Build output and the private home can be on different filesystems.
                let binary = std::env::current_exe().unwrap();
                let empty = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
                let drive = gio::File::for_path(empty.path());
                directory.open(&drive);
                assert!(!summary(pane).contains("available"));
                assert_eq!(value(0), "—");
                wait_for(|| directory.is_ready() && summary(pane).ends_with(" available"));
                let space = drive
                    .query_filesystem_info(
                        "filesystem::free,filesystem::size",
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                assert_eq!(
                    summary(pane),
                    format!("0 items, {}", free_space(Some(&space)))
                );
                check_drive(&drive);
                let before = SPACE_QUERIES.get();
                pane.activate_action("win.refresh", None).unwrap();
                wait_for(|| SPACE_QUERIES.get() > before);
                directory.open(&gio::File::for_uri("odyssey-library:///starred"));
                settle();
                assert_eq!(summary(pane), "0 items");
                assert!(!grid.is_mapped());
                assert_eq!(SPACE_QUERIES.get(), before + 1);
            },
        );
    }

    #[test]
    fn missing_free_space_differs_from_a_full_filesystem() {
        let info = gio::FileInfo::new();
        assert_eq!(free_space(None), "Free space unknown");
        assert_eq!(free_space(Some(&info)), "Free space unknown");
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 0);
        assert_eq!(
            free_space(Some(&info)),
            format!("{} available", glib::format_size(0))
        );
        info.set_attribute_boolean(gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY, true);
        assert_eq!(
            free_space(Some(&info)),
            format!("{} available", glib::format_size(0))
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
