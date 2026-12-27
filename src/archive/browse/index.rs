//! Stable member IDs address raw Unix paths, never labels or display positions.
//! Each run is sorted while its names still fit in RAM. Searching spilled runs
//! is a sequential merge, not one random disk read per comparison.
use crate::directory::FilenameMatcher;
use gtk::glib;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    ffi::OsStr,
    fs::File,
    hash::BuildHasher,
    io::{self, BufWriter, Write},
    os::unix::{ffi::OsStrExt, fs::FileExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const MAX_ROWS: usize = 200_000;
const MAX_NAMES: usize = 48 << 20;
const RAM_NAMES: usize = 8 << 20;
const MAX_PATH: usize = 4096;
const READ_AHEAD: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Implicit,
}

#[derive(Debug, Clone, Copy)]
struct Member {
    size: u64,
    offset: u32,
    len: u16,
    kind: Kind,
    spilled: bool,
}

impl Member {
    fn bytes(self, pool: &[u8]) -> &[u8] {
        let start = self.offset as usize;
        &pool[start..start + self.len as usize]
    }
}

#[derive(Default, Debug)]
pub(in crate::archive) struct Index {
    members: Vec<Member>,
    names: Vec<u8>,
    file: Option<File>,
    disk_len: usize,
    runs: Vec<std::ops::Range<usize>>,
    order: Vec<u32>,
    pub(super) total: u64,
}

impl Index {
    pub(in crate::archive) fn len(&self) -> usize {
        self.members.len()
    }

    pub(in crate::archive) fn size(&self, id: u32) -> Option<u64> {
        let member = self.members[id as usize];
        (member.kind == Kind::File).then_some(member.size)
    }

    pub(in crate::archive) fn try_path(&self, id: u32) -> io::Result<PathBuf> {
        let member = self
            .members
            .get(id as usize)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut page = Page::default();
        Ok(PathBuf::from(OsStr::from_bytes(
            page.name(self, *member, 0)?,
        )))
    }

    /// Resolve a selection in display order. Read spilled names in file order
    /// even when the selection interleaves IDs from multiple sorted runs.
    pub(in crate::archive) fn try_paths(&self, ids: &[u32]) -> io::Result<Vec<PathBuf>> {
        if self.file.is_none() || ids.len() < 2 {
            return ids.iter().map(|&id| self.try_path(id)).collect();
        }
        let mut result = Vec::with_capacity(ids.len());
        let mut pending = Vec::new();
        for (pos, &id) in ids.iter().enumerate() {
            let member = self
                .members
                .get(id as usize)
                .ok_or(io::ErrorKind::InvalidInput)?;
            if member.spilled {
                pending.push(pos);
                result.push(PathBuf::new());
            } else {
                result.push(PathBuf::from(OsStr::from_bytes(member.bytes(&self.names))));
            }
        }
        let record = |pos: usize| self.members[ids[pos] as usize];
        pending.sort_unstable_by_key(|&pos| record(pos).offset);
        let mut page = Page::default();
        for pos in pending {
            let name = page.name(self, record(pos), READ_AHEAD)?;
            result[pos] = PathBuf::from(OsStr::from_bytes(name));
        }
        Ok(result)
    }

    fn sort_run(&mut self) {
        let start = self.order.len();
        self.order.extend(start as u32..self.members.len() as u32);
        self.order[start..]
            .sort_unstable_by_key(|&id| self.members[id as usize].bytes(&self.names));
        self.runs.push(start..self.order.len());
    }

    fn spill(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        self.sort_run();
        if self.file.is_none() {
            self.file = Some(tempfile::tempfile()?);
        }
        let mut writer = BufWriter::with_capacity(64 << 10, self.file.as_ref().unwrap());
        for &id in &self.order[self.runs.last().unwrap().clone()] {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let member = &mut self.members[id as usize];
            writer.write_all(member.bytes(&self.names))?;
            member.offset = self.disk_len as u32;
            member.spilled = true;
            self.disk_len += member.len as usize;
        }
        writer.flush()?;
        self.names.clear();
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::archive) fn try_children(
        &self,
        parent: &Path,
        query: &str,
        show_hidden: bool,
    ) -> io::Result<Vec<u32>> {
        self.search(parent, query, show_hidden, &AtomicBool::new(false))
    }

