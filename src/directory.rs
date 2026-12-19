mod changes;
mod grouping;
#[cfg(test)]
mod grouping_tests;
mod matcher;
mod monitor;
#[cfg(test)]
mod sort_tests;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::{CStr, OsStr},
    ops::Range,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*, subclass::prelude::*};

#[cfg(test)]
use crate::scan::scan;
use crate::scan::{Entry, RemoteListing, SortKey, SortOrder, SortValues, resort, scan_sorted};
use crate::selection::FileSelection;
pub(super) use changes::NameEdit;
use changes::{Changes, affected_hard_links, link_target_changed, linked_manifest, reconcile};
pub(crate) use grouping::GroupBy;
use grouping::Groups;
pub(crate) use matcher::FilenameMatcher;

pub(crate) const REMOTE_DETAILS: &str = "odyssey::remote-details";
pub(crate) const GROUP_HEADING: &str = "odyssey::group-heading";

// Keep filenames in sorted order. GTK requests FileInfo objects only for the
// rows it needs, and gets the same object while another consumer holds it.
#[derive(Default)]
pub(super) struct Rows {
    snapshot: Arc<Snapshot>,
    visible: VisibleRows,
}

// Keep keys aligned with the exact entries they describe across worker and
// filter changes. Flat name order retains no size or timestamp array.
#[derive(Default)]
struct Snapshot {
    entries: Vec<Entry>,
    values: SortValues,
    order: SortOrder,
    groups: Option<Groups>,
}

impl Snapshot {
    fn remote_fields(&self) -> impl Iterator<Item = (SortKey, &SortValues)> {
        let sort = matches!(self.order.key, SortKey::Size | SortKey::Modified)
            .then_some((self.order.key, &self.values));
        let group = self
            .groups
            .as_ref()
            .and_then(|g| g.times.as_ref())
            .map(|times| (SortKey::Modified, times));
        sort.into_iter().chain(group)
    }

    fn fill_remote_fields(&self, info: &gio::FileInfo, index: usize) {
        for (key, values) in self.remote_fields() {
            if let Some((value, nanos)) = values.get(index) {
                match key {
                    SortKey::Size => info.set_size(value),
                    SortKey::Modified => {
                        info.set_attribute_uint64("time::modified", value as u64);
                        info.set_attribute_uint32("time::modified-nsec", nanos);
                        info.set_attribute_uint32("time::modified-usec", nanos / 1000);
                    }
                    _ => {}
                }
            }
        }
    }

    fn needs_rebind(&self, info: &gio::FileInfo, index: usize) -> bool {
        let mut missing = false;
        for (key, values) in self.remote_fields() {
            let old = key.value_from_info(info, info.file_type());
            if old != values.get(index) {
                if old.is_some() || info.boolean(REMOTE_DETAILS) {
                    return true;
                }
                missing = true;
            }
        }
        // GTK prebinds rows outside the viewport. Seeding a missing
        // field there avoids rebuilding a whole page for an unseen label.
        if missing {
            self.fill_remote_fields(info, index);
        }
        false
    }
}

#[cfg(test)]
impl Snapshot {
    fn names(entries: Vec<Entry>) -> Arc<Self> {
        Arc::new(Self {
            entries,
            ..Self::default()
        })
    }
}

// Freeze the chosen names before the destination chooser opens. One buffer
// preserves raw Unix bytes without retaining the entire directory or allocating
// an absolute path per row on GTK's thread. Only the worker expands each path.
pub(super) struct SelectedPaths {
    folder: PathBuf,
    names: Vec<u8>,
    cursor: usize,
    remaining: usize,
}

impl SelectedPaths {
    // Borrow the packed names directly for directory-relative metadata reads.
    pub(super) fn basenames(&self) -> (&Path, impl Iterator<Item = &CStr>) {
        let mut bytes = &self.names[self.cursor..];
        let names = std::iter::from_fn(move || {
            let name = CStr::from_bytes_until_nul(bytes).ok()?;
            bytes = &bytes[name.to_bytes_with_nul().len()..];
            Some(name)
        });
        (&self.folder, names)
    }
}

impl Iterator for SelectedPaths {
    type Item = PathBuf;

    fn next(&mut self) -> Option<PathBuf> {
        let bytes = &self.names[self.cursor..];
        let end = bytes.iter().position(|&byte| byte == 0)?;
        let path = self.folder.join(OsStr::from_bytes(&bytes[..end]));
        self.cursor += end + 1;
        self.remaining -= 1;
        Some(path)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for SelectedPaths {}

enum VisibleRows {
    Range(Range<usize>),
    Split(Range<usize>, Range<usize>),
    Indexed(Vec<usize>),
    Grouped {
        indices: Vec<usize>,
        positions: Vec<usize>,
        headings: HashMap<usize, Arc<str>>,
    },
}

impl Default for VisibleRows {
    fn default() -> Self {
        Self::Range(0..0)
    }
}

impl VisibleRows {
    // A single hidden group can split even a very large sorted folder into
    // two visible runs. Both directions of lookup stay constant-time.
    fn from_positions(positions: impl Iterator<Item = usize>) -> Self {
        fn next_run(
            positions: &mut std::iter::Peekable<impl Iterator<Item = usize>>,
        ) -> Option<Range<usize>> {
            let start = positions.next()?;
            let mut end = start + 1;
            while positions.next_if_eq(&end).is_some() {
                end += 1;
            }
            Some(start..end)
        }

        let mut positions = positions.peekable();
        let Some(first) = next_run(&mut positions) else {
            return Self::default();
        };
        let Some(second) = next_run(&mut positions) else {
            return Self::Range(first);
        };
        if positions.peek().is_none() {
            return Self::Split(first, second);
        }
        Self::Indexed(first.chain(second).chain(positions).collect())
    }

    fn heading(&self, position: usize) -> Option<&str> {
        match self {
            Self::Grouped { headings, .. } => headings.get(&position).map(AsRef::as_ref),
            _ => None,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Range(range) => range.len(),
            Self::Split(first, second) => first.len() + second.len(),
            Self::Indexed(indices) | Self::Grouped { indices, .. } => indices.len(),
        }
    }

    fn entry_index(&self, position: usize) -> Option<usize> {
        match self {
            Self::Range(range) => (position < range.len()).then(|| range.start + position),
            Self::Split(first, second) => {
                if position < first.len() {
                    Some(first.start + position)
                } else {
                    let offset = position - first.len();
                    (offset < second.len()).then(|| second.start + offset)
                }
            }
            Self::Indexed(indices) | Self::Grouped { indices, .. } => {
                indices.get(position).copied()
            }
        }
    }

    fn position(&self, entry_index: usize) -> Option<usize> {
        match self {
            Self::Range(range) => range
                .contains(&entry_index)
                .then(|| entry_index - range.start),
            Self::Split(first, second) => {
                if first.contains(&entry_index) {
                    Some(entry_index - first.start)
                } else {
                    second
                        .contains(&entry_index)
                        .then(|| first.len() + (entry_index - second.start))
                }
            }
            Self::Indexed(indices) => indices.binary_search(&entry_index).ok(),
            Self::Grouped { positions, .. } => positions
                .get(entry_index)
                .copied()
                .filter(|&i| i != usize::MAX),
        }
    }
}

impl Rows {
    pub(super) fn shares_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.snapshot, &other.snapshot)
    }

    // Filters can change order and visibility, but the snapshot index stays stable.
    pub(super) fn position_in(&self, position: u32, other: &Self) -> Option<u32> {
        debug_assert!(self.shares_snapshot(other));
        let index = self.visible.entry_index(position as usize)?;
        other.visible.position(index).map(|i| i as u32)
    }

