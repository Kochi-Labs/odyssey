//! A pane owns one packed listing. Directory reads run independently of HWNDs.
//! Keep paths in their original OS encoding, even when a label is lossy.
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet, VecDeque},
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: OsString,
    pub dir: bool,
    link: bool,
    pub size: u64,
    pub modified: u64,
}

impl Entry {
    pub fn new(name: OsString, dir: bool, size: u64, modified: u64) -> Self {
        Self {
            name,
            dir,
            link: false,
            size,
            modified,
        }
    }

    pub fn with_link(mut self, link: bool) -> Self {
        self.link = link;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EntryRef<'a> {
    pub name: &'a OsStr,
    pub dir: bool,
    pub size: u64,
    /// Whole seconds since the Unix epoch, zero if unavailable.
    pub modified: u64,
}

fn basename(name: &OsStr) -> &OsStr {
    Path::new(name).file_name().unwrap_or(name)
}

impl<'a> EntryRef<'a> {
    pub fn display(&self, extensions: bool) -> Cow<'a, str> {
        let name = basename(self.name);
        if extensions || self.dir {
            name.to_string_lossy()
        } else {
            Path::new(name)
                .file_stem()
                .unwrap_or(name)
                .to_string_lossy()
        }
    }
}

// A row fits in 24 bytes. The low bits of a name length store its flags.
// The name arena avoids a heap allocation per retained directory entry.
#[derive(Debug, Clone, Copy)]
struct Row {
    start: u32,
    flags_len: u32,
    size: u64,
    modified: u64,
}

