mod remote;
mod sort;

#[cfg(test)]
pub(crate) use sort::SORT_QUERIES;

pub(crate) use sort::{SortKey, SortOrder, SortValues, merge_sorted, resort};

use std::{
    collections::HashSet,
    ffi::{CStr, OsStr, OsString},
    fs, io,
    io::{BufRead, Read},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    sync::Arc,
};

use gtk::{
    gio, glib,
    glib::translate::{FromGlib, IntoGlib},
    prelude::*,
};

use crate::trash::Generation;
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, FileType, Mode, OFlags, RawDir, open, statat},
    io::Errno,
};

#[derive(Debug, PartialEq, Eq)]
struct TrashName {
    key: PathBuf,
    alternate_display: Option<Box<str>>,
    generation: Option<Generation>,
}

// Keep the inline variant within the same space as a chunk pointer and offsets.
const INLINE_NAME_BYTES: usize = 14;

#[derive(Clone, Debug)]
enum Filename {
    // Unpacked GIO names become shared slices when their batch finishes.
    // An unusually long provider name can keep its own complete string.
    Whole(Arc<String>),
    Inline {
        len: u8,
        bytes: [u8; INLINE_NAME_BYTES],
    },
    Packed {
        names: Arc<String>,
        start: u16,
        end: u16,
    },
    Remote {
        chunk: Arc<remote::Chunk>,
        start: u16,
        end: u16,
        index: u8,
        media: u8,
    },
    RemoteAlias {
        chunk: Arc<remote::Chunk>,
        alias: u8,
        index: u8,
        media: u8,
    },
    // Keep both names only when GIO uses a different spelling for display.
    Alternate(Box<(PathBuf, String)>),
    // Incremental snapshots share each Trash record. Ordinary directory
    // entries keep their compact representation and have no generation field.
    Trash(Arc<TrashName>),
}

impl Filename {
    fn display_name(&self) -> &str {
        match self {
            Self::Whole(name) => name,
            Self::Inline { len, bytes } => {
                // SAFETY: capped byte length and contents come from a valid str.
                unsafe { std::str::from_utf8_unchecked(&bytes[..usize::from(*len)]) }
            }
            Self::Packed { names, start, end } => &names[usize::from(*start)..usize::from(*end)],
            Self::Remote {
                chunk, start, end, ..
            } => chunk.text(*start, *end),
            Self::RemoteAlias { chunk, alias, .. } => &chunk.aliases[usize::from(*alias)].1,
            Self::Alternate(pair) => &pair.1,
            Self::Trash(row) => row.alternate_display.as_deref().unwrap_or_else(|| {
                row.key
                    .to_str()
                    .expect("raw key equals its UTF-8 display name")
            }),
        }
    }

    fn name(&self) -> &Path {
        match self {
            Self::RemoteAlias { chunk, alias, .. } => &chunk.aliases[usize::from(*alias)].0,
            Self::Alternate(pair) => &pair.0,
            Self::Trash(row) => &row.key,
            ordinary => Path::new(ordinary.display_name()),
        }
    }

    fn inline(text: &str) -> Option<Self> {
        let mut bytes = [0; INLINE_NAME_BYTES];
        bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        Some(Self::Inline {
            len: text.len() as u8,
            bytes,
        })
    }

    fn ordinary(text: String) -> Self {
        Self::inline(&text).unwrap_or_else(|| Self::Whole(Arc::new(text)))
    }

    fn with_display_name(raw: PathBuf, display: String) -> Self {
        if raw.as_os_str() == OsStr::new(&display) {
            Self::ordinary(display)
        } else {
            Self::Alternate(Box::new((raw, display)))
        }
    }
}

impl PartialEq for Filename {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Trash(a), Self::Trash(b)) => a == b,
            (Self::Trash(_), _) | (_, Self::Trash(_)) => false,
            _ => self.display_name() == other.display_name() && self.name() == other.name(),
        }
    }
}

impl Eq for Filename {}

// GIO's Rust enum carries an extra discriminant for unknown future values.
// Keep its complete C representation in each row, including those values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileKind(gio::ffi::GFileType);

impl From<gio::FileType> for FileKind {
    fn from(kind: gio::FileType) -> Self {
        Self(kind.into_glib())
    }
}

