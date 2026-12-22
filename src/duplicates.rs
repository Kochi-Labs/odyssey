//! Explicit duplicate-content scans. The directory model never calls this worker.
mod ui;
mod verification;
pub(crate) use ui::install;
pub(crate) use verification::verify_pair;

use gtk::{gio, glib, prelude::*};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    id: (u64, u64),
    size: u64,
    changed: (i64, i64),
}

impl Stamp {
    fn from(meta: &Metadata) -> Self {
        Self {
            id: (meta.dev(), meta.ino()),
            size: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

struct Entry {
    path: PathBuf,
    stamp: Stamp,
}

impl Entry {
    fn check(&self, meta: Metadata) -> io::Result<()> {
        if meta.is_file() && Stamp::from(&meta) == self.stamp {
            Ok(())
        } else {
            Err(io::Error::other("File changed during the scan"))
        }
    }

    fn open(&self) -> io::Result<File> {
        // A replacement symlink or FIFO must not redirect or block the worker.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(&self.path)?;
        self.check(file.metadata()?)?;
        Ok(file)
    }

    fn still_present(&self) -> bool {
        fs::symlink_metadata(&self.path)
            .and_then(|m| self.check(m))
            .is_ok()
    }
}

fn running(cancel: &gio::Cancellable) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(io::ErrorKind::Interrupted, "Scan cancelled"))
    } else {
        Ok(())
    }
}

fn candidates(
    root: &Path,
    recursive: bool,
    cancel: &gio::Cancellable,
    skipped: &mut usize,
) -> io::Result<Vec<Entry>> {
    let mut dirs = vec![(root.to_owned(), None)];
    let mut visited = HashSet::new();
    let mut files = Vec::new();
    while let Some((dir, expected)) = dirs.pop() {
        running(cancel)?;
        let children = (|| {
            let flags = if expected.is_some() {
                libc::O_NOFOLLOW
            } else {
                0
            };
            let handle = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | flags)
                .open(&dir)?;
            let meta = handle.metadata()?;
            let id = (meta.dev(), meta.ino());
            if expected.is_some_and(|seen| seen != id) {
                return Err(io::Error::other("Folder was replaced"));
            }
            if !visited.insert(id) {
                return Ok(None);
            }
            let children = fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
            Ok(Some((handle, children)))
        })();
        let (_directory_handle, children) = match children {
            Ok(Some(children)) => children,
            Ok(None) => continue,
            Err(error) if dir == root => return Err(error),
            Err(_) => {
                *skipped += 1;
                continue;
            }
        };
        for child in children {
            running(cancel)?;
            let info = child.and_then(|child| Ok((dir.join(child.file_name()), child.metadata()?)));
            let Ok((path, meta)) = info else {
                *skipped += 1;
                continue;
            };
            if meta.is_dir() && recursive {
                dirs.push((path, Some((meta.dev(), meta.ino()))));
            } else if meta.is_file() {
                let stamp = Stamp::from(&meta);
                files.push(Entry { path, stamp });
            }
        }
    }
    // Size runs need no allocation for unique sizes. Sorting by object ID
    // within each run also folds hard links and bind aliases without a second
    // directory-wide hash table.
    files.sort_unstable_by_key(|entry| (entry.stamp.size, entry.stamp.id));
    files.dedup_by(|a, b| a.stamp.id == b.stamp.id && a.stamp.size == b.stamp.size);
    Ok(files)
}

fn digest(entry: &Entry, buf: &mut [u8], cancel: &gio::Cancellable) -> io::Result<Vec<u8>> {
    let mut file = entry.open()?;
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
    let mut remaining = entry.stamp.size;
    while remaining > 0 {
        running(cancel)?;
        let n = remaining.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        hash.update(&buf[..n]);
        remaining -= n as u64;
    }
    if file.read(&mut buf[..1])? != 0 {
        return Err(io::Error::other("File exceeds its recorded size"));
    }
    entry.check(file.metadata()?)?;
    Ok(hash.digest())
}

// Distinguish an unreadable group representative from an unreadable incoming
// file so one stale representative cannot hide live matches in that group.
enum Comparison {
    Equal,
    Different,
    LostRepresentative,
    LostCandidate,
}