    pub(super) fn at(&self, index: usize) -> Option<&Entry> {
        self.visible
            .entry_index(index)
            .map(|i| &self.snapshot.entries[i])
    }
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Directory)]
    pub struct Directory {
        #[property(get, nullable)]
        pub(super) file: RefCell<Option<gio::File>>,
        #[property(get)]
        pub(super) status: RefCell<String>,
        pub(super) rows: RefCell<Rows>,
        pub(super) selection: glib::WeakRef<FileSelection>,
        pub(super) next_cache_sweep: Cell<usize>,
        pub(super) objects: RefCell<HashMap<PathBuf, glib::WeakRef<gio::FileInfo>>>,
        pub(super) remote: Cell<bool>,
        pub(super) checked: Cell<Option<std::time::Instant>>,
        #[property(get, set)]
        pub(super) read_only: Cell<bool>,
        pub(super) location: RefCell<Weak<crate::places::Location>>,
        pub(super) hidden: Cell<bool>,
        #[property(get, set = Self::set_filter_text)]
        pub(super) filter_text: RefCell<String>,
        pub(super) matcher: RefCell<Option<Box<FilenameMatcher>>>,
        pub(super) sort: Cell<SortOrder>,
        pub(super) group: Cell<GroupBy>,
        pub(super) sort_requested: Cell<bool>,
        pub(super) error: Cell<bool>,
        pub(super) ready: Cell<bool>,
        pub(super) linked_manifest: Cell<bool>,
        pub(super) monitor: RefCell<Option<monitor::Watch>>,
        pub(super) scan: RefCell<Option<gio::Cancellable>>,
        pub(super) warmup: RefCell<Option<gio::Cancellable>>,
        pub(super) refresh: RefCell<Option<glib::JoinHandle<()>>>,
        pub(super) changes: RefCell<Changes>,
    }

    impl Directory {
        fn set_filter_text(&self, text: String) {
            if *self.filter_text.borrow() != text {
                let next = (!text.is_empty()).then(|| Box::new(FilenameMatcher::new(&text)));
                let narrows = self
                    .matcher
                    .borrow()
                    .as_ref()
                    .zip(next.as_ref())
                    .is_some_and(|(previous, next)| next.refines(previous));
                self.matcher.replace(next);
                self.filter_text.replace(text);
                self.obj().refilter(narrows);
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Directory {
        const NAME: &'static str = "OdysseyDirectory";
        type Type = super::Directory;
        type Interfaces = (gio::ListModel,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for Directory {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNAL: std::sync::OnceLock<[glib::subclass::Signal; 3]> =
                std::sync::OnceLock::new();
            SIGNAL.get_or_init(|| {
                [
                    glib::subclass::Signal::builder("sort-applied").build(),
                    glib::subclass::Signal::builder("leaving").build(),
                    glib::subclass::Signal::builder("navigation-cancelled").build(),
                ]
            })
        }

        fn dispose(&self) {
            self.obj().stop();
        }
    }

    impl ListModelImpl for Directory {
        fn item_type(&self) -> glib::Type {
            gio::FileInfo::static_type()
        }

        fn n_items(&self) -> u32 {
            self.rows.borrow().visible.len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let rows = self.rows.borrow();
            let entry = rows.at(position as usize)?;
            let heading = rows.visible.heading(position as usize);
            let mut objects = self.objects.borrow_mut();
            if let Some(info) = objects.get(entry.name()).and_then(glib::WeakRef::upgrade)
                && entry.kind == info.file_type()
                && info.is_hidden() == entry.hidden
                && info.display_name().as_str() == entry.display_name()
                && info.attribute_string(GROUP_HEADING).as_deref() == heading
            {
                return Some(info.upcast());
            }
            let info = gio::FileInfo::new();
            info.set_name(entry.name());
            info.set_display_name(entry.display_name());
            info.set_file_type(entry.file_type());
            info.set_is_hidden(entry.hidden);
            if self.remote.get() {
                // Presence marks a remote row. The value records whether
                // the detail view has requested this row's fields yet.
                info.set_attribute_boolean(REMOTE_DETAILS, false);
                entry.fill_remote_info(&info);
                let index = rows.visible.entry_index(position as usize)?;
                rows.snapshot.fill_remote_fields(&info, index);
            }
            if let Some(label) = heading {
                info.set_attribute_string(GROUP_HEADING, label);
            }
            let child = self.file.borrow().as_ref()?.child(entry.name());
            info.set_attribute_object("standard::file", &child);
            // A long scroll can visit every row without republishing the model.
            // Sweep in proportion to the number of objects still held by clients.
            if objects.len() >= self.next_cache_sweep.get().max(512) {
                objects.retain(|_, weak| weak.upgrade().is_some());
                self.next_cache_sweep.set(objects.len().saturating_mul(2));
            }
            objects.insert(entry.name().to_owned(), info.downgrade());
            Some(info.upcast())
        }
    }
}

glib::wrapper! {
    pub struct Directory(ObjectSubclass<imp::Directory>) @implements gio::ListModel;
}

impl Directory {
    pub fn for_folder(folder: &gio::File) -> Self {
        let directory: Self = glib::Object::new();
        if Self::network_folder(folder) {
            // A new page has no prior listing. Wait for its Location so a
            // first mount can use that window's authentication and Cancel UI.
            directory.imp().file.replace(Some(folder.clone()));
            directory.imp().remote.set(true);
            directory.set_status_text("Loading…");
        } else {
            directory.open(folder);
        }
        directory
    }

    fn network_folder(folder: &gio::File) -> bool {
        ["dav", "davs", "sftp", "smb"]
            .iter()
            .any(|scheme| folder.has_uri_scheme(scheme))
    }

    pub(crate) fn attach_location(&self, location: &Rc<crate::places::Location>) {
        self.imp().location.replace(Rc::downgrade(location));
        if self.imp().remote.get()
            && !self.is_ready()
            && self.imp().scan.borrow().is_none()
            && let Some(folder) = self.file()
        {
            location.open_file(folder);
        }
    }

    pub(crate) fn mark_stale(&self) {
        self.stop_io();
        self.imp().ready.set(false);
        self.imp().error.set(true);
        self.set_status_text(
            "Offline or inaccessible. Listing may be stale. Retry with Ctrl+L or F5.",
        );
    }

    pub(super) fn selection_model(&self) -> FileSelection {
        let weak = &self.imp().selection;
        weak.upgrade().unwrap_or_else(|| {
            let selection = FileSelection::for_directory(self);
            weak.set(Some(&selection));
            selection
        })
    }

    // Match the same display names the view presents. Record whole runs in
    // one operation and preserve the original raw paths behind those rows.
    pub(super) fn matching_rows(&self, matches: impl Fn(&str) -> bool) -> gtk::Bitset {
        let rows = self.imp().rows.borrow();
        let hits = gtk::Bitset::new_empty();
        let mut first = None;
        let count = rows.visible.len() as u32;
        for i in 0..count {
            if matches(rows.at(i as usize).unwrap().display_name()) {
                first.get_or_insert(i);
            } else if let Some(start) = first.take() {
                hits.add_range(start, i - start);
            }
        }
        if let Some(start) = first {
            hits.add_range(start, count - start);
        }
        hits
    }

    pub fn file_at(&self, position: u32) -> Option<gio::File> {
        let rows = self.imp().rows.borrow();
        Some(self.file()?.child(rows.at(position as usize)?.name()))
    }

    // A just-created child can be hidden by the filename filter or by .hidden.
    // Search the compact snapshot directly without creating a GFile for each row.
    pub(super) fn find_child(&self, name: &Path) -> Option<(bool, Option<u32>)> {
        let rows = self.imp().rows.borrow();
        let i = rows
            .snapshot
            .entries
            .iter()
            .position(|e| e.name() == name)?;
        Some((
            rows.snapshot.entries[i].hidden,
            rows.visible.position(i).map(|p| p as u32),
        ))
    }

    // One pass through the compact snapshot serves the whole request, even
    // when a desktop client asks to reveal thousands of files together.
    pub(super) fn requested_rows(&self, names: &HashSet<PathBuf>) -> (gtk::Bitset, bool) {
        let rows = self.imp().rows.borrow();
        let positions = gtk::Bitset::new_empty();
        let mut hidden = false;
        for (i, entry) in rows.snapshot.entries.iter().enumerate() {
            if names.contains(entry.name()) {
                hidden |= entry.hidden;
                if let Some(pos) = rows.visible.position(i) {
                    positions.add(pos as u32);
                }
            }
        }
        (positions, hidden)
    }

    pub(super) fn refresh(&self) {
        let Some(folder) = self.file() else { return };
        if self.imp().remote.get()
            && let Some(location) = self.imp().location.borrow().upgrade()
        {
            location.open_file(folder);
            return;
        }
        if crate::places::library::title(&folder).is_some() {
            // Collections refresh their own model in response to the same action.
            return;
        }
        if self.has_error() {
            // Reopen the location to retry monitor setup as well as enumeration.
            self.open(&folder);
            return;
        }
        self.mark_rescan();
        if self.imp().warmup.borrow().is_none() {
            self.schedule_refresh();
        }
    }

    fn mark_rescan(&self) {
        let state = self.imp();
        let mut changes = state.changes.borrow_mut();
        changes.rescan = true;
        if state.remote.get() {
            changes.remote_change = Some(std::time::Instant::now());
        }
        // Rebind live rows even if only their size or timestamp changed.
        changes.names.extend(
            state
                .objects
                .borrow()
                .iter()
                .filter_map(|(name, info)| info.upgrade().map(|_| name.clone())),
        );
    }

    // A mapped pane returning to the foreground gets one bounded refresh.
    // No polling while visible, hidden or disconnected.
    pub(crate) fn refresh_on_return(&self) {
        let state = self.imp();
        if state.remote.get()
            && state.ready.get()
            && state.scan.borrow().is_none()
            && state
                .checked
                .get()
                .is_some_and(|time| time.elapsed() >= Duration::from_secs(5))
        {
            self.refresh_if_unmonitored();
        }
    }

    pub(super) fn refresh_if_unmonitored(&self) {
        if (self.imp().remote.get() || self.imp().monitor.borrow().is_none())
            && !self.is_library()
            && !self.has_error()
        {
            self.mark_rescan();
            self.schedule_refresh();
        }
    }

    pub(super) fn may_open(&self, position: u32) -> bool {
        self.imp()
            .rows
            .borrow()
            .at(position as usize)
            .is_some_and(|e| !e.read_denied)
    }

    pub(super) fn child_folder(&self, position: u32) -> Option<gio::File> {
        let rows = self.imp().rows.borrow();
        let entry = rows.at(position as usize)?;
        // Selection may trigger previews, so never traverse a link automatically.
        if entry.kind != gio::FileType::Directory || entry.is_symlink || entry.read_denied {
            return None;
        }
        Some(self.file()?.child(entry.name()))
    }

    pub(super) fn is_symlink_at(&self, position: u32) -> bool {
        self.imp()
            .rows
            .borrow()
            .at(position as usize)
            .is_some_and(|e| e.is_symlink)
    }

    pub(super) fn can_duplicate(&self, selected: &gtk::Bitset) -> bool {
        let Some((iter, first)) = gtk::BitsetIter::init_first(selected) else {
            return false;
        };
        let rows = self.imp().rows.borrow();
        std::iter::once(first).chain(iter).all(|i| {
            rows.at(i as usize).is_some_and(|e| {
                e.is_symlink
                    || matches!(
                        e.file_type(),
                        gio::FileType::Regular | gio::FileType::Directory
                    )
            })
        })
    }

    pub(super) fn is_regular_file_at(&self, position: u32) -> bool {
        self.imp()
            .rows
            .borrow()
            .at(position as usize)
            .is_some_and(|entry| entry.kind == gio::FileType::Regular && !entry.is_symlink)
    }

    pub(super) fn selected_paths(&self, selected: &gtk::Bitset) -> Option<SelectedPaths> {
        self.snapshot_names(selected, self.local_path()?, |_| {})
    }

    // A GVfs mount can expose a FUSE path even for a non-native URI.
    pub(super) fn is_local(&self) -> bool {
        self.imp()
            .file
            .borrow()
            .as_ref()
            .is_some_and(|f| f.is_native())
    }

    pub(super) fn local_path(&self) -> Option<PathBuf> {
        self.file().filter(|file| file.is_native())?.path()
    }

    pub(super) fn bind_local_actions(&self, group: &gio::SimpleActionGroup) {
        self.watch_folder(glib::clone!(
            #[weak]
            group,
            move |directory| {
                let enabled = directory.is_local();
                for name in group.list_actions() {
                    if let Some(action) = group
                        .lookup_action(&name)
                        .and_downcast::<gio::SimpleAction>()
                    {
                        action.set_enabled(enabled);
                    }
                }
            }
        ));
    }

    pub(super) fn is_trash(&self) -> bool {
        self.imp()
            .file
            .borrow()
            .as_ref()
            .is_some_and(|file| file.has_uri_scheme("trash"))
    }

    pub(super) fn is_library(&self) -> bool {
        self.imp()
            .file
            .borrow()
            .as_ref()
            .and_then(crate::places::library::title)
            .is_some()
    }

    // Consume only already loaded metadata. A large selection must not
    // materialize a FileInfo or request remote attributes for every row.
    pub(crate) fn visit_selected(
        &self,
        selected: &gtk::Bitset,
        mut visit: impl FnMut(&Path, gio::FileType, Option<u64>),
    ) {
        let Some((iter, first)) = gtk::BitsetIter::init_first(selected) else {
            return;
        };
        let state = self.imp();
        let rows = state.rows.borrow();
        let objects = state.objects.borrow();
        for position in std::iter::once(first).chain(iter) {
            let Some(index) = rows.visible.entry_index(position as usize) else {
                continue;
            };
            let entry = &rows.snapshot.entries[index];
            let kind = if entry.is_symlink {
                gio::FileType::SymbolicLink
            } else {
                entry.file_type()
            };
            let sorted = (rows.snapshot.order.key == SortKey::Size)
                .then(|| rows.snapshot.values.get(index))
                .flatten();
            let size = sorted
                .map(|(bytes, _)| bytes)
                .or_else(|| entry.remote_size())
                .or_else(|| {
                    let info = objects.get(entry.name())?.upgrade()?;
                    info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
                        .then(|| info.size())
                });
            visit(entry.name(), kind, size.and_then(|n| n.try_into().ok()));
        }
    }

    pub(super) fn selected_trash_keys(
        &self,
        selected: &gtk::Bitset,
    ) -> Option<(SelectedPaths, Vec<Option<crate::trash::Generation>>)> {
        let file = self.file()?;
        if !file.has_uri_scheme("trash") || file.parent().is_some() {
            return None;
        }
        let mut generations = Vec::with_capacity(selected.size() as usize);
        let keys = self.snapshot_names(selected, PathBuf::new(), |entry| {
            generations.push(entry.generation())
        })?;
        Some((keys, generations))
    }

    fn snapshot_names(
        &self,
        selected: &gtk::Bitset,
        folder: PathBuf,
        mut observe: impl FnMut(&Entry),
    ) -> Option<SelectedPaths> {
        let (iter, first) = gtk::BitsetIter::init_first(selected)?;
        let rows = self.imp().rows.borrow();
        let mut names = Vec::new();
        for position in std::iter::once(first).chain(iter) {
            let entry = rows.at(position as usize)?;
            observe(entry);
            names.extend_from_slice(entry.name().as_os_str().as_bytes());
            names.push(0);
        }
        Some(SelectedPaths {
            folder,
            names,
            cursor: 0,
            remaining: selected.size() as usize,
        })
    }

    pub fn watch_folder(&self, update: impl Fn(&Self) + 'static) {
        update(self);
        self.connect_file_notify(update);
    }

    pub(super) fn sort_order(&self) -> SortOrder {
        self.imp().sort.get()
    }

    pub(super) fn sort_by(&self, key: SortKey) -> SortOrder {
        if self.is_library() || key == SortKey::Deleted && !self.is_trash() {
            return self.sort_order();
        }
        let state = self.imp();
        let order = self.sort_order().activate(key);
        state.sort.set(order);
        self.reorder();
        order
    }

    pub(crate) fn group_by(&self, choice: GroupBy) {
        if !self.is_library() && self.imp().group.replace(choice) != choice {
            self.reorder();
        }
    }

    fn reorder(&self) {
        let state = self.imp();
        state.sort_requested.set(true);
        if let Some(task) = state.refresh.take() {
            task.abort();
        }
        if state.warmup.borrow().is_some() {
            // Trash registers its monitor before scanning with the latest order.
            return;
        }
        let active = state.scan.borrow().clone();
        if let Some(active) = active {
            // Its completion returns any monitor edits to the pending journal
            // before starting the replacement worker.
            active.cancel();
        } else {
            self.start_scan();
        }
    }

    #[cfg(test)]
    pub(super) fn pending_read(&self) -> (gio::Cancellable, gio::Cancellable) {
        let state = self.imp();
        (
            state.scan.borrow().clone().expect("pending scan"),
            state
                .monitor
                .borrow()
                .as_ref()
                .expect("active monitor")
                .token
                .clone(),
        )
    }

    pub(super) fn stop(&self) {
        let state = self.imp();
        if let Some(location) = state.location.borrow().upgrade() {
            location.cancel();
        }
        self.stop_io();
    }

    fn stop_io(&self) {
        let state = self.imp();
        if let Some(task) = state.refresh.take() {
            task.abort();
        }
        if let Some(monitor) = state.monitor.take() {
            monitor.cancel();
        }
        if let Some(warmup) = state.warmup.take() {
            warmup.cancel();
        }
        if let Some(scan) = state.scan.take() {
            scan.cancel();
        }
        state.changes.take();
    }

    pub(super) fn is_reordering(&self) -> bool {
        self.imp().sort_requested.get()
    }

    pub(super) fn is_ready(&self) -> bool {
        self.imp().ready.get()
    }

    // Opening the current remote parent keeps its old rows visible while
    // the new listing is sorted. Those rows cannot confirm a reveal request.
    pub(super) fn ready_for_reveal(&self) -> bool {
        self.is_ready()
            && !self.is_reordering()
            && (!self.imp().remote.get() || self.imp().scan.borrow().is_none())
    }

    pub fn open(&self, folder: &gio::File) {
        self.open_then(folder, |_| {});
    }

    pub(crate) fn open_then(&self, folder: &gio::File, ready: impl FnOnce(&Directory) + 'static) {
        let location = self.imp().location.borrow().upgrade();
        if let Some(location) = location {
            if Self::network_folder(folder) {
                location.open_file_then(folder.clone(), ready);
                return;
            }
            location.cancel();
        }
        self.open_with_listing(folder, None);
        ready(self);
    }

    pub(super) fn open_with_listing(&self, folder: &gio::File, listing: Option<RemoteListing>) {
        if (!self.has_error() || listing.is_some())
            && self.file().is_some_and(|current| current.equal(folder))
        {
            if listing.is_some() {
                // Resubmitting an unmonitored remote address refreshes its
                // rows in place without resetting history, filter or selection.
                self.stop();
                self.mark_rescan();
                self.monitor_then_scan(folder, listing);
            }
            return;
        }
        self.emit_by_name::<()>("leaving", &[]);
        self.stop();
        let state = self.imp();
        state.sort_requested.set(false);
        state.group.set(GroupBy::None);
        if !folder.has_uri_scheme("trash") && state.sort.get().key == SortKey::Deleted {
            state.sort.set(SortOrder::default());
        }
        if let Some(selection) = state.selection.upgrade() {
            selection.unselect_all();
        }
        state.ready.set(false);
        self.set_filter_text("");
        state.error.set(false);
        state.read_only.set(false);
        state.remote.set(Self::network_folder(folder));
        state.file.replace(Some(folder.clone()));
        state.objects.borrow_mut().clear();
        state.next_cache_sweep.set(0);
        self.publish(Rows::default(), &HashSet::new());
        if crate::places::library::title(folder).is_some() {
            // Keep a real navigation/history entry. The inline collection owns
            // its rows and watches, so there is no filesystem folder to scan.
            state.ready.set(true);
            self.set_status_text("");
            self.notify_file();
            return;
        }
        self.set_status_text("Loading…");
        self.notify_file();

        if folder.has_uri_scheme("trash") {
            // Starting the GVfs Trash daemon can take a frame or more on first
            // use. Mount/warm the backend asynchronously, then register its
            // monitor before enumerating any entries.
            let cancel = gio::Cancellable::new();
            state.warmup.replace(Some(cancel.clone()));
            folder.query_info_async(
                gio::FILE_ATTRIBUTE_STANDARD_TYPE,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                glib::Priority::DEFAULT,
                Some(&cancel),
                glib::clone!(
                    #[weak(rename_to = directory)]
                    self,
                    #[strong]
                    folder,
                    #[strong]
                    cancel,
                    move |result| {
                        if cancel.is_cancelled() {
                            return;
                        }
                        directory.imp().warmup.take();
                        if result.is_ok() {
                            directory.monitor_then_scan(&folder, None);
                        } else {
                            // Enumeration reports its own error if unavailable.
                            directory.start_scan();
                        }
                    }
                ),
            );
        } else {
            self.monitor_then_scan(folder, listing);
        }
    }

    fn monitor_then_scan(&self, folder: &gio::File, listing: Option<RemoteListing>) {
        let setup = monitor::watch(self, folder);
        // A completed remote listing can publish immediately, even if
        // the backend is still negotiating its change notifications.
        let wait = listing.is_none().then_some(setup);
        self.start_scan_with_listing(listing, wait);
    }

    fn changed(&self, file: &gio::File, other: Option<&gio::File>, event: gio::FileMonitorEvent) {
        if self.imp().remote.get() && self.has_error() {
            return;
        }
        let name = file.basename();
        if matches!(
            event,
            gio::FileMonitorEvent::Changed
                | gio::FileMonitorEvent::ChangesDoneHint
                | gio::FileMonitorEvent::AttributeChanged
        ) && file.is_native()
            && file
                .parent()
                .zip(self.file())
                .is_some_and(|(parent, folder)| parent.equal(&folder))
            && let Some(name) = name.as_deref()
            && name != Path::new(".hidden")
            && self.sort_order().key == SortKey::Name
            && !self.imp().group.get().needs_time()
            && self.imp().ready.get()
            && self.imp().scan.borrow().is_none()
            && !self.imp().linked_manifest.get()
        {
            self.refresh_details(name);
            return;
        }
        if let Some(folder) = self.file() {
            let mut changes = self.imp().changes.borrow_mut();
            if self.imp().remote.get() {
                changes.remote_change = Some(std::time::Instant::now());
            }
            changes.record(
                &folder,
                file,
                other,
                event,
                if self.imp().group.get().needs_time() {
                    SortKey::Modified
                } else {
                    self.sort_order().key
                },
            );
        }
        if self.imp().changes.borrow().pending() {
            self.schedule_refresh();
        }
    }

    fn refresh_details(&self, name: &Path) {
        // Unbound rows fetch current details when scrolled into view.
        let info = self
            .imp()
            .objects
            .borrow_mut()
            .remove(name)
            .and_then(|info| info.upgrade());
        if let Some(info) = info {
            let display = info.display_name();
            let key = (
                info.file_type() != gio::FileType::Directory,
                display.as_str(),
                name,
            );
            let rows = self.imp().rows.borrow();
            let snapshot = &rows.snapshot;
            let position = snapshot
                .entries
                .binary_search_by(|entry| snapshot.order.compare_names(entry.sort_key(), key))
                .ok()
                .and_then(|index| rows.visible.position(index));
            drop(rows);
            if let Some(position) = position {
                self.items_changed(position as u32, 1, 1);
            }
        }
    }

    fn schedule_refresh(&self) {
        let state = self.imp();
        if state.scan.borrow().is_some() || state.refresh.borrow().is_some() {
            return;
        }
        let directory = self.downgrade();
        let task = glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_millis(60)).await;
            if let Some(directory) = directory.upgrade() {
                directory.imp().refresh.take();
                directory.start_scan();
            }
        });
        state.refresh.replace(Some(task));
    }

    fn start_scan(&self) {
        self.start_scan_with_listing(None, None);
    }

    fn start_scan_with_listing(
        &self,
        listing: Option<RemoteListing>,
        setup: Option<monitor::Setup>,
    ) {
        let Some(folder) = self.file() else { return };
        let cancel = gio::Cancellable::new();
        self.imp().scan.replace(Some(cancel.clone()));
        let changes = self.imp().changes.take();
        let order = self.sort_order();
        let grouping = self.imp().group.get();
        let previous = self
            .imp()
            .ready
            .get()
            .then(|| self.imp().rows.borrow().snapshot.clone());
        let incremental = previous
            .as_ref()
            .is_some_and(|snapshot| snapshot.order == order)
            && !changes.rescan
            && !changes.names.is_empty();
        let detached_write =
            (order.key != SortKey::Name || grouping.needs_time()) && changes.has_detached_writes();
        let bound: HashSet<_> = if incremental || detached_write {
            self.imp()
                .objects
                .borrow()
                .iter()
                .filter(|(_, weak)| weak.upgrade().is_some())
                .map(|(name, _)| name.clone())
                .collect()
        } else {
            HashSet::new()
        };
        // Numeric sorts and date groups can re-enumerate a remote folder.
        // Locate just the live rows on the worker, then compare the labels
        // as they are at publication time, including any in-flight reads.
        let mut remote_rows = (self.imp().remote.get()
            && previous.as_ref().is_some_and(|s| {
                (order.key != SortKey::Name && s.order.key != order.key)
                    || (grouping.needs_time() && order.key != SortKey::Modified)
            })
            && !changes.pending())
        .then(|| {
            self.imp()
                .objects
                .borrow()
                .iter()
                .filter(|(_, weak)| weak.upgrade().is_some())
                .map(|(name, _)| (name.clone(), None))
                .collect::<HashMap<_, _>>()
        });
        let directory = self.downgrade();
        let worker_cancel = cancel.clone();
        let fresh = listing.is_some() || changes.pending() || previous.is_none();
        let changed = changes.remote_change;
        let target = folder.clone();
        let scan = move |listing: Option<Result<RemoteListing, glib::Error>>| {
            if let Some(setup) = setup
                && !worker_cancel.is_cancelled()
            {
                let _ = setup.recv_timeout(monitor::SETUP_BUDGET);
            }
            if let Err(error) = worker_cancel.set_error_if_cancelled() {
                return (Err(error), changes, false, Vec::new(), remote_rows);
            }
            // A replaced target can change a link's displayed type and sort
            // position. Recheck those links too, even without an event on them.
            let path = folder.is_native().then(|| folder.path()).flatten();
            let aliased = path.as_deref().is_some_and(linked_manifest);
            let mut queried = changes.names.clone();
            let mut invalidate = Vec::new();
            const MAX_CHANGED_NAMES: usize = 512;
            if incremental && let (Some(previous), Some(path)) = (&previous, &path) {
                for link in previous.entries.iter().filter(|entry| entry.is_symlink) {
                    if queried.len() <= MAX_CHANGED_NAMES {
                        queried.insert(link.name().to_owned());
                    }
                    if bound.contains(link.name())
                        && !changes.names.contains(link.name())
                        && (queried.len() > MAX_CHANGED_NAMES
                            || link_target_changed(path, link.name(), &changes.names))
                    {
                        invalidate.push(link.name().to_owned());
                    }
                }
            }
            if detached_write {
                // The written pathname may now identify a different inode. The
                // rescan repairs every key; reload details for the bound rows.
                invalidate.extend(bound.iter().cloned());
            }
            let mut prior = None;
            let result = match previous.as_deref() {
                Some(snapshot) if !changes.pending() => {
                    if snapshot.order == order {
                        prior = Some((snapshot, &queried));
                    }
                    resort(
                        &folder,
                        &snapshot.entries,
                        snapshot.order,
                        &snapshot.values,
                        order,
                        &worker_cancel,
                    )
                }
                Some(snapshot)
                    if incremental
                        && !detached_write
                        && !aliased
                        && queried.len() <= MAX_CHANGED_NAMES
                        && queried.len() < snapshot.entries.len().max(64)
                        && (path.is_some() || folder.has_uri_scheme("trash")) =>
                {
                    match reconcile(
                        &folder,
                        path.as_deref(),
                        snapshot,
                        &queried,
                        &changes,
                        &worker_cancel,
                    ) {
                        Ok(Some(entries)) => {
                            prior = Some((snapshot, &queried));
                            Ok(entries)
                        }
                        Ok(None) => {
                            if let Some(path) = &path {
                                invalidate
                                    .extend(affected_hard_links(path, &queried, bound, &changes));
                            }
                            scan_sorted(&folder, order, &worker_cancel)
                        }
                        Err(_) => scan_sorted(&folder, order, &worker_cancel),
                    }
                }
                _ => match listing {
                    Some(listing) => {
                        listing.and_then(|rows| rows.sort(&folder, order, &worker_cancel))
                    }
                    None => scan_sorted(&folder, order, &worker_cancel),
                },
            };
            let result = result.and_then(|(entries, values)| {
                if let Some(rows) = &mut remote_rows {
                    let mut remaining = rows.len();
                    for (i, entry) in entries.iter().enumerate() {
                        if remaining == 0 {
                            break;
                        }
                        if i % 1024 == 0 {
                            worker_cancel.set_error_if_cancelled()?;
                        }
                        if let Some(index) = rows.get_mut(entry.name()) {
                            *index = Some(i);
                            remaining -= 1;
                        }
                    }
                }
                let groups = Groups::build(
                    grouping,
                    &folder,
                    &entries,
                    order,
                    &values,
                    prior,
                    &worker_cancel,
                )?;
                Ok(Snapshot {
                    entries,
                    values,
                    order,
                    groups,
                })
            });
            (result, changes, aliased, invalidate, remote_rows)
        };
        // A shared read must be awaited outside the bounded worker pool.
        // Other panes can cancel independently and sort their own snapshots.
        use futures_util::future::Either;
        let token = cancel.clone();
        let work = if changed.is_some() && listing.is_none() {
            Either::Left(async move {
                let read = RemoteListing::read_after(&target, order.key, changed);
                let rows = gio::CancellableFuture::new(read, token.clone()).await.ok();
                crate::scan::folder_worker(target, token, move || scan(rows)).await
            })
        } else {
            // Keep native startup synchronous through worker dispatch.
            Either::Right(crate::scan::folder_worker(target, token, move || {
                scan(listing.map(Ok))
            }))
        };
        glib::spawn_future_local(async move {
            let (result, mut changed, aliased, invalidate, remote_rows) =
                work.await.expect("directory scan worker panicked");
            let Some(directory) = directory.upgrade() else {
                return;
            };
            let state = directory.imp();
            if state.scan.borrow().as_ref() != Some(&cancel) {
                return; // The user has navigated to another folder.
            }
            state.scan.take();
            if cancel.is_cancelled() {
                changed.append(state.changes.take());
                state.changes.replace(changed);
                directory.start_scan();
                return;
            }
            state.changes.borrow_mut().carry_alias_changes(&changed);
            state.linked_manifest.set(aliased);
            state.error.set(result.is_err());
            state.ready.set(result.is_ok());
            let requested = state.sort_requested.replace(false);
            match result {
                Ok(snapshot) => {
                    let snapshot = Arc::new(snapshot);
                    changed.names.extend(invalidate);
                    if state.remote.get() && changed.rescan {
                        // Include rows first visited while refresh was in flight.
                        changed.names.extend(state.objects.borrow().keys().cloned());
                    } else if let Some(rows) = remote_rows {
                        for (name, weak) in state.objects.borrow().iter() {
                            // Rows first bound during the scan have no index.
                            if let Some(info) = weak.upgrade()
                                && rows
                                    .get(name)
                                    .copied()
                                    .flatten()
                                    .is_none_or(|i| snapshot.needs_rebind(&info, i))
                            {
                                changed.names.insert(name.clone());
                            }
                        }
                    }
                    if state.remote.get() && fresh {
                        state.checked.set(Some(std::time::Instant::now()));
                    }
                    directory.publish_edits(
                        directory.rows_for(snapshot),
                        &changed.names,
                        &changed.edits,
                    );
                    directory.update_count();
                    if requested && state.sort.get() == order {
                        directory.emit_by_name::<()>("sort-applied", &[]);
                    }
                }
                Err(error) => {
                    if state.remote.get() {
                        directory.mark_stale();
                        if let Some(location) = state.location.borrow().upgrade()
                            && let Some(folder) = directory.file()
                        {
                            location.offer_retry(
                                folder,
                                "Could not read the folder. Check the connection.",
                            );
                        }
                        return;
                    }
                    directory.publish(Rows::default(), &changed.names);
                    directory.set_status_text(&format!("Could not read folder: {error}"));
                }
            }
            if state.changes.borrow().pending() {
                directory.schedule_refresh();
            }
        });
    }

    // Report the smallest contiguous change so edits in the folder preserve
    // the surrounding rows and their selection. A touched row rebinds its details.
    fn publish(&self, next: Rows, changed: &HashSet<PathBuf>) {
        self.publish_edits(next, changed, &[]);
    }

    fn publish_edits(&self, next: Rows, changed: &HashSet<PathBuf>, edits: &[NameEdit]) {
        let state = self.imp();
        let old = state.rows.replace(next);
        let new = state.rows.borrow();
        if state.remote.get() && new.snapshot.entries.is_empty() {
            state.objects.borrow_mut().clear();
        }
        let common = old.visible.len().min(new.visible.len());
        let same_snapshot = changed.is_empty() && old.shares_snapshot(&new);
        let same = |a: usize, b: usize| {
            if same_snapshot {
                return old.visible.entry_index(a) == new.visible.entry_index(b)
                    && old.visible.heading(a) == new.visible.heading(b);
            }
            let entry = old.at(a).expect("old visible position");
            Some(entry) == new.at(b)
                && !changed.contains(entry.name())
                && old.visible.heading(a) == new.visible.heading(b)
        };
        let prefix = (0..common).take_while(|&i| same(i, i)).count();
        let suffix = (0..common - prefix)
            .take_while(|&i| same(old.visible.len() - 1 - i, new.visible.len() - 1 - i))
            .count();
        let removed = old.visible.len() - prefix - suffix;
        let added = new.visible.len() - prefix - suffix;
        state
            .objects
            .borrow_mut()
            .retain(|name, info| !changed.contains(name) && info.upgrade().is_some());
        if let Some(selection) = state.selection.upgrade() {
            selection.remap(
                &old,
                &new,
                prefix as u32..(prefix + removed) as u32,
                added as u32,
                edits,
                &state.changes.borrow().edits,
            );
        }
        drop(new);
        if removed != 0 || added != 0 {
            self.items_changed(prefix as u32, removed as u32, added as u32);
        }
    }

    fn rows_for(&self, snapshot: Arc<Snapshot>) -> Rows {
        let state = self.imp();
        let show_hidden = state.hidden.get() || self.is_trash();
        let query = state.matcher.borrow();
        let entries = &snapshot.entries;
        let include = |i: usize| {
            let entry = &entries[i];
            (show_hidden || !entry.hidden)
                && query
                    .as_ref()
                    .is_none_or(|q| q.matches(entry.display_name()))
        };
        let visible = if let Some(groups) = &snapshot.groups {
            groups.visible(entries.len(), include)
        } else if show_hidden && query.is_none() {
            VisibleRows::Range(0..entries.len())
        } else {
            VisibleRows::from_positions((0..entries.len()).filter(|&i| include(i)))
        };
        Rows { snapshot, visible }
    }

    fn refilter(&self, narrows: bool) {
        let state = self.imp();
        if state.ready.get() {
            let snapshot = state.rows.borrow().snapshot.clone();
            let next = if narrows && snapshot.groups.is_none() {
                // Previous hits are in snapshot order and already honor hidden files.
                let old = state.rows.borrow();
                let matcher = state.matcher.borrow();
                let matcher = matcher.as_ref().expect("nonempty refined query");
                let positions = (0..old.visible.len())
                    .filter_map(|pos| old.visible.entry_index(pos))
                    .filter(|&i| matcher.matches(snapshot.entries[i].display_name()));
                Rows {
                    visible: VisibleRows::from_positions(positions),
                    snapshot,
                }
            } else {
                self.rows_for(snapshot)
            };
            self.publish(next, &HashSet::new());
            self.update_count();
        }
    }

    pub(super) fn shows_hidden(&self) -> bool {
        self.imp().hidden.get()
    }

    pub fn show_hidden(&self, show: bool) {
        if self.imp().hidden.replace(show) != show && !self.is_trash() {
            self.refilter(false);
        }
    }

    pub fn has_error(&self) -> bool {
        self.imp().error.get()
    }

    fn count_text(&self) -> String {
        let count = self.n_items();
        match count {
            0 if self.imp().rows.borrow().snapshot.entries.is_empty() => "Empty folder".into(),
            0 if !self.imp().filter_text.borrow().is_empty() => "No matches".into(),
            0 => "Only hidden items".into(),
            1 => "1 item".into(),
            _ => format!("{count} items"),
        }
    }

    fn monitor_unsupported(&self) {
        let state = self.imp();
        state.monitor.take();
        // Setup may finish after the rows were published. Preserve a more
        // recent transfer, connection or reveal message in the same footer.
        if state.remote.get() && state.ready.get() && *state.status.borrow() == self.count_text() {
            self.update_count();
        }
    }

    pub(super) fn update_count(&self) {
        let mut text = self.count_text();
        if self.imp().remote.get() && self.imp().monitor.borrow().is_none() {
            text.push_str(" · No change notifications. Press F5 to refresh.");
        }
        self.imp().status.replace(text);
        self.notify_status();
    }

    pub(super) fn set_status_text(&self, message: &str) {
        self.imp().status.replace(message.to_owned());
        self.notify_status();
    }
}