impl PartialEq<gio::FileType> for FileKind {
    fn eq(&self, other: &gio::FileType) -> bool {
        self.0 == other.into_glib()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    filename: Filename,
    pub kind: FileKind,
    pub hidden: bool,
    pub is_symlink: bool,
    pub read_denied: bool,
}

impl Entry {
    pub(super) fn from_info(info: &gio::FileInfo) -> Self {
        // WebDAV and other virtual backends can omit requested attributes.
        // GFileInfo's typed getters require them to be present.
        let name = info.name();
        let display = info
            .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_DISPLAY_NAME)
            .unwrap_or_else(|| glib::filename_display_name(&name));
        let kind = if info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_TYPE) {
            info.file_type()
        } else {
            gio::FileType::Unknown
        };
        let hidden = if info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_IS_HIDDEN) {
            info.is_hidden()
        } else {
            name.as_os_str().as_bytes().starts_with(b".")
        };
        Self {
            filename: Filename::with_display_name(name, display.into()),
            kind: kind.into(),
            hidden,
            read_denied: crate::read_denied(info),
            is_symlink: kind == gio::FileType::SymbolicLink
                || (info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
                    && info.is_symlink()),
        }
    }

    pub(super) fn from_trash_info(info: &gio::FileInfo) -> Self {
        let key = info.name();
        let display = info.display_name();
        let alternate_display =
            (key.as_os_str() != OsStr::new(display.as_str())).then(|| display.as_str().into());
        Self {
            filename: Filename::Trash(Arc::new(TrashName {
                key,
                alternate_display,
                generation: Generation::from_info(info),
            })),
            kind: info.file_type().into(),
            hidden: info.is_hidden(),
            is_symlink: info.is_symlink(),
            read_denied: false,
        }
    }

    pub(super) fn file_type(&self) -> gio::FileType {
        // SAFETY: the value came from IntoGlib; unrecognized C values round-trip.
        unsafe { gio::FileType::from_glib(self.kind.0) }
    }

    pub(super) fn generation(&self) -> Option<Generation> {
        match &self.filename {
            Filename::Trash(row) => row.generation,
            _ => None,
        }
    }

    pub(super) fn name(&self) -> &Path {
        self.filename.name()
    }

    pub(super) fn display_name(&self) -> &str {
        self.filename.display_name()
    }

    pub(super) fn grouping_name(&self) -> &Path {
        // A Trash key may be completely unrelated to the original filename.
        match self.filename {
            Filename::Trash(_) => Path::new(self.display_name()),
            _ => self.name(),
        }
    }

    pub(super) fn sort_key(&self) -> (bool, &str, &Path) {
        (
            self.kind != gio::FileType::Directory,
            self.display_name(),
            self.name(),
        )
    }
}

fn io_error(err: io::Error) -> glib::Error {
    let kind = err
        .raw_os_error()
        .map_or(gio::IOErrorEnum::Failed, gio::io_error_from_errno);
    glib::Error::new(kind, &err.to_string())
}

pub(super) fn hidden_names(
    folder: &Path,
    cancel: &gio::Cancellable,
) -> Result<HashSet<OsString>, glib::Error> {
    let mut names = HashSet::new();
    // .hidden is optional and may be a FIFO or a symlink. Check the opened fd
    // before reading it so a concurrent replacement cannot block this worker.
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(folder.join(".hidden"))
    else {
        return Ok(names);
    };
    let Ok(metadata) = file.metadata() else {
        return Ok(names);
    };
    if metadata.is_file() && metadata.len() > 0 {
        for line in io::BufReader::new(file.take(metadata.len())).split(b'\n') {
            cancel.set_error_if_cancelled()?;
            let Ok(mut line) = line else { break };
            // GIO treats the manifest as a NUL-terminated byte string.
            let end = line.iter().position(|byte| *byte == 0);
            if let Some(at) = end {
                line.truncate(at);
            }
            if !line.is_empty() {
                names.insert(OsString::from_vec(line));
            }
            if end.is_some() {
                break;
            }
        }
    }
    Ok(names)
}

