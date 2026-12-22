//! One private, atomic record per URI. Read older URI-only records in place.
//! Ratings and tags share the same file so unstar cannot orphan metadata.
use gtk::glib;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

const HEADER: &str = "odyssey-star-v1\n";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Annotation {
    pub rating: u8,
    pub tags: String,
}

impl Annotation {
    pub fn parse(rating: u8, raw: &str) -> Result<Self, &'static str> {
        if rating > 5 {
            return Err("Choose a rating from 0 to 5.");
        }
        if raw.chars().any(char::is_control) {
            return Err("Tags cannot contain control characters.");
        }
        let mut tags = Vec::new();
        let mut keys = Vec::new();
        for tag in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if tag.chars().count() > 64 {
                return Err("Use up to 64 characters per tag.");
            }
            let folded = glib::casefold(tag);
            if !keys.contains(&folded) {
                if tags.len() == 16 {
                    return Err("Use up to 16 tags.");
                }
                keys.push(folded);
                tags.push(tag);
            }
        }
        Ok(Self {
            rating,
            tags: tags.join(", "),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Item {
    pub uri: String,
    pub annotation: Annotation,
    revision: Option<(u64, u64, i64, i64)>,
}

impl Item {
    pub fn recent(uri: String) -> Self {
        Self {
            uri,
            annotation: Annotation::default(),
            revision: None,
        }
    }

    pub fn label(&self) -> String {
        let mut label = super::label_for_uri(&self.uri);
        let Annotation { rating, tags } = &self.annotation;
        if *rating != 0 || !tags.is_empty() {
            label.push('\n');
            if *rating != 0 {
                label.push_str(&"★".repeat(usize::from(*rating)));
                if !tags.is_empty() {
                    label.push_str("  ·  ");
                }
            }
            label.push_str(tags);
        }
        label
    }
}

fn key(uri: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, uri)
        .unwrap()
        .into()
}

fn valid(uri: &str) -> bool {
    !uri.chars().any(char::is_control) && super::can_save(uri)
}

fn read(path: &Path) -> io::Result<Option<Item>> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Ok(None);
    }
    let Ok(data) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let (uri, annotation) = if let Some(record) = data.strip_prefix(HEADER) {
        let mut fields = record.splitn(3, '\n');
        let (Some(rating), Some(tags), Some(uri)) = (
            fields.next().and_then(|r| r.parse().ok()),
            fields.next(),
            fields.next(),
        ) else {
            return Ok(None);
        };
        let Ok(annotation) = Annotation::parse(rating, tags) else {
            return Ok(None);
        };
        (uri.to_owned(), annotation)
    } else {
        (data, Annotation::default())
    };
    if !valid(&uri)
        || path
            .file_name()
            .is_none_or(|name| name != key(&uri).as_str())
    {
        return Ok(None);
    }
    Ok(Some(Item {
        uri,
        annotation,
        revision: Some((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())),
    }))
}

pub(super) fn add(dir: &Path, uri: &str) -> io::Result<()> {
    if !valid(uri) || uri.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "This file location cannot be saved.",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(uri.as_bytes())?;
    match tmp.persist_noclobber(dir.join(key(uri))) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error),
    }
}

// Serialize only the compare-and-replace interval across processes. The
// directory descriptor survives the record rename and unlocks on drop.
pub(super) fn update(dir: &Path, expected: &Item, edit: Option<Annotation>) -> io::Result<()> {
    let lock = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    lock.lock()?;
    let path = dir.join(key(&expected.uri));
    if read(&path)?.as_ref() != Some(expected) {
        return Err(io::Error::other("Starred changed. Refresh and try again."));
    }
    let Some(edit) = edit else {
        return fs::remove_file(path);
    };
    let edit = Annotation::parse(edit.rating, &edit.tags).map_err(io::Error::other)?;
    if expected.annotation == edit {
        return Ok(());
    }
    let data = if edit == Annotation::default() {
        expected.uri.clone()
    } else {
        format!("{HEADER}{}\n{}\n{}", edit.rating, edit.tags, expected.uri)
    };
    if data.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data.as_bytes())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn load(dir: &Path) -> io::Result<Vec<Item>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut items = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_name().len() != 64 || !entry.file_type()?.is_file() {
            continue;
        }
        match read(&entry.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => {
                if let Some(item) = result? {
                    items.push(item);
                }
            }
        }
    }
    items.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
    Ok(items)
}

#[cfg(test)]
pub(super) fn list(dir: &Path) -> io::Result<Vec<String>> {
    Ok(load(dir)?.into_iter().map(|item| item.uri).collect())
}

#[cfg(test)]
pub(super) fn remove(dir: &Path, uri: &str) -> io::Result<()> {
    if let Some(item) = load(dir)?.into_iter().find(|item| item.uri == uri) {
        update(dir, &item, None)?;
    }
    Ok(())
}
