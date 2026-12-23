use std::{
    cmp::Ordering,
    collections::HashSet,
    fs,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*};

use super::Entry;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Deleted,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SortOrder {
    pub key: SortKey,
    pub descending: bool,
}

impl SortOrder {
    pub(crate) fn activate(self, key: SortKey) -> Self {
        let descending = if self.key == key {
            !self.descending
        } else {
            key != SortKey::Name
        };
        Self { key, descending }
    }

    fn direction(self, cmp: Ordering) -> Ordering {
        if self.descending { cmp.reverse() } else { cmp }
    }

    pub(crate) fn compare_names(self, a: (bool, &str, &Path), b: (bool, &str, &Path)) -> Ordering {
        a.0.cmp(&b.0)
            .then_with(|| self.direction(a.1.cmp(b.1)))
            .then_with(|| a.2.cmp(b.2))
    }

    fn compare_name_entries(self, a: &Entry, b: &Entry) -> Ordering {
        b.is_directory().cmp(&a.is_directory()).then_with(|| {
            // Short names are zero-padded and match their raw bytes.
            // Comparing a fixed width lets LLVM inline the comparison.
            use super::Filename::Inline;
            if let (Inline { bytes: x, .. }, Inline { bytes: y, .. }) = (&a.filename, &b.filename) {
                return self.direction(x.cmp(y));
            }
            self.direction(a.display_name().cmp(b.display_name()))
                .then_with(|| a.name().cmp(b.name()))
        })
    }

    fn sort_names(self, entries: &mut [Entry]) {
        let compare = |a: &Entry, b: &Entry| self.compare_name_entries(a, b);
        // Enumeration often returns names in order except for a later
        // addition. Find the first break and check for two sorted runs.
        let Some(last) = entries
            .windows(2)
            .position(|w| compare(&w[0], &w[1]).is_gt())
        else {
            return;
        };
        // Some filesystems enumerate newest first. A recently added item
        // that sorts at the front can hide an otherwise reversed listing
        // from the standard sorter's whole-slice fast path.
        if last > 0
            && compare(&entries[last - 1], entries.last().unwrap()).is_le()
            && entries[last..].is_sorted_by(|a, b| compare(a, b).is_ge())
        {
            entries[last..].reverse();
            return;
        }
        let (left, right) = entries.split_at(last + 1);
        if right.is_sorted_by(|a, b| compare(a, b).is_le()) {
            // Trim the already ordered ends. If the remaining blocks do
            // not interleave, a single rotation merges them without a copy
            // of the listing or a comparison sort.
            let start = left.partition_point(|a| compare(a, &right[0]).is_le());
            let count = right.partition_point(|b| compare(b, &left[last]).is_lt());
            if compare(&right[count - 1], &left[start]).is_le() {
                entries[start..last + 1 + count].rotate_right(count);
                return;
            }
        }
        entries.sort_unstable_by(compare);
    }