// Delay publishing a chunk until its bytes are complete. Ready rows stay in
// enumeration order with pending rows so GIO's parallel sort keys still align.
enum PendingEntry {
    Ready(Entry),
    InChunk {
        start: u16,
        end: u16,
        kind: FileKind,
        hidden: bool,
        is_symlink: bool,
        read_denied: bool,
    },
}

#[derive(Default)]
pub(super) struct EntryBatch {
    entries: Vec<Entry>,
    pending: Vec<PendingEntry>,
    text: String,
}

impl EntryBatch {
    pub(super) fn push(&mut self, entry: Entry) {
        if let Filename::Whole(text) = &entry.filename
            && text.len() <= usize::from(u16::MAX)
        {
            self.push_text(
                text,
                entry.kind,
                entry.hidden,
                entry.is_symlink,
                entry.read_denied,
            );
        } else {
            self.ready(entry);
        }
    }

    fn ready(&mut self, entry: Entry) {
        if self.pending.is_empty() {
            self.entries.push(entry);
        } else {
            self.pending.push(PendingEntry::Ready(entry));
            if self.pending.len() == 256 {
                self.flush();
            }
        }
    }

    fn push_text(
        &mut self,
        text: &str,
        kind: FileKind,
        hidden: bool,
        is_symlink: bool,
        read_denied: bool,
    ) {
        if let Some(filename) = Filename::inline(text) {
            self.ready(Entry {
                filename,
                kind,
                hidden,
                is_symlink,
                read_denied,
            });
            return;
        }
        if text.len() > usize::from(u16::MAX) {
            self.ready(Entry {
                filename: Filename::Whole(Arc::new(text.to_owned())),
                kind,
                hidden,
                is_symlink,
                read_denied,
            });
            return;
        }
        if text.len() > usize::from(u16::MAX) - self.text.len() {
            self.flush();
        }
        let start = self.text.len() as u16;
        self.text.push_str(text);
        let end = self.text.len() as u16;
        self.pending.push(PendingEntry::InChunk {
            start,
            end,
            kind,
            hidden,
            is_symlink,
            read_denied,
        });
        if self.pending.len() == 256 {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut text = std::mem::take(&mut self.text);
        text.shrink_to_fit();
        let names = Arc::new(text);
        self.entries
            .extend(self.pending.drain(..).map(|entry| match entry {
                PendingEntry::Ready(entry) => entry,
                PendingEntry::InChunk {
                    start,
                    end,
                    kind,
                    hidden,
                    is_symlink,
                    read_denied,
                } => Entry {
                    filename: Filename::Packed {
                        names: names.clone(),
                        start,
                        end,
                    },
                    kind,
                    hidden,
                    is_symlink,
                    read_denied,
                },
            }));
    }

    pub(super) fn finish(mut self) -> Vec<Entry> {
        self.flush();
        self.entries
    }
}

fn native_kind(
    fd: &OwnedFd,
    name: &CStr,
    mut kind: FileType,
) -> Result<Option<(FileKind, bool)>, glib::Error> {
    if kind == FileType::Unknown {
        // Some filesystems leave d_type unset. Anchor both lookups to the
        // open directory, even if its pathname changes during enumeration.
        kind = match statat(fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => FileType::from_raw_mode(stat.st_mode),
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(io_error(error.into())),
        };
    }
    let is_symlink = kind == FileType::Symlink;
    if is_symlink && let Ok(stat) = statat(fd, name, AtFlags::empty()) {
        kind = FileType::from_raw_mode(stat.st_mode);
    }
    let kind = match kind {
        FileType::RegularFile => gio::FileType::Regular,
        FileType::Directory => gio::FileType::Directory,
        FileType::Symlink => gio::FileType::SymbolicLink,
        _ => gio::FileType::Special,
    };
    Ok(Some((kind.into(), is_symlink)))
}

fn visit_native(
    fd: &OwnedFd,
    cancel: &gio::Cancellable,
    mut visit: impl FnMut(&OsStr, FileKind, bool),
) -> Result<(), glib::Error> {
    // Linux dirent64 record lengths are u16. Allow enough space for even
    // the longest record after RawDir aligns the start of its buffer.
    let mut buffer = Vec::with_capacity(65_536 + std::mem::align_of::<u64>());
    let mut children = RawDir::new(fd, buffer.spare_capacity_mut());
    let mut index = 0usize;
    while let Some(result) = children.next() {
        if index.is_multiple_of(256) {
            cancel.set_error_if_cancelled()?;
        }
        index += 1;
        let child = match result {
            Ok(child) => child,
            Err(Errno::INTR) => continue,
            Err(Errno::NOENT) => break, // an unlinked, open directory reached EOF
            Err(error) => return Err(io_error(error.into())),
        };
        let raw = child.file_name();
        let name = OsStr::from_bytes(raw.to_bytes());
        if name != "."
            && name != ".."
            && let Some((kind, is_symlink)) = native_kind(fd, raw, child.file_type())?
        {
            visit(name, kind, is_symlink);
        }
    }
    cancel.set_error_if_cancelled()
}

fn native_entries(folder: &Path, cancel: &gio::Cancellable) -> Result<Vec<Entry>, glib::Error> {
    let fd = open(
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| io_error(err.into()))?;
    let hidden_names = hidden_names(folder, cancel)?;
    let utf8 = glib::filename_charsets().0;
    let mut entries = EntryBatch::default();
    visit_native(&fd, cancel, |name, kind, is_symlink| {
        let hidden = name.as_bytes().starts_with(b".") || hidden_names.contains(name);
        if utf8
            && let Some(text) = name.to_str()
            && !text.contains('\u{fffd}')
        {
            entries.push_text(text, kind, hidden, is_symlink, false);
        } else {
            // GIO handles locale conversion and the localized invalid-encoding suffix.
            let display = gio::File::for_path(folder.join(name))
                .query_info(
                    gio::FILE_ATTRIBUTE_STANDARD_DISPLAY_NAME,
                    gio::FileQueryInfoFlags::NONE,
                    Some(cancel),
                )
                .map(|info| info.display_name().to_string())
                .unwrap_or_else(|_| glib::filename_display_name(name).to_string());
            entries.push(Entry {
                filename: Filename::with_display_name(name.into(), display),
                kind,
                hidden,
                is_symlink,
                read_denied: false,
            });
        }
    })?;
    Ok(entries.finish())
}

pub(super) const TRASH_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::is-symlink,standard::target-uri,unix::device,unix::inode";

fn gio_entries(
    folder: &gio::File,
    key: SortKey,
    cancel: &gio::Cancellable,
) -> Result<(Vec<Entry>, SortValues), glib::Error> {
    let trash = folder.has_uri_scheme("trash");
    let (basic, flags) = if trash {
        (TRASH_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS)
    } else {
        (
            "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::is-symlink",
            gio::FileQueryInfoFlags::NONE,
        )
    };
    // Native rows deliberately avoid per-file permission lookups. Request
    // remote read access in the existing enumeration, never in a second pass.
    let mut remote = (!trash && !folder.is_native()).then(remote::Batch::default);
    let attributes = if remote.is_some() {
        std::borrow::Cow::Owned(format!(
            "{basic},access::can-read,standard::size,standard::fast-content-type,{}",
            SortKey::Modified.attributes()
        ))
    } else if key == SortKey::Name {
        std::borrow::Cow::Borrowed(basic)
    } else {
        std::borrow::Cow::Owned(format!("{basic},{}", key.attributes()))
    };
    let children = folder.enumerate_children(&attributes, flags, Some(cancel))?;
    let mut entries = EntryBatch::default();
    let mut values = SortValues::with_capacity(key, 0);
    while let Some(info) = children.next_file(Some(cancel))? {
        let entry = if trash {
            Entry::from_trash_info(&info)
        } else {
            Entry::from_info(&info)
        };
        if key != SortKey::Name {
            values.push(key.value_from_info(&info, entry.file_type()));
        }
        if let Some(batch) = &mut remote {
            batch.push(entry, &info);
        } else {
            entries.push(entry);
        }
    }
    Ok((
        remote.map_or_else(|| entries.finish(), remote::Batch::finish),
        values,
    ))
}

// Keep stalled kernel calls from growing GIO's shared worker pool or
// exhausting it for unrelated UI operations. Queued requests check their
// cancellation token before touching the filesystem.
fn worker<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = std::thread::Result<T>> {
    static POOL: std::sync::OnceLock<glib::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| glib::ThreadPool::shared(Some(4)).expect("directory worker pool"))
        .push_future(task)
        .expect("directory worker")
}

