mod sort;

pub(crate) use sort::{SortKey, SortOrder, SortValues, merge_sorted, resort};

use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs, io,
    io::{BufRead, Read},
    os::unix::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use gtk::{gio, glib, prelude::*};

use crate::trash::Generation;

#[derive(Debug, PartialEq, Eq)]
struct TrashName {
    key: PathBuf,
    alternate_display: Option<Box<str>>,
    generation: Option<Generation>,
}

#[derive(Clone, Debug)]
enum Filename {
    Utf8(Box<str>),
    Packed {
        names: Arc<String>,
        start: u16,
        end: u16,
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
            Self::Utf8(name) => name,
            Self::Packed { names, start, end } => &names[usize::from(*start)..usize::from(*end)],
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
            Self::Alternate(pair) => &pair.0,
            Self::Trash(row) => &row.key,
            ordinary => Path::new(ordinary.display_name()),
        }
    }

    fn with_display_name(raw: PathBuf, display: String) -> Self {
        if raw.as_os_str() == OsStr::new(&display) {
            Self::Utf8(display.into_boxed_str())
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    filename: Filename,
    pub kind: gio::FileType,
    pub hidden: bool,
    pub is_symlink: bool,
}

impl Entry {
    pub(super) fn from_info(info: &gio::FileInfo) -> Self {
        Self {
            filename: Filename::with_display_name(info.name(), info.display_name().to_string()),
            kind: info.file_type(),
            hidden: info.is_hidden(),
            is_symlink: info.is_symlink(),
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
            kind: info.file_type(),
            hidden: info.is_hidden(),
            is_symlink: info.is_symlink(),
        }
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

// Pack a bounded batch before reading the next one. This releases temporary
// directory-entry strings during enumeration. Each chunk dies with its last row.
#[derive(Default)]
pub(super) struct EntryBatch {
    entries: Vec<Entry>,
    packed: usize,
}

impl EntryBatch {
    pub(super) fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() - self.packed == 256 {
            self.pack();
        }
    }

    fn pack(&mut self) {
        let pending = &mut self.entries[self.packed..];
        self.packed += pending.len();
        let total: usize = pending
            .iter()
            .filter_map(|entry| match &entry.filename {
                Filename::Utf8(name) => Some(name.len()),
                _ => None,
            })
            .sum();
        // An unusually large GIO name can keep its existing allocation.
        if pending.len() < 2 || total == 0 || total > usize::from(u16::MAX) {
            return;
        }
        let mut chunk = String::with_capacity(total);
        for entry in pending.iter() {
            if let Filename::Utf8(name) = &entry.filename {
                chunk.push_str(name);
            }
        }
        let names = Arc::new(chunk);
        let mut start = 0;
        for entry in pending {
            if let Filename::Utf8(name) = &entry.filename {
                let end = start + name.len() as u16;
                entry.filename = Filename::Packed {
                    names: Arc::clone(&names),
                    start,
                    end,
                };
                start = end;
            }
        }
    }

    pub(super) fn finish(mut self) -> Vec<Entry> {
        self.pack();
        self.entries
    }
}

fn native_entries(folder: &Path, cancel: &gio::Cancellable) -> Result<Vec<Entry>, glib::Error> {
    let children = fs::read_dir(folder).map_err(io_error)?;
    let hidden_names = hidden_names(folder, cancel)?;
    let utf8 = glib::filename_charsets().0;
    let mut entries = EntryBatch::default();
    for (index, child) in children.enumerate() {
        if index % 256 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        let child = child.map_err(io_error)?;
        let name = child.file_name();
        let mut kind = match child.file_type() {
            Ok(kind) => kind,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(io_error(err)),
        };
        let is_symlink = kind.is_symlink();
        if is_symlink && let Ok(target) = fs::metadata(child.path()) {
            kind = target.file_type();
        }
        let kind = if kind.is_dir() {
            gio::FileType::Directory
        } else if kind.is_file() {
            gio::FileType::Regular
        } else if kind.is_symlink() {
            gio::FileType::SymbolicLink
        } else {
            gio::FileType::Special
        };
        let hidden = name.as_encoded_bytes().starts_with(b".") || hidden_names.contains(&name);
        let filename = match name.into_string() {
            Ok(text) if utf8 && !text.contains('\u{fffd}') => Filename::Utf8(text.into_boxed_str()),
            other => {
                let raw = match other {
                    Ok(text) => OsString::from(text),
                    Err(raw) => raw,
                };
                // GIO handles locale conversion and the localized invalid-encoding suffix.
                let display = gio::File::for_path(child.path())
                    .query_info(
                        gio::FILE_ATTRIBUTE_STANDARD_DISPLAY_NAME,
                        gio::FileQueryInfoFlags::NONE,
                        Some(cancel),
                    )
                    .map(|info| info.display_name().to_string())
                    .unwrap_or_else(|_| glib::filename_display_name(&raw).to_string());
                Filename::with_display_name(raw.into(), display)
            }
        };
        entries.push(Entry {
            filename,
            kind,
            hidden,
            is_symlink,
        });
    }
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
    let attributes = match key {
        SortKey::Name => std::borrow::Cow::Borrowed(basic),
        _ => std::borrow::Cow::Owned(format!("{basic},{}", key.attributes())),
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
            values.push(key.value_from_info(&info, entry.kind));
        }
        entries.push(entry);
    }
    Ok((entries.finish(), values))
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
        let mut values = sort::native_values(&path, &entries, order.key, cancel)?;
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
                filename: Filename::Utf8(name.into()),
                kind: gio::FileType::Regular,
                hidden: false,
                is_symlink: false,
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
                kind: gio::FileType::Regular,
                hidden: false,
                is_symlink: false,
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
                filename: Filename::Utf8(format!("📂-{i}").into()),
                kind: gio::FileType::Regular,
                hidden: false,
                is_symlink: false,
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
        assert_eq!(survivor.name(), Path::new("📂-259"));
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