    pub(in crate::archive) fn search(
        &self,
        parent: &Path,
        query: &str,
        show_hidden: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Vec<u32>> {
        let mut result = Vec::new();
        let mut prefix = parent.as_os_str().as_bytes().to_vec();
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        let matcher = FilenameMatcher::new(query);
        let file = matcher.matches("File");
        let folder = matcher.matches("Folder");
        let mut last_size = None;
        let mut accept = |id: u32, name: &[u8]| {
            let Some(relative) = name.strip_prefix(prefix.as_slice()) else {
                return;
            };
            if !show_hidden
                && (relative.starts_with(b".") || relative.windows(2).any(|s| s == b"/."))
            {
                return;
            }
            if query.is_empty() {
                if !relative.contains(&b'/') {
                    result.push(id);
                }
                return;
            }
            let size = self.size(id);
            if (if size.is_none() { folder } else { file })
                || matcher.matches_filename(OsStr::from_bytes(name))
                || size.is_some_and(|n| {
                    if last_size.is_none_or(|(prev, _)| prev != n) {
                        last_size = Some((n, matcher.matches(&glib::format_size(n))));
                    }
                    last_size.unwrap().1
                })
            {
                result.push(id);
            }
        };
        // During scanning the current run is still growing. A provisional
        // view may use insertion order, then sort when the scan completes.
        if self.runs.is_empty() {
            for pos in 0..self.len() {
                if pos % 512 == 0 && cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let id = self.order.get(pos).copied().unwrap_or(pos as u32);
                accept(id, self.members[id as usize].bytes(&self.names));
            }
        } else {
            let mut ranges = self.runs.clone();
            if self.order.len() < self.len() {
                ranges.push(self.order.len()..self.len());
            }
            let mut pages: Vec<_> = (0..ranges.len()).map(|_| Page::default()).collect();
            let mut heap = BinaryHeap::new();
            let count = pages.len();
            let mut next = |run: usize, mut key: Vec<u8>| -> io::Result<_> {
                let Some(pos) = ranges[run].next() else {
                    return Ok(None);
                };
                let id = self.order.get(pos).copied().unwrap_or(pos as u32);
                key.clear();
                key.extend_from_slice(pages[run].name(
                    self,
                    self.members[id as usize],
                    READ_AHEAD,
                )?);
                Ok(Some(Reverse((key, run, id))))
            };
            for run in 0..count {
                if let Some(item) = next(run, Vec::new())? {
                    heap.push(item);
                }
            }
            while let Some(Reverse((key, run, id))) = heap.pop() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                accept(id, &key);
                if let Some(item) = next(run, key)? {
                    heap.push(item);
                }
            }
        }
        Ok(result)
    }
}

// One small read-ahead buffer per sorted run. Positioned reads let concurrent
// searches and visible rows share an immutable index without sharing a cursor.
#[derive(Default, Debug)]
struct Page {
    start: usize,
    data: Vec<u8>,
}

impl Page {
    fn name<'a>(
        &'a mut self,
        index: &'a Index,
        member: Member,
        ahead: usize,
    ) -> io::Result<&'a [u8]> {
        if !member.spilled {
            return Ok(member.bytes(&index.names));
        }
        let start = member.offset as usize;
        let end = start + member.len as usize;
        if start < self.start || end > self.start + self.data.len() {
            self.start = start;
            self.data.resize(
                ahead.max(member.len as usize).min(index.disk_len - start),
                0,
            );
            index
                .file
                .as_ref()
                .unwrap()
                .read_exact_at(&mut self.data, start as u64)?;
        }
        Ok(&self.data[start - self.start..end - self.start])
    }
}

#[derive(Debug)]
pub(super) struct Builder<'a> {
    pub(super) index: Index,
    seen: HashMap<u64, u32>,
    // Spilled names are immutable. A directory shared by thousands of
    // members should not require a new positioned read for each child.
    directories: Page,
    cancel: &'a AtomicBool,
    pub(super) memory_limit: usize,
    pub(super) protected: bool,
}