// A cancelled kernel read can outlive its pane. Repeatedly opening that
// same mount path must not consume every worker. Wait for that path on the
// caller's main context, without probing the mount or blocking a pool slot.
// The first visit still dispatches synchronously, before GTK starts up.
pub(crate) fn folder_worker<T: Send + 'static>(
    folder: gio::File,
    cancel: gio::Cancellable,
    task: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = std::thread::Result<T>> {
    use futures_util::{future::Either, lock::Mutex};
    use std::{cell::RefCell, collections::HashMap, sync::Weak};

    thread_local! {
        static ACTIVE: RefCell<HashMap<PathBuf, Weak<Mutex<()>>>> = RefCell::default();
    }
    let path = folder.is_native().then(|| folder.path()).flatten();
    let slot = path.map(|path| {
        ACTIVE.with_borrow_mut(|active| {
            if let Some(slot) = active.get(&path).and_then(Weak::upgrade) {
                return slot;
            }
            active.retain(|_, entry| entry.strong_count() != 0);
            let slot = Arc::new(Mutex::new(()));
            active.insert(path, Arc::downgrade(&slot));
            slot
        })
    });
    let dispatch = move |guard| {
        worker(move || {
            let _guard = guard;
            task()
        })
    };
    let guard = slot.as_ref().and_then(|slot| slot.try_lock_owned());
    if let Some(slot) = slot
        && guard.is_none()
    {
        return Either::Right(async move {
            // A cancelled scan still returns its captured change journal.
            // The task checks cancellation before touching the filesystem.
            let guard = gio::CancellableFuture::new(slot.lock_owned(), cancel)
                .await
                .ok();
            dispatch(guard).await
        });
    }
    Either::Left(dispatch(guard))
}

