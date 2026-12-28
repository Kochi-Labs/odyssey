//! On-demand scans. No background index, watchers, or retained file contents.
use crate::model::{Entry, Filter, ItemKind, Matcher, invalid_filter, is_link};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File, Metadata},
    hash::Hasher,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const CHUNK: usize = 32 * 1024;
const MAX_TEXT: u64 = 8 * 1024 * 1024;
pub(super) const MAX_PATHS: usize = 4 * 1024 * 1024;
pub(super) const MAX_HITS: usize = 10_000;
const MAX_CANDIDATES: usize = 50_000;
pub(super) const MAX_DEPTH: usize = 96;

pub(super) fn running(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn attributes(meta: &Metadata) -> (bool, bool) {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::*;
    let flags = meta.file_attributes();
    // A junction can point back to an ancestor or out to a different share.
    // Don't trigger cloud hydration just to search.
    let skip = FILE_ATTRIBUTE_REPARSE_POINT.0
        | FILE_ATTRIBUTE_OFFLINE.0
        | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
    (flags & FILE_ATTRIBUTE_HIDDEN.0 != 0, flags & skip != 0)
}

#[cfg(not(windows))]
pub(super) fn attributes(meta: &Metadata) -> (bool, bool) {
    (false, meta.file_type().is_symlink())
}

fn children(path: &Path) -> io::Result<fs::ReadDir> {
    // Enumeration metadata may be stale by the time we descend. Recheck
    // the named directory after visiting it to catch a substituted link.
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || attributes(&meta).1 {
        return Err(io::Error::other(
            "Choose an available folder or share. Links and offline folders are skipped.",
        ));
    }
    fs::read_dir(path)
}

fn walk(
    root: &Path,
    hidden: bool,
    cancel: &AtomicBool,
    visit: impl FnMut(&fs::DirEntry, &Metadata) -> io::Result<()>,
) -> io::Result<usize> {
    scan(root, hidden, cancel, false, visit)
}

fn scan(
    root: &Path,
    hidden: bool,
    cancel: &AtomicBool,
    include_links: bool,
    mut visit: impl FnMut(&fs::DirEntry, &Metadata) -> io::Result<()>,
) -> io::Result<usize> {
    let mut errors = 0;
    let skipped = walk_entries(root, hidden, cancel, include_links, |item, meta| {
        if visit(item, meta).is_err() {
            running(cancel)?;
            errors += 1;
        }
        Ok(true)
    })?;
    Ok(skipped + errors)
}

// A false result prunes a whole subtree. Index writes must propagate errors
// instead of converting a failed write into a skipped file.
pub(super) fn walk_filtered(
    root: &Path,
    hidden: bool,
    cancel: &AtomicBool,
    visit: impl FnMut(&fs::DirEntry, &Metadata) -> io::Result<bool>,
) -> io::Result<usize> {
    walk_entries(root, hidden, cancel, false, visit)
}

fn walk_entries(
    root: &Path,
    hidden: bool,
    cancel: &AtomicBool,
    include_links: bool,
    mut visit: impl FnMut(&fs::DirEntry, &Metadata) -> io::Result<bool>,
) -> io::Result<usize> {
    running(cancel)?;
    let root = std::path::absolute(root)?;
    // ReadDir keeps the full parent path, including the server and share
    // components of UNC paths. Keep at most one iterator per level.
    let mut stack = vec![children(&root)?];
    let mut skipped = 0;
    while let Some(dir) = stack.last_mut() {
        running(cancel)?;
        let Some(item) = dir.next() else {
            stack.pop();
            continue;
        };
        let Ok(item) = item else {
            skipped += 1;
            continue;
        };
        let Ok(meta) = item.metadata() else {
            skipped += 1;
            continue;
        };
        let (is_hidden, skip) = attributes(&meta);
        if !hidden && (is_hidden || item.file_name().as_encoded_bytes().starts_with(b".")) {
            continue;
        }
        // Names may include links, but never open or recurse through one.
        // Content scans, indexing and duplicate detection still skip them.
        if skip && include_links && is_link(&meta) {
            visit(&item, &meta)?;
            continue;
        }
        if skip || !(meta.is_dir() || meta.is_file()) {
            skipped += 1;
            continue;
        }
        if visit(&item, &meta)? && meta.is_dir() {
            if stack.len() < MAX_DEPTH
                && let Ok(children) = children(&item.path())
            {
                stack.push(children);
            } else {
                skipped += 1;
            }
        }
    }
    running(cancel)?;
    Ok(skipped)
}

fn open(path: &Path, size: u64, modified: SystemTime) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::*;
        // Never follow a link substituted after enumeration. Avoid a race
        // with a writer during the read, including the final comparison.
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
            .share_mode(FILE_SHARE_READ.0);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || attributes(&meta).1 || meta.len() != size || meta.modified()? != modified
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub(super) fn entry(path: PathBuf, meta: &Metadata) -> Entry {
    let time = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    Entry::new(
        path.into_os_string(),
        meta.is_dir(),
        if meta.is_dir() { 0 } else { meta.len() },
        time,
    )
    .with_link(is_link(meta))
}

// Same chunk, query and file limits as the Linux text search. Validate
// through EOF even after a match to avoid showing binary files as text.
struct Text {
    chunk: Vec<u8>,
    window: String,
}
impl Text {
    fn contains(
        &mut self,
        mut file: impl Read,
        mut left: u64,
        needle: &str,
        match_case: bool,
        cancel: &AtomicBool,
    ) -> io::Result<bool> {
        let mut found = false;
        let mut carry = 0;
        self.window.clear();
        while left > 0 {
            running(cancel)?;
            let n = (self.chunk.len() - carry).min(left as usize);
            file.read_exact(&mut self.chunk[carry..carry + n])?;
            left -= n as u64;
            let end = carry + n;
            let text = match std::str::from_utf8(&self.chunk[..end]) {
                Ok(s) => s,
                Err(e) if e.error_len().is_none() && left > 0 => {
                    std::str::from_utf8(&self.chunk[..e.valid_up_to()]).unwrap()
                }
                Err(_) => return Ok(false),
            };
            if text
                .bytes()
                .any(|c| c == 127 || (c < 32 && !matches!(c, b'\t' | b'\n' | b'\r')))
            {
                return Ok(false);
            }
            if !found {
                if match_case {
                    self.window.push_str(text);
                } else if text.is_ascii() {
                    let start = self.window.len();
                    self.window.push_str(text);
                    self.window[start..].make_ascii_lowercase();
                } else {
                    self.window
                        .extend(text.chars().flat_map(char::to_lowercase));
                }
                found = self.window.contains(needle);
                let mut cut = self.window.len().saturating_sub(needle.len() - 1);
                while !self.window.is_char_boundary(cut) {
                    cut -= 1;
                }
                self.window.drain(..cut);
            }
            let valid = text.len();
            carry = end - valid;
            self.chunk.copy_within(valid..end, 0);
        }
        Ok(found)
    }
}

pub(super) fn needle(query: &str) -> io::Result<String> {
    if query.is_empty() || query.len() > 4096 || query.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter a search term of up to 4,096 bytes",
        ));
    }
    Ok(query.chars().flat_map(char::to_lowercase).collect())
}

