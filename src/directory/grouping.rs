//! A section contains indices into the sorted snapshot. Only file positions
//! enter the selection model, so a heading can never become a file operation.
use std::{borrow::Cow, cmp::Reverse, collections::BTreeMap, ffi::OsString};

use super::*;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupBy {
    #[default]
    None,
    Kind,
    Extension,
    Date,
    Month,
    Related,
}

impl GroupBy {
    pub const CHOICES: [(Self, &str, &str); 6] = [
        (Self::None, "none", "None"),
        (Self::Kind, "kind", "Kind"),
        (Self::Extension, "extension", "Extension"),
        (Self::Date, "date", "Modified Date"),
        (Self::Month, "month", "Month modified"),
        (Self::Related, "related", "Related formats"),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::CHOICES
            .iter()
            .find(|(_, key, _)| name == *key)
            .map(|&(mode, _, _)| mode)
    }

    pub(super) fn needs_time(self) -> bool {
        matches!(self, Self::Date | Self::Month)
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Folders,
    Kind(&'static str),
    Extension(Cow<'a, OsStr>),
    Stem(&'a OsStr),
    Date(Reverse<(i32, i32, i32)>),
    NoExtension,
    Other,
    Unknown,
}

fn extension(name: &Path) -> Option<Cow<'_, OsStr>> {
    let suffix = name.extension().filter(|s| !s.is_empty())?;
    Some(match suffix.to_str() {
        Some(text) if !text.is_ascii() => Cow::Owned(OsString::from(glib::casefold(text).as_str())),
        _ if suffix.as_bytes().iter().any(u8::is_ascii_uppercase) => {
            Cow::Owned(suffix.to_ascii_lowercase())
        }
        _ => Cow::Borrowed(suffix),
    })
}

impl<'a> Key<'a> {
    fn name(entry: &'a Entry, choice: GroupBy) -> Self {
        let path = entry.grouping_name();
        if entry.file_type() == gio::FileType::Directory {
            return Self::Folders;
        }
        if choice == GroupBy::Kind {
            if entry.is_symlink {
                return Self::Kind("Symbolic links");
            }
            if entry.file_type() != gio::FileType::Regular {
                return Self::Unknown;
            }
            // Supplying only a basename never sniffs file contents.
            let (mime, uncertain) = gio::content_type_guess(Some(path), None);
            return match mime.split('/').next() {
                Some("image") => Self::Kind("Images"),
                Some("video") => Self::Kind("Videos"),
                Some("audio") => Self::Kind("Audio"),
                Some("text") => Self::Kind("Text"),
                _ if uncertain || mime == "application/octet-stream" => Self::Unknown,
                _ => Self::Kind("Other files"),
            };
        }
        match choice {
            GroupBy::Extension => extension(path).map_or(Self::NoExtension, Self::Extension),
            GroupBy::Related if path.extension().is_some_and(|s| !s.is_empty()) => {
                Self::Stem(path.file_stem().unwrap())
            }
            GroupBy::Related => Self::Other,
            _ => unreachable!(),
        }
    }

    fn date(seconds: Option<i64>, choice: GroupBy) -> Self {
        let Some(d) = seconds.and_then(|s| glib::DateTime::from_unix_local(s).ok()) else {
            return Self::Unknown;
        };
        let day = if choice == GroupBy::Date {
            d.day_of_month()
        } else {
            0
        };
        Self::Date(Reverse((d.year(), d.month(), day)))
    }

    fn label(self) -> String {
        match self {
            Self::Folders => "Folders".into(),
            Self::Kind(name) => name.into(),
            Self::Extension(s) => glib::filename_display_name(s).to_uppercase(),
            Self::Stem(s) => glib::filename_display_name(s).into(),
            Self::Date(Reverse((year, month, day))) => {
                let fmt = if day == 0 { "%B %Y" } else { "%d %B %Y" };
                glib::DateTime::from_local(year, month, day.max(1), 12, 0, 0.)
                    .and_then(|d| d.format(fmt))
                    .map_or_else(|_| "Unknown".into(), Into::into)
            }
            Self::NoExtension => "No extension".into(),
            Self::Other => "Other files".into(),
            Self::Unknown => "Unknown".into(),
        }
    }
}

pub(super) struct Groups {
    sections: Vec<(Arc<str>, Vec<usize>)>,
    // Matching Modified sort keys are already available in the snapshot.
    pub(super) times: Option<SortValues>,
}

impl Groups {
    pub(super) fn build(
        choice: GroupBy,
        folder: &gio::File,
        entries: &[Entry],
        order: SortOrder,
        values: &SortValues,
        prior: Option<(&Snapshot, &HashSet<PathBuf>)>,
        cancel: &gio::Cancellable,
    ) -> Result<Option<Self>, glib::Error> {
        if choice == GroupBy::None {
            return Ok(None);
        }
        let times = if choice.needs_time() && order.key != SortKey::Modified {
            // A successful incremental merge leaves untouched entries in the
            // same relative order. Walk the old column once, probing only
            // changed names. Some(None) is a cached unavailable timestamp.
            let mut retained = prior.and_then(|(snapshot, changed)| {
                let times = snapshot.groups.as_ref()?.times.as_ref()?;
                let iter = snapshot
                    .entries
                    .iter()
                    .enumerate()
                    .filter(move |(_, old)| !changed.contains(old.name()));
                Some((times, changed, iter))
            });
            Some(crate::scan::modified_values(
                folder,
                entries,
                cancel,
                |entry| {
                    let (times, changed, iter) = retained.as_mut()?;
                    if changed.contains(entry.name()) {
                        return None;
                    }
                    let (i, old) = iter.next()?;
                    (old.name() == entry.name()).then(|| times.get(i))
                },
            )?)
        } else {
            None
        };
        let mut previous_date = None;
        let mut by_key: BTreeMap<Key, Vec<usize>> = BTreeMap::new();
        for (i, entry) in entries.iter().enumerate() {
            if i % 256 == 0 {
                cancel.set_error_if_cancelled()?;
            }
            let key = if choice.needs_time() {
                let seconds = times.as_ref().unwrap_or(values).get(i).map(|(s, _)| s);
                // Files from one copy or extraction often share their timestamp.
                let (last, key) =
                    previous_date.get_or_insert_with(|| (seconds, Key::date(seconds, choice)));
                if *last != seconds {
                    *last = seconds;
                    *key = Key::date(seconds, choice);
                }
                key.clone()
            } else {
                Key::name(entry, choice)
            };
            by_key.entry(key).or_default().push(i);
        }
        if choice == GroupBy::Related {
            let mut other = by_key.remove(&Key::Other).unwrap_or_default();
            by_key.retain(|key, indices| {
                if matches!(key, Key::Stem(_)) {
                    if indices.len() == 1 {
                        other.push(indices[0]);
                        return false;
                    }
                    let ext = extension(entries[indices[0]].grouping_name());
                    if indices[1..]
                        .iter()
                        .all(|&i| extension(entries[i].grouping_name()) == ext)
                    {
                        other.append(indices);
                        return false;
                    }
                }
                true
            });
            if !other.is_empty() {
                other.sort_unstable();
                by_key.insert(Key::Other, other);
            }
        }
        Ok(Some(Self {
            sections: by_key
                .into_iter()
                .map(|(k, rows)| (k.label().into(), rows))
                .collect(),
            times,
        }))
    }

    pub(super) fn visible(&self, count: usize, include: impl Fn(usize) -> bool) -> VisibleRows {
        let mut indices = Vec::with_capacity(count);
        let mut positions = vec![usize::MAX; count];
        let mut headings = HashMap::new();
        for (heading, group) in &self.sections {
            let first = indices.len();
            for &i in group {
                if include(i) {
                    positions[i] = indices.len();
                    indices.push(i);
                }
            }
            if indices.len() > first {
                headings.insert(first, heading.clone());
            }
        }
        VisibleRows::Grouped {
            indices,
            positions,
            headings,
        }
    }
}