// A typed remote location must be readable before navigation commits. Keep
// that enumeration for the directory model rather than listing it twice.
#[derive(Clone)]
pub(crate) struct RemoteListing {
    key: SortKey,
    rows: Arc<(Vec<Entry>, SortValues)>,
}

impl RemoteListing {
    pub(crate) async fn read(folder: &gio::File, key: SortKey) -> Result<Self, glib::Error> {
        Self::read_after(folder, key, None).await
    }

    pub(crate) async fn read_after(
        folder: &gio::File,
        key: SortKey,
        changed: Option<std::time::Instant>,
    ) -> Result<Self, glib::Error> {
        use futures_util::{
            FutureExt,
            future::{LocalBoxFuture, WeakShared},
        };
        use std::{cell::RefCell, collections::HashMap};
        type Read = LocalBoxFuture<'static, Result<RemoteListing, glib::Error>>;
        type Pending = (std::time::Instant, WeakShared<Read>);
        thread_local! {
            static LISTINGS: RefCell<HashMap<String, Pending>> = RefCell::default();
        }
        // A split view can open the same folder in two panes in one turn.
        // Share the enumeration only while another caller still needs it.
        let uri = folder.uri().to_string();
        LISTINGS
            .with_borrow_mut(|pending| {
                // Never satisfy a monitor event or completed write with a
                // listing that started before that change was observed.
                if let Some((started, read)) = pending.get(&uri)
                    && changed.is_none_or(|time| time <= *started)
                    && let Some(read) = read.upgrade()
                {
                    return read;
                }
                pending.retain(|_, (_, read)| read.upgrade().is_some());
                let started = std::time::Instant::now();
                let read = gio::GioFuture::new(folder, move |folder, cancel, reply| {
                    let folder = folder.clone();
                    let cancel = cancel.clone();
                    drop(worker(move || {
                        if cancel.is_cancelled() {
                            return;
                        }
                        reply.resolve(gio_entries(&folder, key, &cancel).map(|rows| Self {
                            key,
                            rows: Arc::new(rows),
                        }));
                    }));
                })
                .boxed_local()
                .shared();
                pending.insert(uri, (started, read.downgrade().unwrap()));
                read
            })
            .await
    }