fn compare(
    left: &Entry,
    right: &Entry,
    buffers: &mut [Vec<u8>; 2],
    cancel: &gio::Cancellable,
) -> io::Result<Comparison> {
    let Ok(mut a) = left.open() else {
        return Ok(Comparison::LostRepresentative);
    };
    let Ok(mut b) = right.open() else {
        return Ok(Comparison::LostCandidate);
    };
    let mut remaining = left.stamp.size;
    while remaining > 0 {
        running(cancel)?;
        let n = remaining.min(buffers[0].len() as u64) as usize;
        if a.read_exact(&mut buffers[0][..n]).is_err() {
            return Ok(Comparison::LostRepresentative);
        }
        if b.read_exact(&mut buffers[1][..n]).is_err() {
            return Ok(Comparison::LostCandidate);
        }
        if buffers[0][..n] != buffers[1][..n] {
            return Ok(Comparison::Different);
        }
        remaining -= n as u64;
    }
    // Some virtual files declare a length of zero despite containing data.
    if !matches!(a.read(&mut buffers[0][..1]), Ok(0)) || !left.still_present() {
        return Ok(Comparison::LostRepresentative);
    }
    if !matches!(b.read(&mut buffers[1][..1]), Ok(0)) || !right.still_present() {
        return Ok(Comparison::LostCandidate);
    }
    Ok(Comparison::Equal)
}

fn confirm(
    entries: impl IntoIterator<Item = Entry>,
    buffers: &mut [Vec<u8>; 2],
    cancel: &gio::Cancellable,
    skipped: &mut usize,
) -> io::Result<Vec<Vec<Entry>>> {
    let mut groups: Vec<Vec<Entry>> = Vec::new();
    'next: for entry in entries {
        running(cancel)?;
        for group in &mut groups {
            while let Some(rep) = group.last() {
                match compare(rep, &entry, buffers, cancel)? {
                    Comparison::Equal => {
                        group.push(entry);
                        continue 'next;
                    }
                    Comparison::Different => break,
                    Comparison::LostRepresentative => {
                        group.pop();
                        *skipped += 1;
                    }
                    Comparison::LostCandidate => {
                        *skipped += 1;
                        continue 'next;
                    }
                }
            }
        }
        groups.push(vec![entry]);
    }
    Ok(groups)
}

struct Report {
    groups: Vec<(u64, Vec<PathBuf>)>,
    skipped: usize,
}

fn scan(root: &Path, recursive: bool, cancel: &gio::Cancellable) -> io::Result<Report> {
    let mut skipped = 0;
    let mut verified = Vec::new();
    let mut buffers = [vec![0; 64 * 1024], vec![0; 64 * 1024]];
    let mut candidates = candidates(root, recursive, cancel, &mut skipped)?
        .into_iter()
        .peekable();
    while let Some(first) = candidates.next() {
        running(cancel)?;
        let size = first.stamp.size;
        let Some(second) = candidates.next_if(|entry| entry.stamp.size == size) else {
            continue;
        };
        let pair_only = candidates
            .peek()
            .is_none_or(|entry| entry.stamp.size != size);
        let entries = [first, second].into_iter().chain(std::iter::from_fn(|| {
            candidates.next_if(|entry| entry.stamp.size == size)
        }));
        // Two candidates only need one byte comparison. Hash larger buckets to
        // avoid pairwise reads across unrelated files sharing a common size.
        if pair_only || size == 0 {
            verified.extend(confirm(entries, &mut buffers, cancel, &mut skipped)?);
        } else {
            let mut digests: HashMap<Vec<u8>, Vec<Entry>> = HashMap::new();
            for entry in entries {
                running(cancel)?;
                match digest(&entry, &mut buffers[0], cancel) {
                    Ok(hash) => digests.entry(hash).or_default().push(entry),
                    Err(_) => {
                        running(cancel)?;
                        skipped += 1;
                    }
                }
            }
            for entries in digests.into_values().filter(|entries| entries.len() > 1) {
                verified.extend(confirm(entries, &mut buffers, cancel, &mut skipped)?);
            }
        }
    }
    let mut groups = Vec::new();
    for group in verified.into_iter().filter(|g| g.len() > 1) {
        let size = group[0].stamp.size;
        let mut paths = Vec::new();
        for entry in group {
            running(cancel)?;
            if entry.still_present() {
                paths.push(entry.path);
            } else {
                skipped += 1;
            }
        }
        if paths.len() > 1 {
            paths.sort_unstable();
            groups.push((size, paths));
        }
    }
    groups.sort_unstable_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x[0].cmp(&y[0])));
    running(cancel)?;
    Ok(Report { groups, skipped })
}

#[cfg(test)]
mod tests;