impl Row {
    fn dir(self) -> bool {
        self.flags_len & 1 != 0
    }
    fn hidden(self) -> bool {
        self.flags_len & 2 != 0
    }
    fn link(self) -> bool {
        self.flags_len & 4 != 0
    }
    fn name(self, names: &[u8]) -> &OsStr {
        let start = self.start as usize;
        let end = start + (self.flags_len >> 3) as usize;
        // SAFETY: push copies the complete encoded bytes of one OsStr.
        // Sorting moves its start/length together. No partial code points
        // are sliced, and the encoding never leaves this process.
        unsafe { OsStr::from_encoded_bytes_unchecked(&names[start..end]) }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Listing {
    rows: Vec<Row>,
    names: Vec<u8>,
    has_hidden: bool,
    order: Option<(Sort, bool)>,
}

impl Listing {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    fn push(&mut self, item: Entry, hidden: bool) -> io::Result<()> {
        let hidden = hidden || basename(&item.name).as_encoded_bytes().starts_with(b".");
        self.append(
            item.name.as_encoded_bytes(),
            item.dir,
            item.size,
            item.modified,
            hidden,
            item.link,
        )
    }
    // Input must be the complete encoded bytes of one native name or ASCII.
    fn append(
        &mut self,
        bytes: &[u8],
        dir: bool,
        size: u64,
        modified: u64,
        hidden: bool,
        link: bool,
    ) -> io::Result<()> {
        if self.names.len().saturating_add(bytes.len()) > u32::MAX as usize
            || bytes.len() > (u32::MAX >> 3) as usize
            || self.rows.len() >= u32::MAX as usize
        {
            return Err(io::Error::other("Folder is too large for this view"));
        }
        self.has_hidden |= hidden;
        let start = self.names.len() as u32;
        self.names.extend_from_slice(bytes);
        self.rows.push(Row {
            start,
            flags_len: ((bytes.len() as u32) << 3)
                | ((link as u32) << 2)
                | ((hidden as u32) << 1)
                | dir as u32,
            size,
            modified,
        });
        Ok(())
    }

    fn sort(&mut self, sort: Sort, reverse: bool) {
        if self.order == Some((sort, reverse)) {
            return;
        }
        let names = &self.names;
        self.rows.sort_unstable_by(|a, b| {
            b.dir().cmp(&a.dir()).then_with(|| {
                let key = match sort {
                    Sort::Name => a.name(names).cmp(b.name(names)),
                    Sort::Size => a.size.cmp(&b.size),
                    Sort::Modified => a.modified.cmp(&b.modified),
                    Sort::Type => Path::new(a.name(names))
                        .extension()
                        .cmp(&Path::new(b.name(names)).extension()),
                };
                let key = if reverse { key.reverse() } else { key };
                key.then_with(|| a.name(names).cmp(b.name(names)))
            })
        });
        self.order = Some((sort, reverse));
    }
}

impl From<Vec<Entry>> for Listing {
    fn from(entries: Vec<Entry>) -> Self {
        let mut listing = Self::default();
        listing.rows.reserve_exact(entries.len());
        for entry in entries {
            listing
                .push(entry, false)
                .expect("Virtual folder exceeds 4 GiB of names");
        }
        listing
    }
}

#[cfg(windows)]
#[path = "enumerate.rs"]
mod enumerate;
pub fn read(path: &Path) -> io::Result<Listing> {
    #[cfg(windows)]
    match enumerate::read(path) {
        Ok(rows) => return Ok(rows),
        Err(e) if matches!(e.raw_os_error(), Some(1 | 50 | 87 | 120 | 124)) => {}
        Err(e) => return Err(e),
    }
    portable_read(path)
}
pub fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}
fn portable_read(path: &Path) -> io::Result<Listing> {
    let mut listing = Listing::default();
    for result in fs::read_dir(path)? {
        let item = result?;
        // On Windows DirEntry::metadata uses the enumeration record, so
        // size, type, hidden attributes and dates need no second lookup.
        let meta = match item.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        #[cfg(windows)]
        let (dir, hidden) = {
            use std::os::windows::fs::MetadataExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
            };
            let flags = meta.file_attributes();
            (
                flags & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
                flags & FILE_ATTRIBUTE_HIDDEN.0 != 0,
            )
        };
        #[cfg(not(windows))]
        let (dir, hidden) = (meta.is_dir(), false);
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        listing.push(
            Entry::new(
                item.file_name(),
                dir,
                if dir { 0 } else { meta.len() },
                modified,
            )
            .with_link(is_link(&meta)),
            hidden,
        )?;
    }
    listing.rows.shrink_to_fit();
    listing.names.shrink_to_fit();
    Ok(listing)
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameMode {
    #[default]
    Contains,
    StartsWith,
    EndsWith,
    Exact,
    Wildcard,
    Extension,
    Fuzzy,
    Regex,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    #[default]
    All,
    Files,
    Folders,
    Links,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filter {
    pub mode: NameMode,
    pub kind: ItemKind,
    pub match_case: bool,
}

impl Filter {
    pub fn validate(self, text: &str) -> io::Result<()> {
        Matcher::new(self, text).map(|_| ()).map_err(invalid_filter)
    }
}
pub fn invalid_filter(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

// ASCII remains borrowed and is compared in place. Lower then upper handles
// multi-letter expansions such as ß/ẞ and the two lowercase Greek sigmas.
fn fold(value: &str, sensitive: bool) -> Cow<'_, str> {
    if sensitive || value.is_ascii() {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if c == 'ı' {
            out.push(c);
        } else {
            out.extend(c.to_lowercase().flat_map(char::to_uppercase));
        }
    }
    Cow::Owned(out)
}

// Only the most recent star needs to be retried. No recursion, stack or
// per-entry pattern compilation, even for a long run of stars.
fn wildcard(mut pat: &str, mut name: &str, sensitive: bool) -> bool {
    let mut star = None;
    while let Some(c) = name.chars().next() {
        match pat.chars().next() {
            Some('*') => {
                pat = pat.trim_start_matches('*');
                if pat.is_empty() {
                    return true;
                }
                star = Some((pat, name));
            }
            Some(p) if p == '?' || p == c || (!sensitive && p.eq_ignore_ascii_case(&c)) => {
                pat = &pat[p.len_utf8()..];
                name = &name[c.len_utf8()..];
            }
            _ => {
                let Some((suffix, rest)) = star else {
                    return false;
                };
                pat = suffix;
                name = &rest[rest.chars().next().unwrap().len_utf8()..];
                star = Some((pat, name));
            }
        }
    }
    pat.trim_start_matches('*').is_empty()
}

pub struct Matcher<'a> {
    filter: Filter,
    text: Cow<'a, str>,
    suffixes: Vec<String>,
    regex: Option<regex::Regex>,
}

impl<'a> Matcher<'a> {
    pub fn new(filter: Filter, query: &'a str) -> Result<Self, &'static str> {
        let mut matcher = Self {
            filter,
            text: Cow::Borrowed(query),
            suffixes: Vec::new(),
            regex: None,
        };
        if query.is_empty() {
            return Ok(matcher);
        }
        match filter.mode {
            NameMode::Regex => {
                if query.len() > 1024 {
                    return Err("Regular expressions are limited to 1,024 bytes.");
                }
                matcher.regex = Some(
                    regex::RegexBuilder::new(query)
                        .case_insensitive(!filter.match_case)
                        .nest_limit(32)
                        .size_limit(256 * 1024)
                        .dfa_size_limit(128 * 1024)
                        .build()
                        .map_err(|_| "Invalid or overly complex regular expression.")?,
                );
            }
            NameMode::Extension => {
                for part in query.split(',').map(str::trim) {
                    let suffix = part.strip_prefix('.').unwrap_or(part);
                    if !suffix.is_empty() {
                        matcher
                            .suffixes
                            .push(format!(".{}", fold(suffix, filter.match_case)));
                    }
                }
            }
            _ => matcher.text = fold(query, filter.match_case),
        }
        Ok(matcher)
    }

    pub fn accepts(&self, name: &OsStr, dir: bool, link: bool) -> bool {
        let kind_ok = match self.filter.kind {
            ItemKind::All => true,
            ItemKind::Files => !dir && !link,
            ItemKind::Folders => dir && !link,
            ItemKind::Links => link,
        };
        if !kind_ok || self.text.is_empty() {
            return kind_ok;
        }
        let name = basename(name).to_string_lossy();
        if let Some(re) = &self.regex {
            return re.is_match(&name);
        }
        let sensitive = self.filter.match_case;
        let name = fold(&name, sensitive);
        let text = self.text.as_ref();
        let equal = |part: &[u8], want: &str| {
            if sensitive {
                part == want.as_bytes()
            } else {
                part.eq_ignore_ascii_case(want.as_bytes())
            }
        };
        let ends = |suffix: &str| {
            name.len()
                .checked_sub(suffix.len())
                .is_some_and(|i| equal(&name.as_bytes()[i..], suffix))
        };
        match self.filter.mode {
            NameMode::Contains if sensitive => name.contains(text),
            NameMode::Contains => name.as_bytes().windows(text.len()).any(|s| equal(s, text)),
            NameMode::StartsWith => name
                .as_bytes()
                .get(..text.len())
                .is_some_and(|s| equal(s, text)),
            NameMode::EndsWith => ends(text),
            NameMode::Exact => equal(name.as_bytes(), text),
            NameMode::Wildcard => wildcard(text, &name, sensitive),
            NameMode::Extension => self
                .suffixes
                .iter()
                .any(|s| name.len() > s.len() && ends(s)),
            NameMode::Fuzzy => {
                let mut remaining = name.chars();
                text.chars().all(|p| {
                    remaining.any(|c| c == p || (!sensitive && c.eq_ignore_ascii_case(&p)))
                })
            }
            NameMode::Regex => unreachable!(),
        }
    }
}

#[derive(Default, Debug)]
pub struct Folder {
    pub path: PathBuf,
    pub query: String,
    pub filter: Filter,
    filter_error: Option<&'static str>,
    pub sort: Sort,
    pub reverse: bool,
    pub hidden: bool,
    pub extensions: bool,
    pub selected: BTreeSet<usize>,
    pub focus: Option<usize>,
    anchor: Option<usize>,
    listing: Arc<Listing>,
    // None means visible indices are already row indices.
    visible: Option<Vec<u32>>,
    back: VecDeque<PathBuf>,
    forward: VecDeque<PathBuf>,
}

fn remember(stack: &mut VecDeque<PathBuf>, path: PathBuf) {
    if path.as_os_str().is_empty() {
        return;
    }
    if stack.len() == 64 {
        stack.pop_front();
    }
    stack.push_back(path);
}

impl Folder {
    pub fn snapshot_bytes(&self) -> usize {
        self.listing.rows.capacity() * std::mem::size_of::<Row>()
            + self.listing.names.capacity()
            + self.listing.len() * std::mem::size_of::<u32>()
    }
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let entries = read(&path)?;
        Ok(Self::from_entries(path, entries))
    }

