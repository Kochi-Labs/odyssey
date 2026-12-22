//! One private, atomic record per URI. Read older URI-only records in place.
//! Ratings and tags share the same file so unstar cannot orphan metadata.
mod journal;
use gtk::glib;
pub(crate) use journal::MoveIndex;
pub(super) use journal::track_move;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

const NOTE: &str = "odyssey-annotation-v2\n";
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
    pub starred: bool,
    identity: Option<String>,
    pub annotation: Annotation,
    revision: Option<(u64, u64, i64, i64)>,
}

impl Item {
    pub(super) fn is_bound(&self) -> bool {
        self.identity.is_some()
    }

    pub fn recent(uri: String) -> Self {
        Self {
            uri,
            starred: false,
            identity: None,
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

fn open_record(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
}

fn read(path: &Path) -> io::Result<Option<Item>> {
    #[cfg(test)]
    crate::tests::scroll::ANNOTATIONS.hit();
    let file = open_record(path)?;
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
    let mut starred = true;
    let mut identity = None;
    let body = if let Some(record) = data.strip_prefix(NOTE) {
        let Some((flag, rest)) = record.split_once('\n') else {
            return Ok(None);
        };
        starred = match flag {
            "1" => true,
            "0" => false,
            _ => return Ok(None),
        };
        let Some((id, rest)) = rest.split_once('\n') else {
            return Ok(None);
        };
        if !id.is_empty() {
            if id.split(':').count() != 3
                || id.split(':').any(|field| field.parse::<u128>().is_err())
            {
                return Ok(None);
            }
            identity = Some(id.to_owned());
        }
        Some(rest)
    } else {
        data.strip_prefix(HEADER)
    };
    let (uri, annotation) = if let Some(record) = body {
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
        starred,
        identity,
        annotation,
        revision: Some((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())),
    }))
}

// Use a birth timestamp as well as the inode so inode reuse cannot silently
// transfer a note. Filesystems with no birth time retain the legacy star UI.
fn identity(uri: &str) -> io::Result<String> {
    let path = crate::file_manager::local_uri(uri).ok_or(io::ErrorKind::InvalidInput)?;
    object_identity(&path, false)
}

fn object_identity(path: &Path, allow_dir: bool) -> io::Result<String> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    let file = File::from(openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let m = file.metadata()?;
    if !(m.is_file() || allow_dir && m.is_dir()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let created = m
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    Ok(format!("{}:{}:{}", m.dev(), m.ino(), created.as_nanos()))
}

pub(super) fn validate(item: &Item) -> io::Result<()> {
    if let Some(expected) = &item.identity
        && identity(&item.uri)? != *expected
    {
        return Err(io::Error::other("The file at this location has changed."));
    }
    Ok(())
}

fn existing(dir: &Path, uri: &str) -> io::Result<Option<Item>> {
    if !valid(uri) || uri.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match read(&dir.join(key(uri))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(None) => Err(io::Error::other(
            "Unrecognized record. Kept the existing data.",
        )),
        other => other,
    }
}

pub(super) fn for_edit(dir: &Path, uri: &str) -> io::Result<Item> {
    let _lock = lock_existing(dir)?;
    let mut item = existing(dir, uri)?.unwrap_or_else(|| Item::recent(uri.to_owned()));
    if item.identity.is_none() {
        if item.annotation != Annotation::default() {
            return Err(io::Error::other(
                "This older note belongs to a location. Review it in Starred before adding a new note.",
            ));
        }
        item.identity = Some(identity(uri)?);
    }
    validate(&item)?;
    Ok(item)
}

pub(super) fn bind_if_available(mut item: Item) -> Item {
    if item.identity.is_none()
        && item.annotation == Annotation::default()
        && item.uri.starts_with("file:")
    {
        item.identity = identity(&item.uri).ok();
    }
    item
}

pub(super) fn add(dir: &Path, uri: &str) -> io::Result<()> {
    let lock = lock_existing(dir)?;
    let item = existing(dir, uri)?.unwrap_or_else(|| Item::recent(uri.to_owned()));
    drop(lock);
    write(dir, &item, true, item.annotation.clone())
}

pub(super) fn unstar(dir: &Path, item: &Item) -> io::Result<()> {
    if !item.starred {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    write(dir, item, false, item.annotation.clone())
}

pub(super) fn update(dir: &Path, item: &Item, edit: Option<Annotation>) -> io::Result<()> {
    write(
        dir,
        item,
        item.starred && edit.is_some(),
        edit.unwrap_or_default(),
    )
}

fn encode(expected: &Item, starred: bool, edit: &Annotation) -> String {
    let empty = edit == &Annotation::default();
    if empty && expected.identity.is_none() {
        expected.uri.clone()
    } else if starred && expected.identity.is_none() {
        format!("{HEADER}{}\n{}\n{}", edit.rating, edit.tags, expected.uri)
    } else {
        format!(
            "{NOTE}{}\n{}\n{}\n{}\n{}",
            u8::from(starred),
            expected.identity.as_deref().unwrap_or_default(),
            edit.rating,
            edit.tags,
            expected.uri
        )
    }
}

fn lock_existing(dir: &Path) -> io::Result<Option<File>> {
    let lock = open_locked(dir)?;
    if let Some(file) = &lock {
        journal::recover(dir, file)?;
    }
    Ok(lock)
}

fn open_locked(dir: &Path) -> io::Result<Option<File>> {
    let lock = match File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
    {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    lock.lock()?;
    Ok(Some(lock))
}

fn stage(dir: &Path, data: &str) -> io::Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data.as_bytes())?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

// Compare the revision under the directory lock. A new annotation never
// overwrites a concurrent star. Legacy files are upgraded individually on edit.
fn write(dir: &Path, expected: &Item, starred: bool, edit: Annotation) -> io::Result<()> {
    let edit = Annotation::parse(edit.rating, &edit.tags).map_err(io::Error::other)?;
    let empty = edit == Annotation::default();
    if !empty && (starred || !expected.starred) {
        validate(expected)?;
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let lock = lock_existing(dir)?.ok_or(io::ErrorKind::NotFound)?;
    let path = dir.join(key(&expected.uri));
    let previous = existing(dir, &expected.uri)?;
    // A second Star request may have won between the initial read and
    // acquisition of the lock. Its record already satisfies this request.
    if starred
        && empty
        && expected.revision.is_none()
        && let Some(item) = &previous
        && item.starred
    {
        return validate(item);
    }
    if previous.as_ref().and_then(|i| i.revision) != expected.revision {
        return Err(io::Error::other("Starred changed. Refresh and try again."));
    }
    if !starred && empty {
        if previous.is_some() {
            fs::remove_file(path)?;
            lock.sync_all()?;
        }
        return Ok(());
    }
    if expected.starred == starred && expected.annotation == edit {
        return Ok(());
    }
    let data = encode(expected, starred, &edit);
    if data.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let tmp = stage(dir, &data)?;
    if !empty && (starred || !expected.starred) {
        validate(expected)?;
    }
    if expected.revision.is_none() {
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
    } else {
        tmp.persist(path).map_err(|e| e.error)?;
    }
    lock.sync_all()
}

#[cfg(test)]
pub(super) fn load(dir: &Path) -> io::Result<Vec<Item>> {
    Ok(all(dir)?.into_iter().filter(|item| item.starred).collect())
}

pub(super) fn all(dir: &Path) -> io::Result<Vec<Item>> {
    let mut items = Vec::new();
    visit_records(dir, |item| {
        items.push(item);
        Ok(())
    })?;
    items.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
    Ok(items)
}

// The callback runs under the store lock. It must not re-enter the library.
pub(super) fn visit_records(
    dir: &Path,
    visit: impl FnMut(Item) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(test)]
    crate::tests::scroll::ANNOTATIONS.hit();
    let Some(lock) = open_locked(dir)? else {
        return Ok(());
    };
    // An incomplete or unknown journal blocks edits, but existing records
    // remain available for inspection and recovery.
    if let Err(error) = journal::recover(dir, &lock) {
        journal::warn(&error);
    }
    scan(dir, &|| Ok(()), visit)
}

fn scan(
    dir: &Path,
    check: &dyn Fn() -> io::Result<()>,
    mut visit: impl FnMut(Item) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        check()?;
        let entry = entry?;
        if entry.file_name().len() != 64 || !entry.file_type()?.is_file() {
            continue;
        }
        match read(&entry.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => {
                if let Some(item) = result? {
                    visit(item)?;
                }
            }
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests;