    fn compare(self, a: (&Entry, Value), b: (&Entry, Value)) -> Ordering {
        let (a, av) = a;
        let (b, bv) = b;
        if self.key == SortKey::Name {
            return self.compare_name_entries(a, b);
        }
        b.is_directory()
            .cmp(&a.is_directory())
            .then_with(|| match (av, bv) {
                (Some(x), Some(y)) => self.direction(x.cmp(&y)),
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| a.display_name().cmp(b.display_name()))
            .then_with(|| a.name().cmp(b.name()))
    }
}

// Sizes occupy one i64, with -1 reserved for unavailable values. File
// timestamps keep signed seconds and nanoseconds (including pre-epoch dates).
pub(super) type Value = Option<(i64, u32)>;

// Exact signed seconds and 30 nanosecond bits cover roughly 544 years.
// Promote the entire column only if a filesystem supplies a date outside
// this range. The missing sentinel has an invalid nanosecond field.
const NANOS_BITS: u32 = 30;
const MISSING_TIME: i64 = i64::MAX;

fn pack_time((seconds, nanos): (i64, u32)) -> Option<i64> {
    let packed = (seconds << NANOS_BITS) | i64::from(nanos);
    (nanos < 1_000_000_000 && packed >> NANOS_BITS == seconds).then_some(packed)
}

fn unpack_time(packed: i64) -> Value {
    (packed != MISSING_TIME).then_some((
        packed >> NANOS_BITS,
        packed as u32 & ((1 << NANOS_BITS) - 1),
    ))
}

#[derive(Clone, Debug, Default)]
pub(crate) enum SortValues {
    #[default]
    Names,
    Sizes(Vec<i64>),
    Modified(Vec<i64>),
    WideModified(Vec<(i64, u32)>),
}

impl SortValues {
    pub(crate) fn with_capacity(key: SortKey, capacity: usize) -> Self {
        match key {
            SortKey::Name => Self::Names,
            SortKey::Size => Self::Sizes(Vec::with_capacity(capacity)),
            SortKey::Modified | SortKey::Deleted => Self::Modified(Vec::with_capacity(capacity)),
        }
    }

    pub(crate) fn get(&self, i: usize) -> Value {
        match self {
            Self::Names => None,
            Self::Sizes(values) => (values[i] >= 0).then(|| (values[i], 0)),
            Self::Modified(values) => unpack_time(values[i]),
            Self::WideModified(values) => (values[i].1 != u32::MAX).then(|| values[i]),
        }
    }

    pub(crate) fn push(&mut self, value: Value) {
        match self {
            Self::Names => {}
            Self::Sizes(values) => values.push(value.map_or(-1, |(size, _)| size)),
            Self::Modified(values) => {
                let Some(value) = value else {
                    values.push(MISSING_TIME);
                    return;
                };
                if let Some(packed) = pack_time(value) {
                    values.push(packed);
                } else {
                    let mut wide = Vec::with_capacity(values.capacity());
                    wide.extend(
                        values
                            .iter()
                            .map(|&v| unpack_time(v).unwrap_or((0, u32::MAX))),
                    );
                    wide.push(value);
                    *self = Self::WideModified(wide);
                }
            }
            Self::WideModified(values) => values.push(value.unwrap_or((0, u32::MAX))),
        }
    }

    fn swap(&mut self, i: usize, j: usize) {
        match self {
            Self::Names => {}
            Self::Sizes(values) | Self::Modified(values) => values.swap(i, j),
            Self::WideModified(values) => values.swap(i, j),
        }
    }

    /// The previous order already has folders first, and each set of equal
    /// values is in ascending name order. Reverse the runs within each group,
    /// keeping names within a tie and the trailing unavailable values intact.
    fn reversed(
        &self,
        entries: &[Entry],
        key: SortKey,
        cancel: &gio::Cancellable,
    ) -> Result<(Vec<Entry>, Self), glib::Error> {
        let mut next = Vec::with_capacity(entries.len());
        let mut keys = Self::with_capacity(key, entries.len());
        let mut append = |range: std::ops::Range<usize>| -> Result<(), glib::Error> {
            for i in range {
                if next.len().is_multiple_of(256) {
                    cancel.set_error_if_cancelled()?;
                }
                next.push(entries[i].clone());
                keys.push(self.get(i));
            }
            Ok(())
        };
        let folders = entries.partition_point(Entry::is_directory);
        for (start, end) in [(0, folders), (folders, entries.len())] {
            let mut known = end;
            while key != SortKey::Name && known > start && self.get(known - 1).is_none() {
                known -= 1;
            }
            let mut stop = known;
            while stop > start {
                let mut first = stop - 1;
                while first > start
                    && match key {
                        SortKey::Name => {
                            entries[first - 1].display_name() == entries[stop - 1].display_name()
                        }
                        _ => self.get(first - 1) == self.get(stop - 1),
                    }
                {
                    first -= 1;
                }
                append(first..stop)?;
                stop = first;
            }
            append(known..end)?;
        }
        Ok((next, keys))
    }