    /// A split pane can share the same snapshot until either side is sorted
    /// differently or refreshed. Selection, history and filtering stay local.
    pub fn split_snapshot(&self) -> Self {
        let mut pane = Self {
            path: self.path.clone(),
            listing: self.listing.clone(),
            sort: self.sort,
            reverse: self.reverse,
            hidden: self.hidden,
            extensions: self.extensions,
            ..Default::default()
        };
        pane.rebuild();
        pane
    }
    pub fn from_entries(path: PathBuf, entries: impl Into<Listing>) -> Self {
        let mut folder = Self {
            path,
            listing: Arc::new(entries.into()),
            extensions: true,
            ..Self::default()
        };
        folder.rebuild();
        folder
    }

    pub fn len(&self) -> usize {
        self.visible
            .as_ref()
            .map_or_else(|| self.listing.len(), Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn row(&self, i: usize) -> Option<Row> {
        let index = match &self.visible {
            Some(v) => *v.get(i)? as usize,
            None => i,
        };
        self.listing.rows.get(index).copied()
    }

    pub fn get(&self, i: usize) -> Option<EntryRef<'_>> {
        let row = self.row(i)?;
        Some(EntryRef {
            name: row.name(&self.listing.names),
            dir: row.dir(),
            modified: row.modified,
            size: row.size,
        })
    }

    pub fn item(&self, i: usize) -> PathBuf {
        // Never fall back to the parent folder on a stale index.
        self.get(i)
            .map_or_else(PathBuf::new, |e| self.path.join(e.name))
    }

    pub fn selection(&self) -> Vec<PathBuf> {
        self.selected
            .iter()
            .filter_map(|&i| self.get(i).map(|e| self.path.join(e.name)))
            .collect()
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn back(&mut self) -> io::Result<()> {
        if let Some(path) = self.back.back().cloned() {
            let entries = read(&path)?;
            self.back.pop_back();
            remember(&mut self.forward, std::mem::take(&mut self.path));
            self.replace(path, entries);
        }
        Ok(())
    }

    pub fn forward(&mut self) -> io::Result<()> {
        if let Some(path) = self.forward.back().cloned() {
            let entries = read(&path)?;
            self.forward.pop_back();
            remember(&mut self.back, std::mem::take(&mut self.path));
            self.replace(path, entries);
        }
        Ok(())
    }

    pub fn up(&mut self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            self.navigate(parent.to_owned())?;
        }
        Ok(())
    }

    pub fn navigate(&mut self, path: PathBuf) -> io::Result<()> {
        let entries = read(&path)?;
        self.apply(path, entries);
        Ok(())
    }

    pub fn apply(&mut self, path: PathBuf, entries: Listing) {
        if self.path == path {
            self.update(Some(entries));
        } else {
            remember(&mut self.back, std::mem::take(&mut self.path));
            self.forward.clear();
            self.replace(path, entries);
        }
    }

    fn replace(&mut self, path: PathBuf, entries: Listing) {
        self.path = path;
        self.query.clear();
        self.filter = Filter::default();
        self.clear();
        self.update(Some(entries));
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        let entries = read(&self.path)?;
        self.update(Some(entries));
        Ok(())
    }

    pub fn filter_error(&self) -> Option<&'static str> {
        self.filter_error
    }
    pub fn has_filter(&self) -> bool {
        !self.query.is_empty() || self.filter != Filter::default()
    }
    pub fn clear_filter(&mut self) {
        self.filter = Filter::default();
        self.query.clear();
        self.rebuild();
    }