#[cfg(test)]
pub(super) fn search(
    root: &Path,
    query: &str,
    contents: bool,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<(Vec<Entry>, usize)> {
    search_filtered(root, query, Filter::default(), contents, hidden, cancel)
}

pub(super) fn search_filtered(
    root: &Path,
    query: &str,
    filter: Filter,
    contents: bool,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<(Vec<Entry>, usize)> {
    if (query.is_empty() && (contents || filter.kind == ItemKind::All))
        || query.len() > 4096
        || query.contains('\0')
    {
        return Err(invalid_filter(
            "Enter a search term of up to 4,096 bytes or select an item type.",
        ));
    }
    // Contents are literal even when the filename mode is a pattern.
    let matcher =
        Matcher::new(filter, if contents { "" } else { query }).map_err(invalid_filter)?;
    let needle = if contents && !filter.match_case {
        needle(query)?
    } else {
        String::new()
    };
    let needle = if filter.match_case { query } else { &needle };
    let mut text = contents.then(|| Text {
        chunk: vec![0; CHUNK],
        window: String::with_capacity(CHUNK + needle.len()),
    });
    let mut entries = Vec::new();
    let mut bytes = 0;
    let include_links = !contents && matches!(filter.kind, ItemKind::All | ItemKind::Links);
    let skipped = scan(root, hidden, cancel, include_links, |item, meta| {
        if let Some(text) = text.as_mut() {
            if !meta.is_file() || !matches!(filter.kind, ItemKind::All | ItemKind::Files) {
                return Ok(());
            }
            if meta.len() > MAX_TEXT || entries.len() >= MAX_HITS || bytes >= MAX_PATHS {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let file = open(&item.path(), meta.len(), meta.modified()?)?;
            if !text.contains(file, meta.len(), needle, filter.match_case, cancel)? {
                return Ok(());
            }
        } else if !matcher.accepts(&item.file_name(), meta.is_dir(), is_link(meta)) {
            return Ok(());
        }
        let path = item.path();
        if entries.len() >= MAX_HITS || bytes + path.as_os_str().len() > MAX_PATHS {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        bytes += path.as_os_str().len();
        entries.push(entry(path, meta));
        Ok(())
    })?;
    Ok((entries, skipped))
}

#[cfg(windows)]
pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The borrowed file handle remains live and info is writable.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
    Ok((
        info.dwVolumeSerialNumber as u64,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

#[cfg(unix)]
pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

struct Candidate {
    file: Entry,
    modified: SystemTime,
    id: (u64, u64),
    key: u64,
    matched: bool,
}

impl Candidate {
    fn open(&self) -> io::Result<File> {
        open(Path::new(&self.file.name), self.file.size, self.modified)
    }
    fn fingerprint(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<()> {
        let mut file = self.open()?;
        self.id = identity(&file)?;
        let mut hash = DefaultHasher::new();
        let mut left = self.file.size;
        while left > 0 {
            running(cancel)?;
            let n = left.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n])?;
            hash.write(&buf[..n]);
            left -= n as u64;
        }
        self.key = hash.finish();
        Ok(())
    }
    fn identical(
        &self,
        other: &Self,
        a: &mut [u8],
        b: &mut [u8],
        cancel: &AtomicBool,
    ) -> io::Result<bool> {
        let mut first = self.open()?;
        let mut second = other.open()?;
        if identity(&first)? != self.id || identity(&second)? != other.id {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut left = self.file.size;
        while left > 0 {
            running(cancel)?;
            let n = left.min(a.len() as u64) as usize;
            first.read_exact(&mut a[..n])?;
            second.read_exact(&mut b[..n])?;
            if a[..n] != b[..n] {
                return Ok(false);
            }
            left -= n as u64;
        }
        Ok(true)
    }
}

pub(super) fn duplicates(
    root: &Path,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<(Vec<Entry>, usize)> {
    let mut files = Vec::new();
    let mut bytes = 0;
    let mut skipped = walk(root, hidden, cancel, |item, meta| {
        if !meta.is_file() {
            return Ok(());
        }
        let path = item.path();
        if files.len() >= MAX_CANDIDATES || bytes + path.as_os_str().len() > MAX_PATHS {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        bytes += path.as_os_str().len();
        files.push(Candidate {
            file: entry(path, meta),
            modified: meta.modified()?,
            id: (0, 0),
            key: 0,
            matched: false,
        });
        Ok(())
    })?;
    // Size and a streaming fingerprint are only filters. Report a pair
    // after a full byte comparison on different file identities.
    files.sort_unstable_by_key(|e| e.file.size);
    let mut a = vec![0; CHUNK];
    let mut b = vec![0; CHUNK];
    let mut hits = Vec::new();
    for group in files.chunk_by_mut(|x, y| x.file.size == y.file.size) {
        if group.len() < 2 {
            continue;
        }
        let mut valid = 0;
        for i in 0..group.len() {
            running(cancel)?;
            if group[i].fingerprint(&mut a, cancel).is_ok() {
                group.swap(i, valid);
                valid += 1;
            } else {
                running(cancel)?;
                skipped += 1;
            }
        }
        let group = &mut group[..valid];
        group.sort_unstable_by_key(|e| (e.key, e.id));
        for same in group.chunk_by_mut(|x, y| x.key == y.key) {
            for i in 0..same.len() {
                if same[i].matched || (i > 0 && same[i - 1].id == same[i].id) {
                    continue;
                }
                for j in i + 1..same.len() {
                    if same[j].matched || same[j - 1].id == same[j].id {
                        continue;
                    }
                    running(cancel)?;
                    match same[i].identical(&same[j], &mut a, &mut b, cancel) {
                        Ok(true) => {
                            same[i].matched = true;
                            same[j].matched = true;
                        }
                        Ok(false) => {}
                        Err(_) => {
                            running(cancel)?;
                            skipped += 1;
                            break;
                        }
                    }
                }
            }
            // A truncated view must never show only one half of a pair.
            if MAX_HITS - hits.len() < 2 {
                skipped += same.iter().filter(|e| e.matched).count();
                continue;
            }
            for candidate in same.iter_mut().filter(|e| e.matched) {
                if hits.len() >= MAX_HITS {
                    skipped += 1;
                    continue;
                }
                let name = std::mem::take(&mut candidate.file.name);
                hits.push(Entry::new(
                    name,
                    false,
                    candidate.file.size,
                    candidate.file.modified,
                ));
            }
        }
    }
    running(cancel)?;
    Ok((hits, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(test: impl FnOnce(&Path)) {
        let dir = std::env::temp_dir().join(format!(
            "Odyssey search Ω-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        test(&dir);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn filters_hidden_subtrees_and_preserves_absolute_names() {
        fixture(|root| {
            let cancel = AtomicBool::new(false);
            for name in ["nested", ".private"] {
                fs::create_dir(root.join(name)).unwrap();
                fs::write(root.join(name).join("Été 2.txt"), b"example").unwrap();
            }
            let (hits, skipped) = search(root, "ÉTÉ", false, false, &cancel).unwrap();
            assert_eq!((hits.len(), skipped), (1, 0));
            assert_eq!(
                Path::new(&hits[0].name),
                root.join("nested").join("Été 2.txt")
            );
            assert_eq!(
                search(root, "été", false, true, &cancel).unwrap().0.len(),
                2
            );
            assert!(search(root, "nested", false, false, &cancel).unwrap().0[0].dir);
        });
    }

    #[test]
    fn recursive_names_share_filters_and_contents_remain_literal() {
        use crate::model::NameMode;
        fixture(|root| {
            let cancel = AtomicBool::new(false);
            let nested = root.join("nested.PNG");
            fs::create_dir(&nested).unwrap();
            fs::write(nested.join("image.PNG"), b"ABC[").unwrap();
            fs::write(nested.join("two.jpg"), b"lowercase").unwrap();
            let mut filter = Filter {
                kind: ItemKind::Files,
                mode: NameMode::Extension,
                match_case: false,
            };
            let find = |query, filter, contents| {
                search_filtered(root, query, filter, contents, false, &cancel)
            };
            let (hits, skipped) = find("png,.jpg", filter, false).unwrap();
            assert_eq!((hits.len(), skipped), (2, 0));
            filter.match_case = true;
            assert_eq!(find("png,.jpg", filter, false).unwrap().0.len(), 1);
            filter.mode = NameMode::Regex;
            assert!(find("[", filter, false).is_err());
            assert_eq!(find("ABC[", filter, true).unwrap().0.len(), 1);
            assert!(find("abc[", filter, true).unwrap().0.is_empty());
            assert_eq!(find("^image", filter, false).unwrap().0.len(), 1);
            filter.kind = ItemKind::Folders;
            assert_eq!(find("", filter, false).unwrap().0.len(), 1);
        });
    }

    #[test]
    fn validates_through_eof_and_matches_across_split_scalars() {
        fixture(|root| {
            let mut data = vec![b'a'; CHUNK - 2];
            data.extend_from_slice("RÉSUMÉ".as_bytes());
            fs::write(root.join("plain"), &data).unwrap();
            data.push(0);
            fs::write(root.join("binary"), &data).unwrap();
            *data.last_mut().unwrap() = 0xff;
            fs::write(root.join("invalid"), &data).unwrap();
            File::create(root.join("large"))
                .unwrap()
                .set_len(MAX_TEXT + 1)
                .unwrap();
            let (hits, skipped) =
                search(root, "résumé", true, false, &AtomicBool::new(false)).unwrap();
            assert_eq!((hits.len(), skipped), (1, 1));
            assert_eq!(Path::new(&hits[0].name), root.join("plain"));
        });
    }

    #[test]
    fn cancellation_never_publishes_partial_results() {
        let cancel = AtomicBool::new(true);
        let root = Path::new("missing");
        assert_eq!(
            search(root, "name", false, false, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(
            duplicates(root, true, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(search(root, "", true, true, &cancel).is_err());
        let mut input = Text {
            chunk: vec![0; CHUNK],
            window: String::new(),
        };
        assert_eq!(
            input
                .contains(&b"sample"[..], 6, "a", false, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn duplicates_fold_hardlinks_and_compare_content() {
        fixture(|root| {
            let bytes = vec![0xfa; CHUNK + 4];
            fs::write(root.join("a"), &bytes).unwrap();
            fs::hard_link(root.join("a"), root.join("link")).unwrap();
            fs::create_dir(root.join("sub")).unwrap();
            fs::write(root.join("sub").join("copy"), &bytes).unwrap();
            let mut changed = bytes;
            *changed.last_mut().unwrap() = 0;
            fs::write(root.join("other"), &changed).unwrap();
            let (hits, skipped) = duplicates(root, false, &AtomicBool::new(false)).unwrap();
            assert_eq!((hits.len(), skipped), (2, 0));
            assert!(hits.iter().any(|f| Path::new(&f.name).ends_with("copy")));
            assert!(hits.iter().all(|f| !Path::new(&f.name).ends_with("other")));
        });
    }

    #[cfg(unix)]
    #[test]
    fn skips_directory_loops_and_linked_files() {
        use std::os::unix::fs::symlink;
        fixture(|root| {
            symlink(root, root.join("loop")).unwrap();
            fs::write(root.join("text"), b"hello").unwrap();
            symlink(root.join("text"), root.join("arrow")).unwrap();
            let (hits, skipped) =
                search(root, "hello", true, true, &AtomicBool::new(false)).unwrap();
            assert_eq!((hits.len(), skipped), (1, 2));
            let filter = Filter {
                kind: ItemKind::Links,
                ..Default::default()
            };
            let (links, skipped) =
                search_filtered(root, "", filter, false, true, &AtomicBool::new(false)).unwrap();
            assert_eq!((links.len(), skipped), (2, 0));
        });
    }

    #[cfg(unix)]
    #[test]
    fn skips_a_directory_replaced_with_a_link_after_enumeration() {
        fixture(|root| {
            let child = root.join("child");
            fs::create_dir(&child).unwrap();
            fs::write(root.join("marker"), b"x").unwrap();
            let mut seen = 0;
            let skipped = walk(root, false, &AtomicBool::new(false), |item, meta| {
                if meta.is_file() {
                    seen += 1;
                    return Ok(());
                }
                fs::remove_dir(item.path()).unwrap();
                std::os::unix::fs::symlink(root, item.path()).unwrap();
                Ok(())
            })
            .unwrap();
            assert_eq!((seen, skipped), (1, 1));
        });
    }

    #[cfg(windows)]
    #[test]
    fn windows_hidden_attribute_excludes_a_whole_branch() {
        use windows::{
            Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW},
            core::HSTRING,
        };
        fixture(|root| {
            let dir = root.join("private");
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("text"), b"hello").unwrap();
            unsafe { SetFileAttributesW(&HSTRING::from(dir.as_path()), FILE_ATTRIBUTE_HIDDEN) }
                .unwrap();
            let cancel = AtomicBool::new(false);
            assert!(
                search(root, "hello", true, false, &cancel)
                    .unwrap()
                    .0
                    .is_empty()
            );
            assert_eq!(
                search(root, "hello", true, true, &cancel).unwrap().0.len(),
                1
            );
        });
    }
}