    pub(crate) fn arrange(
        &mut self,
        entries: &mut [Entry],
        order: SortOrder,
        cancel: &gio::Cancellable,
    ) -> Result<(), glib::Error> {
        cancel.set_error_if_cancelled()?;
        if order.key == SortKey::Name {
            order.sort_names(entries);
        } else {
            // Sort indices, then permute the entries and keys together in place.
            // Each comparison touches cached numbers; it never calls the filesystem.
            let compare = |a: usize, b: usize| {
                order.compare((&entries[a], self.get(a)), (&entries[b], self.get(b)))
            };
            // A folder of same-size files can already be in the requested order.
            // Leave both slices in place without allocating the permutation.
            if (1..entries.len()).all(|i| compare(i - 1, i).is_le()) {
                return cancel.set_error_if_cancelled();
            }
            let mut indices: Vec<_> = (0..entries.len()).collect();
            indices.sort_unstable_by(|&a, &b| compare(a, b));
            cancel.set_error_if_cancelled()?;
            for start in 0..indices.len() {
                let mut at = start;
                while indices[at] != start {
                    let next = indices[at];
                    entries.swap(at, next);
                    self.swap(at, next);
                    indices[at] = at;
                    at = next;
                }
                indices[at] = at;
            }
        }
        cancel.set_error_if_cancelled()
    }
}

impl SortKey {
    pub(crate) fn attributes(self) -> &'static str {
        match self {
            Self::Name => "",
            Self::Size => "standard::size",
            Self::Modified => "time::modified,time::modified-nsec,time::modified-usec",
            Self::Deleted => "trash::deletion-date",
        }
    }

    pub(crate) fn value_from_info(self, info: &gio::FileInfo, kind: gio::FileType) -> Value {
        match self {
            Self::Size
                if kind == gio::FileType::Regular
                    && info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
                    && info.size() >= 0 =>
            {
                Some((info.size(), 0))
            }
            Self::Deleted if info.has_attribute("trash::deletion-date") => info
                .deletion_date()
                .map(|date| (date.to_unix(), date.microsecond() as u32 * 1000)),
            Self::Modified if info.has_attribute(gio::FILE_ATTRIBUTE_TIME_MODIFIED) => {
                let nsec = if info.has_attribute("time::modified-nsec") {
                    info.attribute_uint32("time::modified-nsec")
                } else {
                    info.attribute_uint32(gio::FILE_ATTRIBUTE_TIME_MODIFIED_USEC) * 1000
                };
                Some((
                    info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED) as i64,
                    nsec,
                ))
            }
            _ => None,
        }
    }

    fn native_value(self, dir: &fs::File, name: &mut Vec<u8>, entry: &Entry) -> Value {
        let mask = match self {
            Self::Size if entry.file_type() == gio::FileType::Regular => libc::STATX_SIZE,
            Self::Modified => libc::STATX_MTIME,
            _ => return None,
        };
        name.clear();
        name.extend_from_slice(entry.name().as_os_str().as_encoded_bytes());
        name.push(0);
        let flags = if entry.file_type() == gio::FileType::SymbolicLink {
            libc::AT_SYMLINK_NOFOLLOW // GIO displays the link itself for a dangling link.
        } else {
            0
        };
        let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
        // SAFETY: directory and NUL-terminated basename live across the call.
        // Linux initializes the struct on success, and stx_mask guards each field.
        #[cfg(test)]
        SORT_QUERIES.with(|queries| queries.set(queries.get() + 1));
        let stat = unsafe {
            if libc::statx(
                dir.as_raw_fd(),
                name.as_ptr().cast(),
                flags,
                mask,
                stat.as_mut_ptr(),
            ) != 0
            {
                return None;
            }
            stat.assume_init()
        };
        if stat.stx_mask & mask == 0 {
            return None;
        }
        match self {
            Self::Size => i64::try_from(stat.stx_size).ok().map(|size| (size, 0)),
            Self::Modified => Some((stat.stx_mtime.tv_sec, stat.stx_mtime.tv_nsec)),
            Self::Name | Self::Deleted => None,
        }
    }
}