    pub fn rebuild(&mut self) {
        self.update(None);
    }

    fn update(&mut self, replacement: Option<Listing>) {
        // Only selected/focused names need to survive an enumeration or sort.
        let selected = self
            .selected
            .iter()
            .filter_map(|&i| self.get(i).map(|e| e.name.to_owned()))
            .collect::<HashSet<_>>();
        let focus = self
            .focus
            .and_then(|i| self.get(i))
            .map(|e| e.name.to_owned());
        let anchor = self
            .anchor
            .and_then(|i| self.get(i))
            .map(|e| e.name.to_owned());
        self.clear();
        if let Some(listing) = replacement {
            self.listing = Arc::new(listing);
        }
        if self.listing.order != Some((self.sort, self.reverse)) {
            Arc::make_mut(&mut self.listing).sort(self.sort, self.reverse);
        }
        self.filter_error = None;
        if self.query.is_empty()
            && self.filter.kind == ItemKind::All
            && (self.hidden || !self.listing.has_hidden)
        {
            self.visible = None;
        } else {
            let visible = self.visible.get_or_insert_with(Vec::new);
            visible.clear();
            let matcher = match Matcher::new(self.filter, &self.query) {
                Ok(matcher) => matcher,
                Err(e) => {
                    self.filter_error = Some(e);
                    return;
                }
            };
            for (i, row) in self.listing.rows.iter().enumerate() {
                if (self.hidden || !row.hidden())
                    && matcher.accepts(row.name(&self.listing.names), row.dir(), row.link())
                {
                    visible.push(i as u32);
                }
            }
        }
        if selected.is_empty() && focus.is_none() && anchor.is_none() {
            return;
        }
        for i in 0..self.len() {
            let name = self.row(i).unwrap().name(&self.listing.names);
            if selected.contains(name) {
                self.selected.insert(i);
            }
            if focus.as_deref() == Some(name) {
                self.focus = Some(i);
            }
            if anchor.as_deref() == Some(name) {
                self.anchor = Some(i);
            }
        }
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.focus = None;
        self.anchor = None;
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.len()).collect();
        if self.focus.is_none() && !self.is_empty() {
            self.focus = Some(0);
        }
        self.anchor = self.focus;
    }

