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

    fn compare(self, a: (&Entry, Value), b: (&Entry, Value)) -> Ordering {
        let (a, av) = a;
        let (b, bv) = b;
        if self.key == SortKey::Name {
            return self.compare_names(a.sort_key(), b.sort_key());
        }
        let (ag, ad, ar) = a.sort_key();
        let (bg, bd, br) = b.sort_key();
        ag.cmp(&bg)
            .then_with(|| match (av, bv) {
                (Some(x), Some(y)) => self.direction(x.cmp(&y)),
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| ad.cmp(bd))
            .then_with(|| ar.cmp(br))
    }
}

// Sizes occupy one i64, with -1 reserved for unavailable values. File
// timestamps keep signed seconds and nanoseconds (including pre-epoch dates).
type Value = Option<(i64, u32)>;

#[derive(Clone, Default)]
pub(crate) enum SortValues {
    #[default]
    Names,
    Sizes(Vec<i64>),
    Modified(Vec<(i64, u32)>),
}

impl SortValues {
    pub(crate) fn with_capacity(key: SortKey, capacity: usize) -> Self {
        match key {
            SortKey::Name => Self::Names,
            SortKey::Size => Self::Sizes(Vec::with_capacity(capacity)),
            SortKey::Modified => Self::Modified(Vec::with_capacity(capacity)),
        }
    }

    fn get(&self, i: usize) -> Value {
        match self {
            Self::Names => None,
            Self::Sizes(values) => (values[i] >= 0).then(|| (values[i], 0)),
            Self::Modified(values) => (values[i].1 != u32::MAX).then(|| values[i]),
        }
    }

    pub(crate) fn push(&mut self, value: Value) {
        match self {
            Self::Names => {}
            Self::Sizes(values) => values.push(value.map_or(-1, |(size, _)| size)),
            Self::Modified(values) => values.push(value.unwrap_or((0, u32::MAX))),
        }
    }

    fn swap(&mut self, i: usize, j: usize) {
        match self {
            Self::Names => {}
            Self::Sizes(values) => values.swap(i, j),
            Self::Modified(values) => values.swap(i, j),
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
        let folders = entries.partition_point(|entry| entry.kind == gio::FileType::Directory);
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
        if order == SortOrder::default() {
            entries.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        } else if order.key == SortKey::Name {
            entries.sort_unstable_by(|a, b| order.compare_names(a.sort_key(), b.sort_key()));
        } else {
            // Sort indices, then permute the entries and keys together in place.
            // Each comparison touches cached numbers; it never calls the filesystem.
            let mut indices: Vec<_> = (0..entries.len()).collect();
            indices.sort_unstable_by(|&a, &b| {
                order.compare((&entries[a], self.get(a)), (&entries[b], self.get(b)))
            });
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
            Self::Size if entry.kind == gio::FileType::Regular => libc::STATX_SIZE,
            Self::Modified => libc::STATX_MTIME,
            _ => return None,
        };
        name.clear();
        name.extend_from_slice(entry.name().as_os_str().as_encoded_bytes());
        name.push(0);
        let flags = if entry.kind == gio::FileType::SymbolicLink {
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
            Self::Name => None,
        }
    }
}

pub(super) fn native_values(
    path: &Path,
    entries: &[Entry],
    key: SortKey,
    cancel: &gio::Cancellable,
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
        let value = dir
            .as_ref()
            .and_then(|dir| key.native_value(dir, &mut name, entry));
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
        native_values(&path, entries, order.key, cancel)?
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
    let cap = entries.len() + new_entries.len();
    let mut result = Vec::with_capacity(cap);
    let mut values = SortValues::with_capacity(order.key, cap);
    let mut updates = new_entries.into_iter().enumerate().peekable();
    for (i, entry) in entries.iter().enumerate() {
        if i % 256 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        if names.contains(entry.name()) {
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
    static SORT_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