// Called by the display-backed integration test on the thread owning GTK.
#[cfg(test)]
pub(crate) fn verify_selection_model(app: &gtk::Application) {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    sort_tests::selected_rename_survives_a_cancelled_worker();
    let directory: Directory = glib::Object::new();
    directory
        .imp()
        .file
        .replace(Some(gio::File::for_path("/tmp/odyssey-selection")));
    let selection = FileSelection::new(&directory);
    let info = gio::FileInfo::new();
    info.set_file_type(gio::FileType::Regular);
    info.set_is_hidden(false);
    info.set_is_symlink(false);
    let entry = |name: &Path, display: &str| {
        info.set_name(name);
        info.set_display_name(display);
        Entry::from_info(&info)
    };
    let large: Vec<_> = (0..100_000)
        .map(|i| {
            let name = format!("file-{i:05}");
            if i == 99_999 {
                entry(Path::new(&name), &format!("{name} {}", "long ".repeat(40)))
            } else {
                entry(Path::new(&name), &name)
            }
        })
        .collect();
    directory.publish(directory.rows_for(Snapshot::names(large)), &HashSet::new());
    selection.select_all();
    assert_eq!(selection.selection().size(), 100_000);
    let mut paths = directory.selected_paths(&selection.selection()).unwrap();
    assert_eq!(paths.len(), 100_000);
    assert_eq!(paths.names.len(), 100_000 * b"file-00000\0".len());
    assert!(paths.next().unwrap().ends_with("file-00000"));
    assert_eq!(paths.basenames().1.next(), Some(c"file-00001"));
    assert!(paths.last().unwrap().ends_with("file-99999"));
    directory.imp().ready.set(true);
    directory.set_filter_text("FILE-9999");
    assert_eq!(directory.n_items(), 10);
    assert_eq!(selection.selection().size(), 10);
    directory.set_filter_text("");
    assert_eq!(directory.n_items(), 100_000);
    assert_eq!(selection.selection().size(), 10);
    assert!(selection.is_selected(99_999));
    crate::pattern::verify_large(&directory, &selection);
    assert!(
        directory.imp().objects.borrow().is_empty(),
        "selecting, snapshotting or filtering names materialized row objects"
    );
    let snapshot = directory.imp().rows.borrow().snapshot.clone();
    crate::files::verify_display(app, &directory);
    assert!(Arc::ptr_eq(
        &snapshot,
        &directory.imp().rows.borrow().snapshot
    ));
    assert!(directory.imp().scan.borrow().is_none());
    assert!(directory.imp().objects.borrow().len() < 1000);
    selection.unselect_all();

    let a = Path::new("apple");
    let b = Path::new("banana");
    let c = Path::new("cherry");
    let d = Path::new("date");
    let raw = Path::new(OsStr::from_bytes(b"invalid-\xff"));
    let renamed = Path::new(OsStr::from_bytes(b"z-\xfe"));
    // Interleaved hidden rows leave a stable prefix and suffix. Only the
    // selected middle row should move, even with identical display labels.
    directory.show_hidden(true);
    let entries = [a, b, raw, c, d]
        .into_iter()
        .map(|path| {
            info.set_is_hidden(path == b || path == c);
            entry(path, "same label")
        })
        .collect();
    directory.publish(
        directory.rows_for(Snapshot::names(entries)),
        &HashSet::new(),
    );
    selection.select_all();
    directory.show_hidden(false);
    assert_eq!(selection.selection().size(), 3);
    assert_eq!(
        directory.file_at(1).unwrap().basename().as_deref(),
        Some(raw)
    );
    directory.show_hidden(true);
    assert_eq!(selection.selection().size(), 3);
    assert!([0, 2, 4].into_iter().all(|i| selection.is_selected(i)));
    selection.unselect_all();
    directory.show_hidden(false);

    let rows = |paths: &[(&Path, &str)]| {
        directory.rows_for(Snapshot::names(
            paths
                .iter()
                .map(|(path, display)| entry(path, display))
                .collect::<Vec<_>>(),
        ))
    };
    directory.publish(
        rows(&[(a, "apple"), (b, "banana"), (c, "cherry"), (raw, "invalid")]),
        &HashSet::new(),
    );
    selection.select_range(0, 2, false);
    selection.select_item(3, false);
    // Three selected old rows: keep the reordered one, drop the deleted
    // one, and follow a rename even when the old name gets reused.
    let folder = directory.file().unwrap();
    let mut changes = Changes::default();
    changes.record(
        &folder,
        &folder.child(raw),
        Some(&folder.child(renamed)),
        gio::FileMonitorEvent::Renamed,
        SortKey::Name,
    );
    for (name, event) in [
        (raw, gio::FileMonitorEvent::Created),
        (b, gio::FileMonitorEvent::Deleted),
        (d, gio::FileMonitorEvent::Created),
    ] {
        changes.record(&folder, &folder.child(name), None, event, SortKey::Name);
    }
    directory.publish_edits(
        rows(&[
            (d, "date"),
            (c, "cherry"),
            (a, "apple"),
            (raw, "invalid"),
            (renamed, "z"),
        ]),
        &changes.names,
        &changes.edits,
    );
    assert_eq!(selection.selection().size(), 2);
    assert!(selection.is_selected(2) && selection.is_selected(4));
    assert_eq!(
        directory.file_at(4).unwrap().basename().as_deref(),
        Some(renamed)
    );
    // The first scan sees the filesystem after a rename, but its captured
    // journal predates that event. The next scan consumes the queued event.
    selection.select_item(2, true);
    directory.imp().changes.borrow_mut().record(
        &folder,
        &folder.child(a),
        Some(&folder.child(b)),
        gio::FileMonitorEvent::Renamed,
        SortKey::Name,
    );
    directory.publish(rows(&[(b, "banana"), (d, "date")]), &HashSet::new());
    let queued = directory.imp().changes.take();
    directory.publish_edits(
        rows(&[(b, "banana"), (d, "date")]),
        &queued.names,
        &queued.edits,
    );
    assert_eq!(selection.selection().size(), 1);
    assert!(selection.is_selected(0));
    directory.open(&gio::File::for_path("/tmp/odyssey-other-selection"));
    assert!(selection.selection().is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn library_navigation_cancels_folder_work_and_skips_filesystem_reads() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let local = tempfile::tempdir().unwrap();
                let folder = gio::File::for_path(local.path());
                let directory = Directory::for_folder(&folder);
                let (scan, monitor) = directory.pending_read();
                for uri in ["odyssey-library:///starred", "odyssey-library:///recent"] {
                    let place = gio::File::for_uri(uri);
                    directory.open(&place);
                    assert!(scan.is_cancelled() && monitor.is_cancelled());
                    assert_eq!(directory.file().as_ref(), Some(&place));
                    assert!(directory.is_ready() && !directory.has_error());
                    assert_eq!(directory.n_items(), 0);
                    directory.refresh();
                    directory.refresh_if_unmonitored();
                    directory.group_by(GroupBy::Month);
                    directory.sort_by(SortKey::Modified);
                    let state = directory.imp();
                    assert!(state.monitor.borrow().is_none());
                    assert!(state.warmup.borrow().is_none());
                    assert!(state.scan.borrow().is_none());
                    assert!(state.refresh.borrow().is_none());
                    assert!(!state.sort_requested.get());
                }
                directory.open(&folder);
                let (scan, monitor) = directory.pending_read();
                assert!(!scan.is_cancelled() && !monitor.is_cancelled());
            })
            .unwrap();
    }

    #[test]
    fn remote_monitor_fallback_preserves_errors_and_stays_idle() {
        let model: Directory = glib::Object::new();
        model.imp().ready.set(true);
        model.update_count();
        assert_eq!(model.status(), "Empty folder");
        model.imp().remote.set(true);
        model.monitor_unsupported();
        assert!(model.status().contains("F5"));
        assert!(model.imp().refresh.borrow().is_none());
        model.set_status_text("Connection interrupted");
        model.monitor_unsupported();
        assert_eq!(model.status(), "Connection interrupted");
        model.update_count();
        assert!(model.status().contains("F5"));
    }

    #[test]
    fn remote_sort_only_rebinds_changed_or_visible_details() {
        let snapshot = Snapshot {
            order: SortOrder::default().activate(SortKey::Size),
            values: SortValues::Sizes(vec![42]),
            ..Snapshot::default()
        };
        let row = gio::FileInfo::new();
        row.set_file_type(gio::FileType::Regular);
        row.set_attribute_boolean(REMOTE_DETAILS, false);
        assert!(!snapshot.needs_rebind(&row, 0));
        assert_eq!(row.size(), 42);
        row.set_attribute_boolean(REMOTE_DETAILS, true);
        assert!(!snapshot.needs_rebind(&row, 0));
        row.set_size(41);
        assert!(snapshot.needs_rebind(&row, 0));
        row.remove_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE);
        assert!(snapshot.needs_rebind(&row, 0));
    }

    #[test]
    fn remote_month_group_checks_non_heading_dates_even_when_sorted_by_name() {
        let folder = tempfile::tempdir().unwrap();
        let mut snapshot = Snapshot::default();
        for name in ["a", "b"] {
            std::fs::write(folder.path().join(name), []).unwrap();
            let info = gio::FileInfo::new();
            info.set_name(name);
            info.set_file_type(gio::FileType::Regular);
            snapshot.entries.push(Entry::from_info(&info));
        }
        snapshot.groups = Groups::build(
            GroupBy::Month,
            &gio::File::for_path(folder.path()),
            &snapshot.entries,
            snapshot.order,
            &snapshot.values,
            None,
            &gio::Cancellable::new(),
        )
        .unwrap();
        let row = gio::FileInfo::new();
        row.set_file_type(gio::FileType::Regular);
        row.set_attribute_boolean(REMOTE_DETAILS, true);
        row.set_attribute_uint64("time::modified", 1);
        assert!(snapshot.needs_rebind(&row, 1));
        snapshot.fill_remote_fields(&row, 1);
        assert!(row.attribute_uint64("time::modified") > 1);
        assert!(!snapshot.needs_rebind(&row, 1));
    }

    #[test]
    fn remote_reveal_waits_for_replacement_listing_and_sort() {
        let model: Directory = glib::Object::new();
        model.imp().remote.set(true);
        model.imp().ready.set(true);
        assert!(model.ready_for_reveal());
        model.imp().scan.replace(Some(gio::Cancellable::new()));
        assert!(model.is_ready());
        assert!(!model.ready_for_reveal());
        model.imp().scan.take();
        model.imp().sort_requested.set(true);
        assert!(!model.ready_for_reveal());
        model.imp().sort_requested.set(false);
        assert!(model.ready_for_reveal());
    }

    #[test]
    fn remote_sorted_rows_reuse_keys_until_refresh() {
        let model: Directory = glib::Object::new();
        model
            .imp()
            .file
            .replace(Some(gio::File::for_uri("dav://example.test/")));
        model.imp().remote.set(true);
        let info = gio::FileInfo::new();
        info.set_name("file");
        info.set_file_type(gio::FileType::Regular);
        let publish = |size| {
            let snapshot = Snapshot {
                entries: vec![Entry::from_info(&info)],
                order: SortOrder::default().activate(SortKey::Size),
                values: SortValues::Sizes(vec![size]),
                groups: None,
            };
            let changed = model.imp().changes.take();
            model.publish(model.rows_for(Arc::new(snapshot)), &changed.names);
            model.item(0).and_downcast::<gio::FileInfo>().unwrap()
        };
        let old = publish(10);
        assert!(old.has_attribute(REMOTE_DETAILS));
        assert_eq!(old.size(), 10);
        model.mark_rescan();
        let new = publish(20);
        assert_ne!(old, new);
        assert_eq!(new.size(), 20);
        model.publish(Rows::default(), &HashSet::new());
        assert_eq!(publish(30).size(), 30);
    }

    #[test]
    fn filename_filter_matches_literal_display_text_and_reuses_the_snapshot() {
        let model: Directory = glib::Object::new();
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_is_symlink(false);
        let entries = [
            ("a", "Final Report [1].PDF", false),
            ("b", "Straße.txt", false),
            ("report", "notes.txt", false),
            ("c", "Hidden Report", true),
        ]
        .map(|(name, display, hidden)| {
            info.set_name(name);
            info.set_display_name(display);
            info.set_is_hidden(hidden);
            Entry::from_info(&info)
        });
        let snapshot = Snapshot::names(entries.into());
        model.imp().ready.set(true);
        model.publish(model.rows_for(snapshot.clone()), &HashSet::new());
        for (query, expected) in [
            ("report", "a"),
            (" [1].p", "a"),
            ("STRASSE", "b"),
            ("notes", "report"),
        ] {
            model.set_filter_text(query);
            assert_eq!(model.n_items(), 1);
            assert_eq!(
                model.imp().rows.borrow().at(0).unwrap().name(),
                Path::new(expected)
            );
        }
        // Refinements operate on previous hits. A deletion, a replacement, or a
        // hidden-file toggle must consult the whole snapshot again.
        model.set_filter_text("r");
        model.set_filter_text("REP");
        assert_eq!(model.n_items(), 1);
        model.show_hidden(true);
        assert_eq!(model.n_items(), 2);
        model.set_filter_text("hidden report");
        assert_eq!(model.n_items(), 1);
        model.set_filter_text("r");
        assert_eq!(model.n_items(), 3);
        model.show_hidden(false);
        model.set_filter_text("*.txt");
        assert_eq!(model.status(), "No matches");
        model.set_filter_text("REPORT");
        model.show_hidden(true);
        assert_eq!(model.n_items(), 2);
        model.set_filter_text("");
        assert_eq!(model.n_items(), 4);
        assert!(Arc::ptr_eq(&snapshot, &model.imp().rows.borrow().snapshot));
        assert!(model.imp().scan.borrow().is_none());
        assert!(model.imp().objects.borrow().is_empty());
    }

    #[test]
    #[ignore = "requires a private D-Bus session and the GVfs Trash backend"]
    fn trash_monitor_preserves_duplicate_hidden_names() {
        use std::{fs, time::Instant};
        crate::tests::in_private_trash_session(
            "directory::tests::trash_monitor_preserves_duplicate_hidden_names",
            |home| {
                let context = glib::MainContext::default();
                let trash = gio::File::for_uri("trash:///");
                let model = Directory::for_folder(&trash);
                model.sort_by(SortKey::Size); // Change preference during backend warmup.
                // Leave before the asynchronous Trash setup returns. Only
                // this local folder's scan may publish into the replacement view.
                let local = home.join("navigate-during-load");
                fs::create_dir(&local).unwrap();
                fs::write(local.join("local-marker"), b"").unwrap();
                model.open(&gio::File::for_path(&local));
                let deadline = Instant::now() + Duration::from_secs(10);
                while !model.imp().ready.get() {
                    assert!(Instant::now() < deadline, "{}", model.status());
                    context.iteration(false);
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(!model.is_trash());
                assert_eq!(model.n_items(), 1);
                assert_eq!(
                    model.file_at(0).unwrap().basename().unwrap(),
                    Path::new("local-marker")
                );
                model.open(&trash);
                let name = format!(
                    ".duplicate-{}",
                    home.parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                );
                let fixture_rows = || {
                    let rows = model.imp().rows.borrow();
                    (0..rows.visible.len())
                        .filter_map(|i| rows.at(i))
                        .filter(|row| row.display_name() == name)
                        .map(|row| (row.name().to_owned(), row.generation().unwrap()))
                        .collect::<Vec<_>>()
                };
                let wait_for_count = |expected| {
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while !model.imp().ready.get() || fixture_rows().len() != expected {
                        assert!(Instant::now() < deadline, "{}", model.status());
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(2));
                    }
                };
                wait_for_count(0);
                let other = home.join("other");
                fs::create_dir(&other).unwrap();
                let paths = [home.join(&name), other.join(&name)];
                for path in &paths {
                    fs::write(path, b"trash fixture").unwrap();
                    gio::File::for_path(path)
                        .trash(gio::Cancellable::NONE)
                        .unwrap();
                }
                wait_for_count(2);
                let fixture = fixture_rows();
                assert_ne!(fixture[0].0, fixture[1].0);
                let mut originals = HashSet::new();
                for (key, _) in &fixture {
                    let info = model
                        .file()
                        .unwrap()
                        .child(key)
                        .query_info(
                            gio::FILE_ATTRIBUTE_TRASH_ORIG_PATH,
                            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                            gio::Cancellable::NONE,
                        )
                        .unwrap();
                    originals.insert(crate::trash::original_path(&info).unwrap());
                }
                assert_eq!(originals, HashSet::from(paths));
                for (key, generation) in fixture {
                    crate::trash::restore_selected(&key, generation).unwrap();
                }
                wait_for_count(0);
            },
        );
    }

    #[test]
    fn filter_positions_use_snapshot_indices_even_in_group_order() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_is_symlink(false);
        info.set_is_hidden(false);
        let snapshot = Snapshot::names(
            (0..6)
                .map(|i| {
                    info.set_name(i.to_string());
                    info.set_display_name("same label");
                    Entry::from_info(&info)
                })
                .collect(),
        );
        let grouped = Rows {
            snapshot: snapshot.clone(),
            visible: VisibleRows::Grouped {
                indices: vec![5, 2, 3, 1, 4, 0],
                positions: vec![5, 3, 1, 2, 4, 0],
                headings: HashMap::new(),
            },
        };
        let filtered = Rows {
            snapshot,
            visible: VisibleRows::Grouped {
                indices: vec![5, 3, 4, 0],
                positions: vec![3, usize::MAX, usize::MAX, 1, 2, 0],
                headings: HashMap::new(),
            },
        };
        assert_eq!(grouped.position_in(1, &filtered), None);
        assert_eq!(grouped.position_in(2, &filtered), Some(1));
        assert_eq!(filtered.position_in(2, &grouped), Some(4));
        assert_eq!(filtered.position_in(3, &grouped), Some(5));
    }

    #[test]
    fn visible_positions_round_trip_across_hidden_gaps() {
        assert!(matches!(
            VisibleRows::from_positions((0..100_000).filter(|&i| i != 50_000)),
            VisibleRows::Split(..)
        ));
        for mask in 0_u16..256 {
            let positions: Vec<_> = (0..8).filter(|i| mask & (1 << i) != 0).collect();
            let visible = VisibleRows::from_positions(positions.iter().copied());
            assert_eq!(visible.len(), positions.len());
            assert_eq!(
                matches!(visible, VisibleRows::Range(_)),
                positions.windows(2).all(|pair| pair[1] == pair[0] + 1)
            );
            for i in 0..8 {
                assert_eq!(visible.entry_index(i), positions.get(i).copied());
                assert_eq!(visible.position(i), positions.iter().position(|&p| p == i));
            }
        }
    }

    #[test]
    fn monitor_burst_matches_a_fresh_scan() {
        use std::{
            ffi::OsStr,
            fs,
            os::unix::{ffi::OsStrExt, fs::symlink},
            time::Instant,
        };

        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let path =
                    glib::mkdtemp(std::env::temp_dir().join("odyssey-monitor-XXXXXX")).unwrap();
                let file = gio::File::for_path(&path);
                for i in 0..192 {
                    fs::write(path.join(format!("old-{i}")), b"").unwrap();
                }
                fs::write(path.join(".hidden"), b"hidden-by-manifest").unwrap();
                let model = Directory::for_folder(&file);
                let verify = || {
                    let expected = scan(&file, &gio::Cancellable::new()).unwrap();
                    let until = Instant::now() + Duration::from_secs(5);
                    while model.imp().rows.borrow().snapshot.entries.as_slice() != expected {
                        assert!(
                            Instant::now() < until,
                            "live snapshot differs from a full scan"
                        );
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    assert_eq!(
                        model.n_items() as usize,
                        expected.iter().filter(|entry| !entry.hidden).count()
                    );
                };
                verify();
                for i in 0..24 {
                    fs::rename(path.join(format!("old-{i}")), path.join(format!("new-{i}")))
                        .unwrap();
                    fs::remove_file(path.join(format!("old-{}", i + 24))).unwrap();
                }
                fs::create_dir(path.join("sort-first")).unwrap();
                fs::write(path.join("hidden-by-manifest"), b"").unwrap();
                fs::write(path.join(OsStr::from_bytes(b"invalid-\xff")), b"").unwrap();
                verify();

                symlink("sort-first", path.join("link")).unwrap();
                verify();
                let link_info = || {
                    model
                        .iter::<gio::FileInfo>()
                        .map(Result::unwrap)
                        .find(|row| row.name() == Path::new("link"))
                        .unwrap()
                };
                let held_link = link_info();
                fs::write(path.join("unrelated-file"), b"").unwrap();
                verify();
                assert_eq!(link_info(), held_link);
                fs::remove_dir(path.join("sort-first")).unwrap();
                fs::write(path.join("sort-first"), b"").unwrap();
                verify();
                fs::write(path.join(".hidden"), b"new-2").unwrap();
                verify();

                fs::remove_file(path.join(".hidden")).unwrap();
                fs::write(path.join("manifest-target"), b"new-2").unwrap();
                symlink("manifest-target", path.join(".hidden")).unwrap();
                verify();
                fs::write(path.join("manifest-target"), b"new-3").unwrap();
                verify();

                fs::remove_file(path.join(".hidden")).unwrap();
                fs::hard_link(path.join("manifest-target"), path.join(".hidden")).unwrap();
                verify();
                fs::write(path.join("manifest-target"), b"new-4").unwrap();
                verify();
                drop(model);
                fs::remove_dir_all(path).unwrap();
            })
            .unwrap();
    }

    #[test]
    fn long_scroll_keeps_held_items_and_refreshes_the_visible_position() {
        use std::fs;

        let folder = glib::mkdtemp(std::env::temp_dir().join("odyssey-rows-XXXXXX")).unwrap();
        for i in 0..1200 {
            fs::File::create(folder.join(format!("row-{i:04}"))).unwrap();
        }
        fs::write(folder.join(".hidden"), b"row-0003\n").unwrap();
        let file = gio::File::for_path(&folder);
        let entries = scan(&file, &gio::Cancellable::new()).unwrap();
        let model: Directory = glib::Object::new();
        model.imp().file.replace(Some(file));
        model.imp().ready.set(true);
        model.publish(model.rows_for(Snapshot::names(entries)), &HashSet::new());

        let first = model.item(0).unwrap();
        for position in 1..model.n_items() {
            assert!(model.item(position).is_some());
        }
        assert!(model.imp().objects.borrow().len() < 512);
        assert_eq!(model.item(0).unwrap(), first);

        let after_gap = model.item(3).and_downcast::<gio::FileInfo>().unwrap();
        assert_eq!(after_gap.name(), Path::new("row-0004"));
        let event = Rc::new(Cell::new(None));
        model.connect_items_changed(glib::clone!(
            #[strong]
            event,
            move |_, pos, removed, added| {
                event.set(Some((pos, removed, added)));
            }
        ));
        model.refresh_details(Path::new("row-0004"));
        assert_eq!(event.take(), Some((3, 1, 1)));
        model.show_hidden(true);
        assert_eq!(model.n_items(), 1201);
        assert_eq!(model.item(1).unwrap(), first);
        fs::remove_dir_all(folder).unwrap();
    }
}