    pub(crate) fn sort(
        self,
        folder: &gio::File,
        order: SortOrder,
        cancel: &gio::Cancellable,
    ) -> Result<(Vec<Entry>, SortValues), glib::Error> {
        // Usually the only owner. A second concurrent view needs its own
        // order but can retain the same underlying compact name batches.
        let (mut entries, mut values) = Arc::unwrap_or_clone(self.rows);
        if order.key == SortKey::Name {
            values = SortValues::Names;
        } else if order.key != self.key {
            let Some(column) = remote::values(&entries, order.key) else {
                return scan_sorted(folder, order, cancel);
            };
            values = column;
        }
        values.arrange(&mut entries, order, cancel)?;
        Ok((entries, values))
    }
}

// The sort and grouping keys can be different. Preserve sort order while
// collecting modification times in one worker pass, including on GIO mounts.
pub(crate) fn modified_values(
    folder: &gio::File,
    entries: &[Entry],
    cancel: &gio::Cancellable,
    cached: impl FnMut(&Entry) -> Option<sort::Value>,
) -> Result<SortValues, glib::Error> {
    if folder.is_native()
        && let Some(path) = folder.path()
    {
        return sort::native_values(&path, entries, SortKey::Modified, cancel, cached);
    }
    if let Some(values) = remote::values(entries, SortKey::Modified) {
        return Ok(values);
    }
    let (remote, times) = gio_entries(folder, SortKey::Modified, cancel)?;
    let by_name: std::collections::HashMap<_, _> = remote
        .iter()
        .enumerate()
        .map(|(i, entry)| (entry.name(), times.get(i)))
        .collect();
    let mut values = SortValues::with_capacity(SortKey::Modified, entries.len());
    for entry in entries {
        values.push(by_name.get(entry.name()).copied().flatten());
    }
    Ok(values)
}

pub(crate) fn scan_sorted(
    folder: &gio::File,
    order: SortOrder,
    cancel: &gio::Cancellable,
) -> Result<(Vec<Entry>, SortValues), glib::Error> {
    cancel.set_error_if_cancelled()?;
    if folder.is_native()
        && let Some(path) = folder.path()
    {
        let mut entries = native_entries(&path, cancel)?;
        let mut values = sort::native_values(&path, &entries, order.key, cancel, |_| None)?;
        values.arrange(&mut entries, order, cancel)?;
        return Ok((entries, values));
    }
    // Virtual backends can return a whole batch of requested attributes per
    // enumeration. Avoid an extra query for every remote file.
    let (mut entries, mut values) = gio_entries(folder, order.key, cancel)?;
    values.arrange(&mut entries, order, cancel)?;
    Ok((entries, values))
}

