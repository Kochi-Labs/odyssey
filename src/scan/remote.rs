//! Remote rows share names, media types and the numeric metadata returned
//! in a single listing. Indexing into a small chunk keeps local rows the
//! same size and lets a sort move the name and its metadata together.
use super::*;

// Missing values and repeated timestamps are common. Allocate a packed
// column only when a second distinct value occurs within this chunk.
#[derive(Debug, Default)]
struct Column {
    first: sort::Value,
    different: Option<SortValues>,
}

impl Column {
    fn push(&mut self, key: SortKey, index: usize, value: sort::Value) {
        if index == 0 {
            self.first = value;
            return;
        }
        if self.different.is_none() && self.first == value {
            return;
        }
        self.different
            .get_or_insert_with(|| {
                let mut values = SortValues::with_capacity(key, index + 1);
                for _ in 0..index {
                    values.push(self.first);
                }
                values
            })
            .push(value);
    }

    fn get(&self, index: usize) -> sort::Value {
        self.different
            .as_ref()
            .map_or(self.first, |values| values.get(index))
    }
}

#[derive(Debug, Default)]
pub(super) struct Chunk {
    text: String,
    sizes: Column,
    modified: Column,
    types: Vec<glib::GString>,
    pub(super) aliases: Vec<(PathBuf, String)>,
}

impl Chunk {
    pub(super) fn text(&self, start: u16, end: u16) -> &str {
        &self.text[usize::from(start)..usize::from(end)]
    }
}

#[derive(Default)]
pub(super) struct Batch {
    rows: Vec<Entry>,
    pending: Vec<(Entry, u8, Option<u8>)>,
    chunk: Chunk,
}

impl Batch {
    pub(super) fn push(&mut self, mut entry: Entry, info: &gio::FileInfo) {
        let name = entry.display_name();
        let alias = matches!(entry.filename(), Filename::Alternate(..))
            || name.len() > usize::from(u16::MAX);
        if self.pending.len() == 255
            || (!alias && self.chunk.text.len() + name.len() > usize::from(u16::MAX))
        {
            self.flush();
        }
        let chunk = &mut self.chunk;
        let alias = if alias {
            let id = chunk.aliases.len() as u8;
            let pair = if let Filename::Alternate(_, pair) = entry.filename_mut() {
                std::mem::take(pair.as_mut())
            } else {
                (entry.name().to_owned(), entry.display_name().to_owned())
            };
            chunk.aliases.push(pair);
            Some(id)
        } else {
            chunk.text.push_str(name);
            None
        };
        let kind = entry.file_type();
        let index = self.pending.len();
        for (key, column) in [
            (SortKey::Size, &mut chunk.sizes),
            (SortKey::Modified, &mut chunk.modified),
        ] {
            column.push(key, index, key.value_from_info(info, kind));
        }
        let media = info
            .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            .map_or(u8::MAX, |value| {
                chunk
                    .types
                    .iter()
                    .position(|ty| ty == &value)
                    .unwrap_or_else(|| {
                        chunk.types.push(value);
                        chunk.types.len() - 1
                    }) as u8
            });
        self.pending.push((entry, media, alias));
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut chunk = std::mem::take(&mut self.chunk);
        chunk.text.shrink_to_fit();
        let chunk = Arc::new(chunk);
        let mut start = 0;
        self.rows.extend(self.pending.drain(..).enumerate().map(
            |(index, (mut entry, media, alias))| {
                let flags = entry.filename.flags();
                if let Some(alias) = alias {
                    *entry.filename_mut() = Filename::RemoteAlias {
                        flags,
                        chunk: chunk.clone(),
                        index: index as u8,
                        media,
                        alias,
                    };
                    return entry;
                }
                let end = start + entry.display_name().len() as u16;
                *entry.filename_mut() = Filename::Remote {
                    flags,
                    chunk: chunk.clone(),
                    index: index as u8,
                    start,
                    end,
                    media,
                };
                start = end;
                entry
            },
        ));
    }

    pub(super) fn finish(mut self) -> Vec<Entry> {
        self.flush();
        self.rows
    }
}

impl Entry {
    fn remote_fields(&self) -> Option<(&Chunk, usize, usize)> {
        match self.filename() {
            Filename::Remote {
                chunk,
                index,
                media,
                ..
            }
            | Filename::RemoteAlias {
                chunk,
                index,
                media,
                ..
            } => Some((chunk, usize::from(*index), usize::from(*media))),
            _ => None,
        }
    }

    pub(crate) fn remote_size(&self) -> Option<i64> {
        let (chunk, index, _) = self.remote_fields()?;
        chunk.sizes.get(index).map(|(size, _)| size)
    }

