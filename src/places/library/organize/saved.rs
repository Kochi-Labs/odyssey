//! Only explicit, named annotation criteria can reach this store. Never
//! serialize the query entry, document names, URIs or content terms.
use super::super::catalog;
use gtk::glib;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, mkdirat, openat, openat2};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

const MAX_FILTERS: usize = 64;
const MAX_BYTES: u64 = 64 * 1024;
const HEADER: &str = "odyssey-star-filters-v1\n";
const FILE: &str = "starred";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Criterion {
    pub(super) name: String,
    pub(super) tag: String,
    pub(super) minimum: u32,
    pub(super) include: bool,
}

impl Criterion {
    pub(super) fn new(name: &str, tag: &str, minimum: u32, include: bool) -> Option<Self> {
        let valid = |s: &str| {
            s.chars().count() <= 64
                && !s.chars().any(char::is_control)
                && !s.contains("://")
                && !(s.contains(':') && s.contains('@'))
        };
        let name_trimmed = name.trim();
        if name_trimmed.is_empty()
            || !valid(name)
            || !valid(tag)
            || tag.contains(',')
            || minimum > 5
        {
            return None;
        }
        Some(Self {
            name: name_trimmed.to_owned(),
            tag: tag.trim().to_owned(),
            minimum,
            include,
        })
    }

    pub(super) fn query(&self) -> String {
        if self.tag.is_empty() {
            String::new()
        } else {
            format!("#{}", self.tag)
        }
    }

    pub(super) fn duplicate(&self, others: &[Criterion]) -> bool {
        let key = glib::casefold(&self.name);
        others
            .iter()
            .any(|entry| glib::casefold(&entry.name) == key)
    }
}

pub(super) enum Edit {
    Add(Criterion),
    Remove(Criterion),
}

fn trusted(file: &File, mask: u32) -> io::Result<()> {
    let meta = file.metadata()?;
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & mask != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn directory(base: &Path, create: bool) -> io::Result<File> {
    if !base.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let mut dir = File::from(openat2(
        CWD,
        base,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    trusted(&dir, 0o022)?;
    for name in ["odyssey", "filters"] {
        if create
            && let Err(e) = mkdirat(&dir, name, Mode::RWXU)
            && e != rustix::io::Errno::EXIST
        {
            return Err(e.into());
        }
        dir = File::from(openat(&dir, name, flags, Mode::empty())?);
        trusted(&dir, if name == "filters" { 0o077 } else { 0o022 })?;
    }
    Ok(dir)
}

fn decode(text: &str) -> Option<Vec<Criterion>> {
    let mut result = Vec::new();
    for line in text.strip_prefix(HEADER)?.lines() {
        let mut fields = line.split('\t');
        let entry = Criterion::new(
            fields.next()?,
            fields.next()?,
            fields.next()?.parse().ok()?,
            fields.next()?.parse().ok()?,
        )?;
        if fields.next().is_some() || result.len() >= MAX_FILTERS || entry.duplicate(&result) {
            return None;
        }
        result.push(entry);
    }
    Some(result)
}

fn read(dir: &File) -> io::Result<Vec<Criterion>> {
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = match openat(dir, FILE, flags, Mode::empty()) {
        Err(rustix::io::Errno::NOENT) => return Ok(vec![]),
        result => File::from(result?),
    };
    trusted(&file, 0o077)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 != meta.len() || !text.ends_with('\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    decode(&text).ok_or(io::ErrorKind::InvalidData.into())
}

fn raw(base: &Path) -> io::Result<Vec<Criterion>> {
    match directory(base, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        dir => read(&dir?),
    }
}

pub(in crate::places::library) fn tag_names() -> io::Result<Vec<String>> {
    Ok(raw(&glib::user_config_dir())?
        .into_iter()
        .map(|c| c.tag)
        .collect())
}

pub(super) fn load(base: &Path) -> io::Result<Vec<Criterion>> {
    let mut filters = raw(base)?;
    if !filters.is_empty() && base == glib::user_config_dir() {
        let catalog = catalog::Catalog::read(&super::super::stars_dir())?;
        for item in &mut filters {
            item.tag = catalog.display(&item.tag).to_owned();
        }
    }
    Ok(filters)
}

pub(super) fn update(base: &Path, edit: Edit) -> io::Result<()> {
    let dir = directory(base, matches!(edit, Edit::Add(_)))?;
    dir.try_lock().map_err(io::Error::other)?;
    let mut filters = read(&dir)?;
    let catalog = (base == glib::user_config_dir())
        .then(|| catalog::Catalog::read(&super::super::stars_dir()))
        .transpose()?;
    match edit {
        Edit::Add(mut entry) => {
            if filters.len() >= MAX_FILTERS || entry.duplicate(&filters) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if let Some(catalog) = catalog {
                entry.tag = catalog.stored_name(&entry.tag).to_owned();
            }
            filters.push(entry);
        }
        Edit::Remove(entry) => {
            let i = filters
                .iter()
                .position(|item| {
                    let mut current = item.clone();
                    if let Some(catalog) = &catalog {
                        current.tag = catalog.display(&item.tag).to_owned();
                    }
                    current == entry
                })
                .ok_or(io::ErrorKind::NotFound)?;
            filters.remove(i);
        }
    }
    let pinned = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mut tmp = tempfile::NamedTempFile::new_in(&pinned)?;
    tmp.write_all(HEADER.as_bytes())?;
    for Criterion {
        name,
        tag,
        minimum,
        include,
    } in filters
    {
        writeln!(tmp, "{name}\t{tag}\t{minimum}\t{include}")?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(pinned.join(FILE)).map_err(|e| e.error)?;
    dir.sync_all()
}