impl<'a> Builder<'a> {
    pub(super) fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            index: Index::default(),
            seen: HashMap::new(),
            directories: Page::default(),
            cancel,
            memory_limit: RAM_NAMES,
            protected: false,
        }
    }

    pub(super) fn add(&mut self, path: &Path, dir: bool, size: u64) -> io::Result<()> {
        if dir && size != 0 {
            return Err(io::Error::other(
                "An archive folder contains unexpected data.",
            ));
        }
        let raw = path.as_os_str().as_bytes();
        let raw = raw.strip_suffix(b"/").unwrap_or(raw);
        if raw.is_empty() || raw.len() > MAX_PATH {
            return Err(io::Error::other("Archive path exceeds the browsing limit."));
        }
        if raw.split(|&b| b == b'/').count() > 128 {
            return Err(io::Error::other(
                "Archive exceeds the browsing depth limit.",
            ));
        }
        let total = self
            .index
            .total
            .checked_add(size)
            .ok_or(io::ErrorKind::InvalidData)?;
        for (i, _) in raw.iter().enumerate().filter(|(_, ch)| **ch == b'/') {
            self.insert(&raw[..i], Kind::Implicit, 0)?;
        }
        self.insert(raw, if dir { Kind::Folder } else { Kind::File }, size)?;
        self.index.total = total;
        Ok(())
    }

    fn insert(&mut self, name: &[u8], kind: Kind, size: u64) -> io::Result<()> {
        let hash = self.seen.hasher().hash_one(name);
        let index = &mut self.index;
        if let Some(&id) = self.seen.get(&hash) {
            let entry = index.members[id as usize];
            if entry.kind == Kind::File
                || kind == Kind::File
                || entry.kind == kind && kind == Kind::Folder
            {
                return Err(io::Error::other(
                    "Duplicate or conflicting archive entry names.",
                ));
            }
            // Validate the bytes even for synthetic folders. A hash collision
            // must never let two distinct member identities alias each other.
            if self.directories.name(index, entry, MAX_PATH)? != name {
                return Err(io::Error::other("Ambiguous archive directory names."));
            }
            if kind == Kind::Folder {
                index.members[id as usize].kind = kind;
            }
            return Ok(());
        }
        if index.len() >= MAX_ROWS || index.disk_len + index.names.len() + name.len() > MAX_NAMES {
            return Err(io::Error::other(
                "Archive exceeds the browsing index limit.",
            ));
        }
        if index.names.len() + name.len() > self.memory_limit {
            if self.protected {
                return Err(io::Error::other(
                    "Protected names exceed the private memory limit.",
                ));
            }
            index.spill(self.cancel)?;
        }
        // Geometric Vec growth can overshoot the name budget even though
        // the bytes themselves fit. Cap just the final growth of a run.
        if index.names.len() + name.len() > index.names.capacity()
            && index.names.capacity() > self.memory_limit / 2
        {
            index
                .names
                .reserve_exact(self.memory_limit - index.names.len());
        }
        self.seen.insert(hash, index.len() as u32);
        index.members.push(Member {
            size,
            offset: index.names.len() as u32,
            len: name.len() as u16,
            kind,
            spilled: false,
        });
        index.names.extend_from_slice(name);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Index {
        self.index.sort_run();
        if self.index.file.is_none() {
            self.index.runs.clear();
        } else {
            // A small final run should not pin the previous full 8 MiB
            // allocation for the lifetime of the archive tab.
            self.index.names.shrink_to_fit();
        }
        self.index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spilled_names_respect_the_buffer_budget_and_release_unused_capacity() {
        let cancel = AtomicBool::new(false);
        let mut listing = Builder::new(&cancel);
        listing.memory_limit = 1000;
        // A 70-byte first allocation doubles to 1,120 before the first
        // spill without the final exact reservation.
        for n in 0..15 {
            listing
                .add(Path::new(&format!("{n:070}")), false, 1)
                .unwrap();
            assert!(listing.index.names.capacity() <= listing.memory_limit);
        }
        let index = listing.finish();
        assert_eq!(index.disk_len, 980);
        assert_eq!(index.names.capacity(), 70);
        assert_eq!(
            index.try_path(14).unwrap(),
            PathBuf::from(format!("{:070}", 14))
        );
    }

    #[test]
    fn spilled_parent_names_stay_verifiable_as_more_runs_are_appended() {
        let cancel = AtomicBool::new(false);
        let mut listing = Builder::new(&cancel);
        listing.memory_limit = 48;
        for n in 0..64 {
            listing
                .add(Path::new(&format!("parent/sub/report-{n}")), false, 1)
                .unwrap();
        }
        assert!(!listing.directories.data.is_empty());
        listing.add(Path::new("parent/sub"), true, 0).unwrap();
        assert!(listing.add(Path::new("parent/sub"), true, 0).is_err());
        let index = listing.finish();
        assert_eq!(
            index
                .try_children(Path::new("parent/sub"), "", false)
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn multi_selection_retains_order_across_disk_pages_and_resident_rows() {
        let cancel = AtomicBool::new(false);
        let mut builder = Builder::new(&cancel);
        builder.memory_limit = 16 << 10;
        let mut paths = Vec::new();
        for i in 0..3000 {
            let raw = format!("report-{:04}-notes-and-attachments-", 3000 - i);
            let mut bytes = raw.into_bytes();
            bytes.push(0xff);
            let path = PathBuf::from(OsStr::from_bytes(&bytes));
            builder.add(&path, false, 0).unwrap();
            paths.push(path);
        }
        let index = builder.finish();
        assert!(index.disk_len > READ_AHEAD && !index.names.is_empty());
        let ids = [2700, 4, 2999, 0, 610, 4, 1720, 1];
        let selected = index.try_paths(&ids).unwrap();
        assert_eq!(selected, ids.map(|id| paths[id as usize].clone()));
        assert!(index.try_paths(&[]).unwrap().is_empty());
        assert!(index.try_paths(&[1, u32::MAX]).is_err());
        index.file.as_ref().unwrap().set_len(0).unwrap();
        assert!(index.try_paths(&ids).is_err());
    }
}