pub(super) fn native_values(
    path: &Path,
    entries: &[Entry],
    key: SortKey,
    cancel: &gio::Cancellable,
    mut cached: impl FnMut(&Entry) -> Option<Value>,
) -> Result<SortValues, glib::Error> {
    let mut values = SortValues::with_capacity(key, entries.len());
    if key == SortKey::Name {
        return Ok(values);
    }
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(path)
        .ok();
    let mut name = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        if i % 64 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        let value = cached(entry).unwrap_or_else(|| {
            dir.as_ref()
                .and_then(|dir| key.native_value(dir, &mut name, entry))
        });
        values.push(value);
    }
    Ok(values)
}

pub(crate) fn resort(
    folder: &gio::File,
    entries: &[Entry],
    previous_order: SortOrder,
    previous_values: &SortValues,
    order: SortOrder,
    cancel: &gio::Cancellable,
) -> Result<(Vec<Entry>, SortValues), glib::Error> {
    cancel.set_error_if_cancelled()?;
    if order.key == previous_order.key {
        return if order == previous_order {
            Ok((entries.to_vec(), previous_values.clone()))
        } else {
            previous_values.reversed(entries, order.key, cancel)
        };
    }
    let mut values = if order.key == SortKey::Name {
        SortValues::Names
    } else if folder.is_native()
        && let Some(path) = folder.path()
    {
        native_values(&path, entries, order.key, cancel, |_| None)?
    } else if let Some(values) = super::remote::values(entries, order.key) {
        values
    } else {
        // Re-enumerate the virtual directory with the requested attribute in
        // each batch instead of issuing a synchronous IPC call for every row.
        return super::scan_sorted(folder, order, cancel);
    };
    let mut entries = entries.to_vec();
    values.arrange(&mut entries, order, cancel)?;
    Ok((entries, values))
}

pub(crate) fn merge_sorted(
    previous: (&[Entry], &SortValues),
    updates: (Vec<Entry>, SortValues),
    names: &HashSet<PathBuf>,
    order: SortOrder,
    cancel: &gio::Cancellable,
) -> Result<(Vec<Entry>, SortValues), glib::Error> {
    let (entries, old_values) = previous;
    let (new_entries, new_values) = updates;
    // Both sides contain basenames. Compare the bytes directly for the common
    // single-child event, and hash basename bytes for larger monitor bursts.
    let mut changed = names.iter().map(|path| path.as_os_str());
    let first = changed.next();
    let remaining: HashSet<_> = changed.collect();
    let cap = entries.len() + new_entries.len();
    let mut result = Vec::with_capacity(cap);
    let mut values = SortValues::with_capacity(order.key, cap);
    let mut updates = new_entries.into_iter().enumerate().peekable();
    for (i, entry) in entries.iter().enumerate() {
        if i % 256 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        let name = entry.name().as_os_str();
        if first == Some(name) || remaining.contains(name) {
            continue;
        }
        let old = old_values.get(i);
        while updates.peek().is_some_and(|(j, new)| {
            order
                .compare((new, new_values.get(*j)), (entry, old))
                .is_lt()
        }) {
            let (j, new) = updates.next().unwrap();
            result.push(new);
            values.push(new_values.get(j));
        }
        result.push(entry.clone());
        values.push(old);
    }
    for (j, entry) in updates {
        result.push(entry);
        values.push(new_values.get(j));
    }
    Ok((result, values))
}

#[cfg(test)]
thread_local! {
    pub(crate) static SORT_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
