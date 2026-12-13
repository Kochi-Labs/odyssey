//! Remote rows share names, media types and the numeric metadata returned
//! in a single listing. Indexing into a small chunk keeps local rows the
//! same size and lets a sort move the name and its metadata together.
use super::*;

#[derive(Debug)]
pub(super) struct Chunk {
    text: String,
    sizes: SortValues,
    modified: SortValues,
    types: Vec<glib::GString>,
}

impl Default for Chunk {
    fn default() -> Self {
        Self {
            text: String::new(),
            sizes: SortValues::with_capacity(SortKey::Size, 0),
            modified: SortValues::with_capacity(SortKey::Modified, 0),
            types: Vec::new(),
        }
    }
}

impl Chunk {
    pub(super) fn text(&self, start: u16, end: u16) -> &str {
        &self.text[usize::from(start)..usize::from(end)]
    }
}

#[derive(Default)]
pub(super) struct Batch {
    rows: Vec<Entry>,
    pending: Vec<(Entry, u8)>,
    chunk: Chunk,
}

impl Batch {
    pub(super) fn push(&mut self, entry: Entry, info: &gio::FileInfo) {
        let name = entry.display_name();
        // Retain the raw GIO basename when its display alias differs.
        if matches!(entry.filename, Filename::Alternate(_)) || name.len() > usize::from(u16::MAX) {
            self.flush();
            self.rows.push(entry);
            return;
        }
        if self.pending.len() == 255 || self.chunk.text.len() + name.len() > usize::from(u16::MAX) {
            self.flush();
        }
        let chunk = &mut self.chunk;
        chunk.text.push_str(name);
        let kind = entry.file_type();
        chunk.sizes.push(SortKey::Size.value_from_info(info, kind));
        chunk
            .modified
            .push(SortKey::Modified.value_from_info(info, kind));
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
        self.pending.push((entry, media));
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut chunk = std::mem::take(&mut self.chunk);
        chunk.text.shrink_to_fit();
        let chunk = Arc::new(chunk);
        let mut start = 0;
        self.rows.extend(
            self.pending
                .drain(..)
                .enumerate()
                .map(|(index, (mut entry, media))| {
                    let end = start + entry.display_name().len() as u16;
                    entry.filename = Filename::Remote {
                        chunk: chunk.clone(),
                        index: index as u8,
                        start,
                        end,
                        media,
                    };
                    start = end;
                    entry
                }),
        );
    }

    pub(super) fn finish(mut self) -> Vec<Entry> {
        self.flush();
        self.rows
    }
}

impl Entry {
    pub(crate) fn remote_size(&self) -> Option<i64> {
        let Filename::Remote { chunk, index, .. } = &self.filename else {
            return None;
        };
        chunk.sizes.get(usize::from(*index)).map(|(size, _)| size)
    }

    pub(crate) fn fill_remote_info(&self, info: &gio::FileInfo) {
        let Filename::Remote {
            chunk,
            index,
            media,
            ..
        } = &self.filename
        else {
            return;
        };
        if let Some(media) = chunk.types.get(usize::from(*media)) {
            info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, media);
        }
        if let Some(size) = self.remote_size() {
            info.set_size(size);
        }
        if let Some((time, nanos)) = chunk.modified.get(usize::from(*index)) {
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
            .is_some_and(|entry| !matches!(entry.filename, Filename::Remote { .. }))
    {
        return None;
    }
    let mut result = SortValues::with_capacity(key, entries.len());
    for entry in entries {
        let Filename::Remote { chunk, index, .. } = &entry.filename else {
            return None;
        };
        let source = if key == SortKey::Size {
            &chunk.sizes
        } else {
            &chunk.modified
        };
        result.push(source.get(usize::from(*index)));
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
    assert_eq!(std::mem::size_of::<Entry>(), 24);
}