#[cfg(test)]
pub(super) fn scan(
    folder: &gio::File,
    cancel: &gio::Cancellable,
) -> Result<Vec<Entry>, glib::Error> {
    scan_sorted(folder, SortOrder::default(), cancel).map(|(entries, _)| entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    #[test]
    fn simultaneous_listings_share_work_and_refresh_starts_fresh() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let dir = tempfile::tempdir().unwrap();
                    let folder = gio::File::for_path(dir.path());
                    let (first, second) = futures_util::future::join(
                        RemoteListing::read(&folder, SortKey::Name),
                        RemoteListing::read(&folder, SortKey::Size),
                    )
                    .await;
                    let first = first.unwrap();
                    let second = second.unwrap();
                    assert!(Arc::ptr_eq(&first.rows, &second.rows));
                    fs::write(dir.path().join("later"), []).unwrap();
                    let fresh = RemoteListing::read(&folder, SortKey::Name).await.unwrap();
                    assert_eq!(fresh.rows.0.len(), 1);
                    assert!(first.rows.0.is_empty());
                })
            })
            .unwrap();
    }

    #[test]
    fn newer_change_bypasses_inflight_listing_and_shares_only_its_replacement() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let dir = tempfile::tempdir().unwrap();
                    let folder = gio::File::for_path(dir.path());
                    // Join polls the first reader before the change. Both
                    // replacements start before the context dispatches callbacks.
                    let (stale, (first, second)) = futures_util::future::join(
                        RemoteListing::read(&folder, SortKey::Name),
                        async {
                            let changed = Some(std::time::Instant::now());
                            futures_util::future::join(
                                RemoteListing::read_after(&folder, SortKey::Name, changed),
                                RemoteListing::read_after(&folder, SortKey::Name, changed),
                            )
                            .await
                        },
                    )
                    .await;
                    let first = first.unwrap();
                    assert!(!Arc::ptr_eq(&stale.unwrap().rows, &first.rows));
                    assert!(Arc::ptr_eq(&first.rows, &second.unwrap().rows));
                })
            })
            .unwrap()
    }

    #[test]
    fn remote_rows_handle_missing_optional_attributes() {
        let info = gio::FileInfo::new();
        info.set_name("reports");
        let row = Entry::from_info(&info);
        assert_eq!(row.display_name(), "reports");
        assert_eq!(row.file_type(), gio::FileType::Unknown);
        assert!(!row.hidden && !row.is_symlink);

        info.set_name(".config");
        info.set_file_type(gio::FileType::Directory);
        let row = Entry::from_info(&info);
        assert!(row.hidden && !row.is_symlink);
        assert_eq!(row.file_type(), gio::FileType::Directory);

        info.set_is_hidden(false);
        info.set_is_symlink(true);
        let row = Entry::from_info(&info);
        assert!(!row.hidden && row.is_symlink);
    }

    #[test]
    fn file_type_round_trips_unknown_provider_values() {
        let info = gio::FileInfo::new();
        info.set_name("a");
        info.set_display_name("a");
        info.set_is_hidden(false);
        info.set_is_symlink(false);
        for raw in [-123, 0, 1, 2, 3, 4, 5, 6, 4096] {
            // SAFETY: GFileType preserves unrecognized i32 values as __Unknown.
            let kind = unsafe { gio::FileType::from_glib(raw) };
            info.set_file_type(kind);
            let entry = Entry::from_info(&info);
            assert!(entry.kind == kind);
            assert_eq!(entry.file_type(), kind);
        }
    }

    #[test]
    fn file_order_preserves_display_name_byte_order() {
        let prefix = "a".repeat(220);
        let names = [
            "",
            "A",
            "a",
            "á",
            "📁",
            &format!("{prefix}a"),
            &format!("{prefix}é"),
        ];
        let mut entries = names
            .iter()
            .rev()
            .map(|&name| Entry {
                filename: Filename::ordinary(name.to_string()),
                kind: gio::FileType::Regular.into(),
                hidden: false,
                is_symlink: false,
                read_denied: false,
            })
            .collect::<Vec<_>>();
        entries.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        let mut expected = names;
        expected.sort();
        assert_eq!(
            entries.iter().map(Entry::display_name).collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn matching_names_share_bytes_and_display_aliases_keep_the_path() {
        for display in ["original", "localized"] {
            let entry = Entry {
                filename: Filename::with_display_name("original".into(), display.into()),
                kind: gio::FileType::Regular.into(),
                hidden: false,
                is_symlink: false,
                read_denied: false,
            };
            assert_eq!(entry.name(), Path::new("original"));
            assert_eq!(entry.display_name(), display);
            if display == "original" {
                assert_eq!(
                    entry.name().as_os_str().as_bytes().as_ptr(),
                    entry.display_name().as_ptr()
                );
            }
        }
    }

    #[test]
    fn ordinary_names_share_bounded_chunks_and_remain_valid_after_removal() {
        let mut batch = EntryBatch::default();
        for i in 0..260 {
            batch.push(Entry {
                filename: Filename::ordinary(format!("long-name-for-📂-{i}")),
                kind: gio::FileType::Regular.into(),
                hidden: false,
                is_symlink: false,
                read_denied: false,
            });
        }
        let entries = batch.finish();
        let chunk = |index: usize| match &entries[index].filename {
            Filename::Packed { names, .. } => Arc::downgrade(names),
            _ => panic!("ordinary names should be packed"),
        };
        let first = chunk(0);
        assert!(first.ptr_eq(&chunk(255)));
        assert!(!first.ptr_eq(&chunk(256)));
        let survivor = entries[259].clone();
        drop(entries);
        assert!(first.upgrade().is_none());
        assert_eq!(survivor.name(), Path::new("long-name-for-📂-259"));
    }

    #[test]
    fn mixed_inline_and_packed_names_preserve_order_at_byte_boundaries() {
        let names = [
            "a".to_owned(),
            "📂📂📂é".to_owned(), // exactly 14 UTF-8 bytes
            "📂📂📂é!".to_owned(),
            "x".repeat(usize::from(u16::MAX) - 14),
            "short".into(),
            "y".repeat(usize::from(u16::MAX) + 1),
            "another-long-filename".into(),
        ];
        let mut batch = EntryBatch::default();
        for name in &names {
            batch.push_text(name, gio::FileType::Regular.into(), false, false, false);
        }
        let entries = batch.finish();
        assert!(matches!(entries[1].filename, Filename::Inline { .. }));
        assert!(matches!(entries[2].filename, Filename::Packed { .. }));
        for (entry, name) in entries.iter().zip(&names) {
            assert_eq!(entry.display_name(), name);
            assert_eq!(entry.name(), Path::new(name));
        }
    }

    #[test]
    fn unknown_types_and_links_are_resolved_in_the_open_directory() {
        let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-dirent-XXXXXX")).unwrap();
        let original = root.join("original");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("file"), []).unwrap();
        symlink("file", original.join("link")).unwrap();
        symlink("absent", original.join("dangling")).unwrap();
        let fd = open(&original, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        fs::rename(&original, root.join("moved")).unwrap();
        fs::create_dir(&original).unwrap();
        fs::create_dir(original.join("file")).unwrap();
        for (name, kind, link) in [
            (c"file", gio::FileType::Regular, false),
            (c"link", gio::FileType::Regular, true),
            (c"dangling", gio::FileType::SymbolicLink, true),
        ] {
            let actual = native_kind(&fd, name, FileType::Unknown).unwrap().unwrap();
            assert!(actual.0 == kind);
            assert_eq!(actual.1, link);
        }
        assert!(
            native_kind(&fd, c"absent", FileType::Unknown)
                .unwrap()
                .is_none()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_interrupts_buffered_names_before_the_buffer_drains() {
        let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-cancel-read-XXXXXX")).unwrap();
        for i in 0..600 {
            fs::write(root.join(i.to_string()), []).unwrap();
        }
        let fd = open(&root, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        let cancel = gio::Cancellable::new();
        let mut visited = 0;
        let result = visit_native(&fd, &cancel, |_, _, _| {
            visited += 1;
            if visited == 2 {
                cancel.cancel();
            }
        });
        assert!(result.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
        assert!((2..=257).contains(&visited));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_entries_match_gio_and_keep_raw_name_tiebreak() {
        let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-scan-XXXXXX")).unwrap();
        fs::create_dir(root.join("z-folder")).unwrap();
        fs::write(root.join(".hidden"), b"listed\nbad\xff\0ignored\nplain\n").unwrap();
        for name in [
            &b"plain"[..],
            b"listed",
            b"backup~",
            b"bad\xfe",
            b"bad\xff",
            "valid�".as_bytes(),
        ] {
            fs::write(root.join(OsStr::from_bytes(name)), b"").unwrap();
        }
        symlink("z-folder", root.join("linked-dir")).unwrap();
        symlink("plain", root.join("linked-file")).unwrap();
        symlink("absent", root.join("dangling")).unwrap();
        symlink("/dev/null", root.join("device")).unwrap();

        let folder = gio::File::for_path(&root);
        let cancel = gio::Cancellable::new();
        let entries = scan(&folder, &cancel).unwrap();
        let (mut expected, _) = gio_entries(&folder, SortKey::Name, &cancel).unwrap();
        expected.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        assert_eq!(entries, expected);
        assert_eq!(entries[0].name(), Path::new("linked-dir"));
        assert_eq!(entries[1].name(), Path::new("z-folder"));
        let tied: Vec<_> = entries
            .iter()
            .filter(|e| e.name().as_os_str().as_bytes().starts_with(b"bad"))
            .collect();
        assert_eq!(tied.len(), 2);
        assert!(tied[0].name() < tied[1].name());
        assert!(!tied[0].hidden && tied[1].hidden);
        cancel.cancel();
        assert!(
            scan(&folder, &cancel)
                .unwrap_err()
                .matches(gio::IOErrorEnum::Cancelled)
        );
        fs::remove_dir_all(root).unwrap();
    }
}