    pub fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        if i >= self.len() {
            return;
        }
        if !ctrl {
            self.selected.clear();
        }
        if shift {
            let anchor = self.anchor.or(self.focus).unwrap_or(i);
            self.anchor = Some(anchor);
            self.selected.extend(i.min(anchor)..=i.max(anchor));
        } else {
            if !ctrl || !self.selected.remove(&i) {
                self.selected.insert(i);
            }
            self.anchor = Some(i);
        }
        self.focus = Some(i);
    }

    pub fn marquee(&mut self, indices: impl IntoIterator<Item = usize>, base: &BTreeSet<usize>) {
        let len = self.len();
        self.selected.clear();
        self.selected
            .extend(base.iter().copied().filter(|&i| i < len));
        self.focus = None;
        self.anchor = None;
        for i in indices.into_iter().filter(|&i| i < len) {
            self.selected.insert(i);
            self.anchor.get_or_insert(i);
            self.focus = Some(i);
        }
    }
}

#[cfg(windows)]
pub fn drives() -> Vec<PathBuf> {
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", char::from(b'A' + i))))
        .collect()
}

#[cfg(windows)]
pub fn space(path: &Path) -> Option<(u64, u64)> {
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::HSTRING};
    let mut directory = path.to_path_buf();
    directory.push("");
    let mut total = 0;
    let mut available = 0;
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(directory.as_path()),
            Some(&mut available),
            Some(&mut total),
            None,
        )
        .ok()?;
    }
    Some((total, available))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Folder {
        Folder::from_entries(
            PathBuf::from("root"),
            names
                .iter()
                .map(|name| Entry::new((*name).into(), false, 1, 0))
                .collect::<Vec<_>>(),
        )
    }

    fn labels(folder: &Folder) -> Vec<String> {
        (0..folder.len())
            .map(|i| {
                folder
                    .get(i)
                    .unwrap()
                    .display(folder.extensions)
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn advanced_filters_match_display_names_and_keep_punctuation_literal() {
        use NameMode::*;
        for (mode, text, hit, miss) in [
            (Contains, "[x]", "a[X].pdf", "ax.pdf"),
            (StartsWith, "strasse", "Straße-1", "aStraße"),
            (EndsWith, "-final.pdf", "a-FINAL.pdf", "a-final.pdf.zip"),
            (Exact, "notes.txt", "Notes.txt", "Notes.txt.doc"),
            (Wildcard, "a**[x]*.??", "a[x]-b.π字", "ax.rs"),
            (Wildcard, "*.pdf", "letter.PDF", "letter.pdf.zip"),
            (Extension, ".png, tar.gz, , jpg", "backup.TAR.gz", ".jpg"),
            (Extension, " .π , tar.gz", "notes.Π", "a.gz"),
            (Fuzzy, "rpt", "report.pdf", "portrait"),
            (Fuzzy, "ssπ", "Straße-Π", "Π-Straße"),
            (Regex, r"^log-[0-9]+[.]txt$", "log-42.TXT", "log-x.txt"),
        ] {
            let filter = Filter {
                mode,
                ..Default::default()
            };
            let matcher = Matcher::new(filter, text).unwrap();
            let path = Path::new("parent").join(hit);
            assert!(
                matcher.accepts(path.as_os_str(), false, false),
                "{mode:?} {hit}"
            );
            assert!(
                !matcher.accepts(OsStr::new(miss), false, false),
                "{mode:?} {miss}"
            );
            let filter = Filter {
                match_case: true,
                ..filter
            };
            let matcher = Matcher::new(filter, "ZIP").unwrap();
            let name = if mode == Extension { "a.ZIP" } else { "ZIP" };
            assert!(matcher.accepts(OsStr::new(name), false, false));
            assert!(!matcher.accepts(OsStr::new(&name.to_lowercase()), false, false));
        }
    }

    #[test]
    fn type_filters_keep_links_separate_and_navigation_resets_options() {
        let mut folder = Folder::from_entries(
            "one".into(),
            vec![
                Entry::new("folder.png".into(), true, 0, 1),
                Entry::new("link.png".into(), true, 0, 1).with_link(true),
                Entry::new("shortcut".into(), false, 0, 1).with_link(true),
                Entry::new("file.PNG".into(), false, 0, 1),
                Entry::new(".hidden.png".into(), false, 0, 1),
            ],
        );
        folder.filter.kind = ItemKind::Links;
        folder.rebuild();
        assert!(folder.has_filter());
        assert_eq!(labels(&folder), ["link.png", "shortcut"]);
        folder.filter.mode = NameMode::Extension;
        folder.query = ".jpg, png".into();
        folder.rebuild();
        assert_eq!(labels(&folder), ["link.png"]);
        folder.filter.kind = ItemKind::Files;
        folder.rebuild();
        assert_eq!(labels(&folder), ["file.PNG"]);
        folder.filter.kind = ItemKind::Folders;
        folder.rebuild();
        assert_eq!(labels(&folder), ["folder.png"]);
        folder.clear_filter();
        assert_eq!(folder.len(), 4);
        folder.filter.kind = ItemKind::Folders;
        folder.query = "abc".into();
        folder.apply("two".into(), Listing::default());
        assert!(!folder.has_filter());
    }

    #[test]
    fn invalid_or_excessive_regex_clears_matches_and_reports_an_error() {
        let mut folder = files(&["notes.txt"]);
        folder.filter.mode = NameMode::Regex;
        for bad in ["[", "a{10000000}", &"a".repeat(1025), &"(".repeat(40)] {
            assert!(folder.filter.validate(bad).is_err());
            folder.query = bad.into();
            folder.rebuild();
            assert!(folder.filter_error().is_some());
            assert!(folder.is_empty());
        }
        folder.query = "^notes".into();
        folder.rebuild();
        assert_eq!(folder.filter_error(), None);
        assert_eq!(folder.len(), 1);
    }

    #[test]
    fn toggles_and_query_use_original_names_without_a_rescan() {
        let mut listing = Listing::default();
        for (name, dir, hidden) in [
            ("folder.v1", true, false),
            ("a.tar.gz", false, false),
            ("Résumé.txt", false, false),
            ("secret", false, true),
            (".private", false, false),
        ] {
            listing
                .push(Entry::new(name.into(), dir, 12, 31), hidden)
                .unwrap();
        }
        let mut f = Folder::from_entries(PathBuf::from("parent"), listing);
        f.extensions = false;
        assert_eq!(labels(&f), ["folder.v1", "Résumé", "a.tar"]);
        f.click(1, false, false);
        f.query = "RÉSUMÉ.TxT".into();
        f.rebuild();
        assert_eq!(labels(&f), ["Résumé"]);
        assert_eq!(f.focus, Some(0));
        assert_eq!(f.selection(), [Path::new("parent").join("Résumé.txt")]);
        f.query = "missing".into();
        f.rebuild();
        assert!(f.is_empty());
        assert!(f.selection().is_empty());
        f.query.clear();
        f.hidden = true;
        f.rebuild();
        assert_eq!(
            labels(&f),
            ["folder.v1", ".private", "Résumé", "a.tar", "secret"]
        );
        assert!(f.selection().is_empty());
    }

    #[test]
    fn sorting_preserves_raw_identity_and_directories_stay_first() {
        let mut f = Folder::from_entries(
            PathBuf::from("parent"),
            vec![
                Entry::new("b.rs".into(), false, 30, 100),
                Entry::new("z".into(), true, 0, 2),
                Entry::new("c.png".into(), false, 20, 30),
                Entry::new("a.txt".into(), false, 10, 90),
            ],
        );
        f.click(2, false, false);
        for (sort, reverse, names) in [
            (Sort::Size, true, ["z", "b.rs", "c.png", "a.txt"]),
            (Sort::Modified, false, ["z", "c.png", "a.txt", "b.rs"]),
            (Sort::Type, false, ["z", "c.png", "b.rs", "a.txt"]),
            (Sort::Name, true, ["z", "c.png", "b.rs", "a.txt"]),
        ] {
            f.sort = sort;
            f.reverse = reverse;
            f.rebuild();
            assert_eq!(labels(&f), names);
            assert_eq!(f.selection(), [Path::new("parent").join("b.rs")]);
            let row = f.get(f.focus.unwrap()).unwrap();
            assert_eq!((row.size, row.modified, row.dir), (30, 100, false));
        }
    }

    #[test]
    fn toggle_range_and_marquee_recompute_from_initial_selection() {
        let mut f = files(&["a", "b", "c", "d", "e"]);
        f.click(2, false, false);
        f.click(4, false, true);
        assert_eq!(f.selected, BTreeSet::from([2, 3, 4]));
        f.click(1, false, true);
        assert_eq!(f.selected, BTreeSet::from([1, 2]));
        f.click(1, true, false);
        f.click(0, true, true);
        assert_eq!(f.selected, BTreeSet::from([0, 1, 2]));
        let base = f.selected.clone();
        f.marquee(3..8, &base);
        assert_eq!(f.selected, BTreeSet::from([0, 1, 2, 3, 4]));
        f.marquee([4], &base);
        assert_eq!(f.selected, BTreeSet::from([0, 1, 2, 4]));
        f.marquee([], &BTreeSet::new());
        assert!(f.selected.is_empty());
        f.select_all();
        assert_eq!(f.selected.len(), 5);
        assert!(f.item(5).as_os_str().is_empty());
    }

    #[test]
    fn refresh_remaps_selection_and_failed_navigation_keeps_history() {
        let dir = std::env::temp_dir().join(format!(
            "Odyssey model Ω-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let sub = dir.join("child");
        fs::create_dir(&sub).unwrap();
        fs::write(dir.join("b"), b"data").unwrap();
        let mut f = Folder::open(dir.clone()).unwrap();
        f.click(1, false, false);
        fs::write(dir.join("a"), b"data").unwrap();
        f.refresh().unwrap();
        assert_eq!(f.focus, Some(2));
        assert_eq!(f.selection(), [dir.join("b")]);
        f.navigate(sub.clone()).unwrap();
        assert!(f.is_empty() && f.can_back());
        f.back().unwrap();
        assert_eq!(f.path, dir);
        assert!(f.can_forward());
        assert!(f.navigate(dir.join("a")).is_err());
        assert!(f.can_forward());
        f.forward().unwrap();
        assert_eq!(f.path, sub);
        f.up().unwrap();
        assert_eq!(f.path, dir);
        #[cfg(windows)]
        {
            assert!(!drives().is_empty());
            let (total, free) = space(&dir).unwrap();
            assert!(total > 0 && free <= total);
        }
        fs::remove_file(dir.join("a")).unwrap();
        fs::remove_file(dir.join("b")).unwrap();
        fs::remove_dir(sub).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn packed_listing_uses_fixed_record_and_only_materializes_filtered_indices() {
        assert_eq!(size_of::<Row>(), 24);
        let mut f = files(&["first", "second", "third"]);
        assert_eq!(f.listing.names.len(), 16);
        assert!(f.visible.is_none());
        f.query = "sec".into();
        f.rebuild();
        assert_eq!(labels(&f), ["second"]);
        f.query.clear();
        f.rebuild();
        assert!(f.visible.is_none());
    }

    #[test]
    fn invalid_name_encoding_survives_view_round_trip() {
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[0xd800, 0x0062])
        };
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![0xff, 0x62])
        };
        let mut f = Folder::from_entries(
            PathBuf::from("dir"),
            vec![Entry::new(name.clone(), false, 2, 3)],
        );
        f.select_all();
        f.reverse = true;
        f.rebuild();
        assert_eq!(f.selection(), [Path::new("dir").join(name)]);
    }
}
