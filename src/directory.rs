mod changes;
mod grouping;
#[cfg(test)]
mod grouping_tests;
mod listing;
mod matcher;
mod query;
pub(crate) use query::{ItemKind, NameMode, SearchOptions, SearchQuery};
mod monitor;
#[cfg(test)]
mod sort_tests;
#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ffi::{CStr, OsStr},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use odyssey_core::VisibleRows;
use odyssey_core::backend::{Backend, Capabilities};

#[cfg(test)]
use crate::scan::scan_sorted;
use crate::scan::{Entry, RemoteListing, SortKey, SortOrder, SortValues};
use crate::selection::FileSelection;
use changes::Changes;
pub(super) use changes::NameEdit;
#[cfg(test)]
use changes::reconcile;
pub(crate) use grouping::GroupBy;
use grouping::Groups;
pub(crate) use matcher::FilenameMatcher;

pub(crate) const REMOTE_DETAILS: &str = "odyssey::remote-details";
pub(crate) const GROUP_HEADING: &str = "odyssey::group-heading";
const NO_MONITOR: &str = "No change notifications. Press F5 to refresh.";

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

// Large directory buffers may end up in a worker's malloc arena. Returning
// them to the allocator alone can keep an entire previous listing resident.
// Discard only whole pages owned by this allocation, on its last release.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl Drop for Snapshot {
    fn drop(&mut self) {
        if std::mem::size_of_val(self.entries.as_slice()) < 8 * 1024 * 1024 {
            return;
        }
        self.entries.clear();
        discard_pages(self.entries.spare_capacity_mut());
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn discard_pages<T>(storage: &mut [std::mem::MaybeUninit<T>]) {
    // SAFETY: _SC_PAGESIZE takes no additional arguments.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    if !page.is_power_of_two() {
        return;
    }
    let ptr = storage.as_mut_ptr().cast::<u8>();
    let offset = ptr.align_offset(page);
    let bytes = std::mem::size_of_val(storage).saturating_sub(offset);
    let len = bytes - bytes % page;
    if len != 0 {
        // SAFETY: the mutable slice covers exclusively owned, unused storage.
        // Both bounds are inside the allocation and page aligned, so this
        // never covers allocator metadata or live entries. Failure is harmless.
        unsafe { libc::madvise(ptr.add(offset).cast(), len, libc::MADV_DONTNEED) };
    }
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
            values: SortValues::Names,
            order: SortOrder::default(),
            groups: None,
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
        pub(super) showing_count: Cell<bool>,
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
        pub(super) filter_options: Cell<SearchOptions>,
        pub(super) matcher: RefCell<Option<Box<SearchQuery>>>,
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
            self.apply(&text, SearchOptions::default());
        }

        pub(super) fn apply(&self, text: &str, options: SearchOptions) -> bool {
            if *self.filter_text.borrow() == text && self.filter_options.get() == options {
                return false;
            }
            let next = options
                .active(text)
                .then(|| Box::new(SearchQuery::new(text, options)));
            let narrows = self
                .matcher
                .borrow()
                .as_ref()
                .zip(next.as_ref())
                .is_some_and(|(previous, next)| next.refines(previous));
            let previous = self.matcher.replace(next);
            self.filter_options.set(options);
            text.clone_into(&mut self.filter_text.borrow_mut());
            if previous.is_some() || options.active(text) {
                self.obj().refilter(narrows);
            }
            true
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
            static SIGNAL: std::sync::OnceLock<[glib::subclass::Signal; 5]> =
                std::sync::OnceLock::new();
            SIGNAL.get_or_init(|| {
                [
                    glib::subclass::Signal::builder("sort-changed").build(),
                    glib::subclass::Signal::builder("sort-applied").build(),
                    glib::subclass::Signal::builder("leaving").build(),
                    glib::subclass::Signal::builder("navigation-cancelled").build(),
                    glib::subclass::Signal::builder("space-refresh").build(),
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
                && entry.file_type() == info.file_type()
                && info.is_hidden() == entry.hidden()
                && info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK) == entry.is_symlink()
                && crate::read_denied(&info) == entry.read_denied()
                && info.display_name().as_str() == entry.display_name()
                && info.attribute_string(GROUP_HEADING).as_deref() == heading
            {
                return Some(info.upcast());
            }
            let info = gio::FileInfo::new();
            info.set_name(entry.name());
            info.set_display_name(entry.display_name());
            info.set_file_type(entry.file_type());
            info.set_is_hidden(entry.hidden());
            if entry.is_symlink() {
                info.set_is_symlink(true);
            }
            if entry.read_denied() {
                info.set_attribute_boolean("access::can-read", false);
            }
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
    pub(crate) fn filter_options(&self) -> SearchOptions {
        self.imp().filter_options.get()
    }

    pub(crate) fn invalid_filter(&self) -> bool {
        self.imp()
            .matcher
            .borrow()
            .as_deref()
            .is_some_and(SearchQuery::invalid)
    }

    pub(crate) fn is_filtered(&self) -> bool {
        self.imp().matcher.borrow().is_some()
    }

    pub(crate) fn set_filter(&self, text: &str, options: SearchOptions) {
        if self.imp().apply(text, options) {
            self.notify_filter_text();
        }
    }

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
            rows.snapshot.entries[i].hidden(),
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
                hidden |= entry.hidden();
                if let Some(pos) = rows.visible.position(i) {
                    positions.add(pos as u32);
                }
            }
        }
        (positions, hidden)
    }

    pub(super) fn connect_space_refresh(
        &self,
        update: impl Fn(&Self) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "space-refresh",
            false,
            glib::closure_local!(move |directory: Directory| update(&directory)),
        )
    }

    // A filesystem can change while the visible rows stay identical.
    // Conversely, filtering and sorting change rows without affecting space.
    pub(super) fn refresh_space(&self) {
        if self.is_local() || self.imp().remote.get() {
            self.emit_by_name::<()>("space-refresh", &[]);
        }
    }

    pub(super) fn refresh(&self) {
        let Some(folder) = self.file() else { return };
        self.refresh_space();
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
        self.refresh_space();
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
            if self.is_local() {
                // Direct edits rely on this fallback when no monitor is available.
                self.refresh_space();
            }
            self.mark_rescan();
            self.schedule_refresh();
        }
    }

    pub(super) fn may_open(&self, position: u32) -> bool {
        self.imp()
            .rows
            .borrow()
            .at(position as usize)
            .is_some_and(|e| !e.read_denied())
    }

    pub(super) fn child_folder(&self, position: u32) -> Option<gio::File> {
        let rows = self.imp().rows.borrow();
        let entry = rows.at(position as usize)?;
        // Selection may trigger previews, so never traverse a link automatically.
        if entry.file_type() != gio::FileType::Directory
            || entry.is_symlink()
            || entry.read_denied()
        {
            return None;
        }
        Some(self.file()?.child(entry.name()))
    }

    pub(super) fn is_symlink_at(&self, position: u32) -> bool {
        self.imp()
            .rows
            .borrow()
            .at(position as usize)
            .is_some_and(Entry::is_symlink)
    }

    pub(super) fn can_duplicate(&self, selected: &gtk::Bitset) -> bool {
        let Some((iter, first)) = gtk::BitsetIter::init_first(selected) else {
            return false;
        };
        let rows = self.imp().rows.borrow();
        std::iter::once(first).chain(iter).all(|i| {
            rows.at(i as usize).is_some_and(|e| {
                e.is_symlink()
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
            .is_some_and(|entry| entry.file_type() == gio::FileType::Regular && !entry.is_symlink())
    }

    pub(super) fn selected_paths(&self, selected: &gtk::Bitset) -> Option<SelectedPaths> {
        self.snapshot_names(selected, self.local_path()?, |_| {})
    }

    // A large Trash confirmation can outlive a selection or a folder change.
    // Compare the packed names without allocating a second copy of the list.
    pub(super) fn matches_selection(&self, selected: &gtk::Bitset, paths: &SelectedPaths) -> bool {
        let (folder, mut names) = paths.basenames();
        if self.local_path().as_deref() != Some(folder) || selected.size() != paths.len() as u64 {
            return false;
        }
        let Some((iter, first)) = gtk::BitsetIter::init_first(selected) else {
            return false;
        };
        let rows = self.imp().rows.borrow();
        std::iter::once(first).chain(iter).all(|position| {
            rows.at(position as usize).is_some_and(|entry| {
                names
                    .next()
                    .is_some_and(|name| name.to_bytes() == entry.name().as_os_str().as_bytes())
            })
        })
    }

    // Always consult the current listing. A delayed read or dialog may have
    // outlived the share's availability or a filesystem read-only update.
    pub(crate) fn capabilities(&self) -> Capabilities {
        let state = self.imp();
        let backend = state
            .file
            .borrow()
            .as_ref()
            .map(crate::places::backend)
            .unwrap_or_default();
        let mut access = backend.capabilities();
        if backend == Backend::Remote {
            access.stale = !self.is_ready() || self.has_error();
            access.read_only = self.read_only();
        }
        access
    }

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
            let kind = if entry.is_symlink() {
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
        self.set_sort_order(self.sort_order().activate(key));
        self.sort_order()
    }

    pub(crate) fn set_sort_order(&self, order: SortOrder) {
        if self.is_library()
            || order.key == SortKey::Deleted && !self.is_trash()
            || self.sort_order() == order
        {
            return;
        }
        self.imp().sort.set(order);
        // The controls reflect requested order even during an asynchronous scan.
        self.emit_by_name::<()>("sort-changed", &[]);
        self.reorder();
    }

    pub(crate) fn group_by(&self, choice: GroupBy) {
        if !self.is_library() && self.imp().group.replace(choice) != choice {
            self.reorder();
        }
    }

    fn reorder(&self) {
        let state = self.imp();
        // Keep the chosen order for retry. A sort alone cannot restore the
        // monitor after a failed worker or reconnect a stale remote folder.
        if self.has_error() && state.monitor.borrow().is_none() && state.scan.borrow().is_none() {
            return;
        }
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
                // Authentication or retry may have made an earlier, failed
                // filesystem query possible without changing the URI.
                self.refresh_space();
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
        self.refresh_space();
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
        if query.as_deref().is_some_and(SearchQuery::invalid) {
            return Rows {
                snapshot,
                visible: VisibleRows::default(),
            };
        }
        let entries = &snapshot.entries;
        let include = |i: usize| {
            let entry = &entries[i];
            (show_hidden || !entry.hidden())
                && query.as_ref().is_none_or(|q| q.matches_entry(entry))
        };
        let visible = if let Some(groups) = &snapshot.groups {
            groups.visible(entries.len(), include)
        } else if query.is_none() {
            if show_hidden {
                VisibleRows::all(entries.len())
            } else {
                // Keep the unfiltered scan independent of the search matcher.
                VisibleRows::from_positions(
                    entries
                        .iter()
                        .enumerate()
                        .filter_map(|(i, entry)| (!entry.hidden()).then_some(i)),
                )
            }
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
                    .filter(|&i| matcher.matches_entry(&snapshot.entries[i]));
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
            0 if self.is_filtered() => "No matches".into(),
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
        if state.remote.get() && state.ready.get() && state.showing_count.get() {
            self.update_count();
        }
    }

    // The status bar renders numeric counts itself. Preserve other messages,
    // including empty-folder explanations and the remote monitor warning.
    pub(super) fn status_message(&self) -> String {
        let state = self.imp();
        if !state.showing_count.get() || self.n_items() == 0 {
            return self.status();
        }
        if state.remote.get() && state.monitor.borrow().is_none() {
            return NO_MONITOR.into();
        }
        String::new()
    }

    pub(super) fn update_count(&self) {
        let mut text = self.count_text();
        if self.imp().remote.get() && self.imp().monitor.borrow().is_none() {
            text.push_str(" · ");
            text.push_str(NO_MONITOR);
        }
        self.imp().showing_count.set(true);
        self.imp().status.replace(text);
        self.notify_status();
    }

    pub(super) fn set_status_text(&self, message: &str) {
        self.imp().showing_count.set(false);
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