    pub(crate) fn fill_remote_info(&self, info: &gio::FileInfo) {
        let Some((chunk, index, media)) = self.remote_fields() else {
            return;
        };
        if let Some(media) = chunk.types.get(media) {
            info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, media);
        }
        if let Some((size, _)) = chunk.sizes.get(index) {
            info.set_size(size);
        }
        if let Some((time, nanos)) = chunk.modified.get(index) {
            info.set_attribute_uint64("time::modified", time as u64);
            info.set_attribute_uint32("time::modified-nsec", nanos);
            info.set_attribute_uint32("time::modified-usec", nanos / 1000);
        }
    }
}

pub(super) fn values(entries: &[Entry], key: SortKey) -> Option<SortValues> {
    if !matches!(key, SortKey::Size | SortKey::Modified)
        || entries
            .first()
            .is_some_and(|entry| entry.remote_fields().is_none())
    {
        return None;
    }
    let mut result = SortValues::with_capacity(key, entries.len());
    for entry in entries {
        let (chunk, index, _) = entry.remote_fields()?;
        let source = if key == SortKey::Size {
            &chunk.sizes
        } else {
            &chunk.modified
        };
        result.push(source.get(index));
    }
    Some(result)
}

#[test]
fn cached_metadata_survives_chunk_boundaries_and_reordering_without_a_backend() {
    let mut batch = Batch::default();
    for n in 0..512 {
        let info = gio::FileInfo::new();
        info.set_name(format!("file-{n}"));
        info.set_file_type(gio::FileType::Regular);
        if n != 511 {
            info.set_size(n);
        }
        info.set_attribute_uint64("time::modified", n as u64 + 1);
        info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, "text/plain");
        batch.push(Entry::from_info(&info), &info);
    }
    let folder = gio::Vfs::local().file_for_uri("dav://offline.invalid/");
    let cancel = gio::Cancellable::new();
    let names = SortOrder::default();
    let (rows, sizes) = resort(
        &folder,
        &batch.finish(),
        names,
        &SortValues::Names,
        names.activate(SortKey::Size),
        &cancel,
    )
    .unwrap();
    assert_eq!(rows[0].display_name(), "file-510");
    assert_eq!(sizes.get(0), Some((510, 0)));
    assert_eq!(sizes.get(510), Some((0, 0)));
    assert_eq!(sizes.get(511), None);
    let times = modified_values(&folder, &rows, &cancel, |_| None).unwrap();
    assert_eq!(times.get(511), Some((512, 0)));
    let info = gio::FileInfo::new();
    rows[0].fill_remote_info(&info);
    assert_eq!(info.size(), 510);
    assert_eq!(info.attribute_uint64("time::modified"), 511);
    assert_eq!(
        info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            .as_deref(),
        Some("text/plain")
    );
    assert_eq!(std::mem::size_of::<Entry>(), 16);
}

#[test]
fn display_aliases_keep_raw_names_and_sort_metadata_offline() {
    let mut batch = Batch::default();
    let raw = Path::new(OsStr::from_bytes(b"a\xff"));
    for i in 0..260 {
        let info = gio::FileInfo::new();
        if i == 1 {
            info.set_name(raw);
            info.set_display_name("alias");
        } else {
            info.set_name(format!("name-{i}"));
        }
        info.set_file_type(gio::FileType::Regular);
        info.set_size(i);
        info.set_attribute_uint64("time::modified", 55);
        info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, "text/plain");
        batch.push(Entry::from_info(&info), &info);
    }
    let rows = batch.finish();
    assert_eq!(rows[1].name(), raw);
    assert_eq!(rows[1].display_name(), "alias");
    assert_eq!(rows[1].remote_size(), Some(1));
    let info = gio::FileInfo::new();
    rows[1].fill_remote_info(&info);
    assert_eq!(
        info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
            .as_deref(),
        Some("text/plain")
    );
    let folder = gio::Vfs::local().file_for_uri("dav://offline.invalid/");
    let cancel = gio::Cancellable::new();
    let names = SortOrder::default();
    let (rows, _) = resort(
        &folder,
        &rows,
        names,
        &SortValues::Names,
        names.activate(SortKey::Size),
        &cancel,
    )
    .unwrap();
    assert_eq!(rows[258].name(), raw);
    assert_eq!(
        modified_values(&folder, &rows, &cancel, |_| None)
            .unwrap()
            .get(258),
        Some((55, 0))
    );
}

#[test]
fn uniform_metadata_promotes_without_losing_unknowns_or_precision() {
    let mut column = Column::default();
    for index in 0..250 {
        column.push(SortKey::Modified, index, None);
    }
    assert!(column.different.is_none());
    let wide = Some((1_i64 << 40, 123456789));
    column.push(SortKey::Modified, 250, wide);
    column.push(SortKey::Modified, 251, None);
    assert_eq!(column.get(0), None);
    assert_eq!(column.get(249), None);
    assert_eq!(column.get(250), wide);
    assert_eq!(column.get(251), None);
}
