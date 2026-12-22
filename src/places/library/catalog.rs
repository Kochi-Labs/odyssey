//! The internal key of a pre-catalog tag is its original spelling. That
//! makes existing notes and saved filters valid references without rewriting
//! them. Names can change, but keys never do. Reused keys get fresh IDs.
use super::{badges, organize::saved, stars, stars_dir};
use gtk::glib;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};

const FILE: &str = ".tag-catalog";
const HEADER: &str = "odyssey-tags-v1";
const LIMIT: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tag {
    pub id: String,
    pub name: String,
    pub color: [u8; 3],
}

pub(crate) fn defaults() -> Vec<Tag> {
    [
        ("Red", [255, 91, 87]),
        ("Orange", [255, 159, 48]),
        ("Yellow", [255, 207, 52]),
        ("Green", [61, 194, 93]),
        ("Blue", [46, 148, 255]),
        ("Purple", [174, 107, 220]),
        ("Gray", [143, 143, 148]),
    ]
    .into_iter()
    .map(|(name, color)| Tag {
        id: name.into(),
        name: name.into(),
        color,
    })
    .collect()
}

#[derive(Default)]
pub(super) struct Catalog {
    tags: Vec<Tag>,
    names: HashMap<String, usize>,
    ids: HashMap<String, usize>,
    redirects: Vec<(String, String)>,
    // Changes only when existing names can point somewhere else. Adding a
    // previously unknown name does not invalidate unrelated pending edits.
    pub(super) epoch: u64,
    initialized: bool,
}

fn folded(s: &str) -> String {
    glib::casefold(s).into()
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && s == s.trim()
        && !s.contains(',')
        && s.chars().count() <= 64
        && !s.chars().any(char::is_control)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid tag catalog. Existing tags were preserved.",
    )
}

impl Catalog {
    fn initial() -> Self {
        let mut result = Self::default();
        for tag in defaults() {
            result.push(tag);
        }
        result
    }

    fn push(&mut self, tag: Tag) {
        self.names.insert(folded(&tag.name), self.tags.len());
        self.ids.insert(folded(&tag.id), self.tags.len());
        self.tags.push(tag);
    }

    fn add(&mut self, name: &str, color: [u8; 3]) -> usize {
        let key = folded(name);
        if let Some(&i) = self.names.get(&key) {
            return i;
        }
        let id = if self.ids.contains_key(&key) {
            glib::uuid_string_random().into()
        } else {
            name.to_owned()
        };
        self.push(Tag {
            id,
            name: name.into(),
            color,
        });
        self.tags.len() - 1
    }

    fn decode(data: &str) -> Option<Self> {
        let mut lines = data.strip_suffix('\n')?.lines();
        let (header, epoch) = lines.next()?.split_once('\t')?;
        if header != HEADER {
            return None;
        }
        let mut out = Self {
            epoch: epoch.parse().ok()?,
            initialized: true,
            ..Self::default()
        };
        for line in lines {
            let mut fields = line.split('\t');
            let id = fields.next()?;
            let name = fields.next()?;
            if !valid(id) || !valid(name) || out.ids.contains_key(&folded(id)) {
                return None;
            }
            if let Some(rgb) = fields.next() {
                if fields.next().is_some()
                    || rgb.len() != 6
                    || out.names.contains_key(&folded(name))
                {
                    return None;
                }
                let [_, r, g, b] = u32::from_str_radix(rgb, 16).ok()?.to_be_bytes();
                out.push(Tag {
                    id: id.into(),
                    name: name.into(),
                    color: [r, g, b],
                });
            } else {
                let target = *out.ids.get(&folded(name))?;
                if out.tags[target].id != name {
                    return None;
                }
                out.ids.insert(folded(id), target);
                out.redirects.push((id.into(), name.into()));
            }
        }
        (!out.tags.is_empty()).then_some(out)
    }

    pub(super) fn read(dir: &Path) -> io::Result<Self> {
        let file = match stars::open_record(&dir.join(FILE)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::initial()),
            result => result?,
        };
        let meta = file.metadata()?;
        // SAFETY: geteuid takes no arguments.
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.len() > LIMIT as u64
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
        {
            return Err(invalid());
        }
        let mut data = String::new();
        file.take(LIMIT as u64 + 1).read_to_string(&mut data)?;
        if data.len() as u64 != meta.len() {
            return Err(invalid());
        }
        Self::decode(&data).ok_or_else(invalid)
    }

    fn persist(&self, dir: &Path, lock: &File) -> io::Result<()> {
        use std::fmt::Write;
        let mut data = format!("{HEADER}\t{}\n", self.epoch);
        for tag in &self.tags {
            let [r, g, b] = tag.color;
            writeln!(&mut data, "{}\t{}\t{r:02x}{g:02x}{b:02x}", tag.id, tag.name).unwrap();
        }
        for (id, target) in &self.redirects {
            writeln!(&mut data, "{id}\t{target}").unwrap();
        }
        if data.len() > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        stars::stage(dir, &data)?
            .persist(dir.join(FILE))
            .map_err(|e| e.error)?;
        badges::invalidate(dir);
        lock.sync_all()
    }

    fn import(&mut self, dir: &Path, filters: Vec<String>) -> io::Result<()> {
        let mut budget = LIMIT;
        for name in filters {
            if !name.is_empty() {
                self.add(&name, [143, 143, 148]);
            }
        }
        stars::scan(dir, &|| Ok(()), |item| {
            if !item.annotation.tags.is_empty() {
                badges::changed(dir, &item.uri, &item.annotation);
            }
            for tag in item.annotation.tags.split(", ").filter(|t| !t.is_empty()) {
                let count = self.tags.len();
                self.add(tag, [143, 143, 148]);
                if count != self.tags.len() {
                    budget = budget
                        .checked_sub(2 * tag.len() + 9)
                        .ok_or(io::ErrorKind::FileTooLarge)?;
                }
            }
            Ok(())
        })?;
        self.initialized = true;
        Ok(())
    }

    pub(super) fn stored_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.names
            .get(&folded(name))
            .map(|&i| self.tags[i].id.as_str())
            .unwrap_or(name)
    }

    pub(super) fn display<'a>(&'a self, id: &'a str) -> &'a str {
        self.ids
            .get(&folded(id))
            .map(|&i| self.tags[i].name.as_str())
            .unwrap_or(id)
    }

    pub(super) fn resolve_tags(&self, tags: &mut String) {
        if tags.is_empty() || !self.initialized {
            return;
        }
        let mut resolved = Vec::new();
        for key in tags.split(", ") {
            let name = self.display(key);
            if !resolved.contains(&name) {
                resolved.push(name)
            }
        }
        *tags = resolved.join(", ");
    }

    pub(super) fn keys(&mut self, dir: &Path, lock: &File, tags: &str) -> io::Result<String> {
        if tags.is_empty() || !self.initialized {
            return Ok(tags.to_owned());
        }
        let size = self.tags.len();
        let mut keys = Vec::new();
        for name in tags.split(", ") {
            let i = self.add(name, [143, 143, 148]);
            keys.push(self.tags[i].id.clone());
        }
        if self.tags.len() != size {
            self.persist(dir, lock)?
        }
        Ok(keys.join(", "))
    }

    fn edit(
        &mut self,
        original: Option<&Tag>,
        name: &str,
        color: [u8; 3],
        merge: Option<&Tag>,
    ) -> io::Result<Tag> {
        let name = name.trim();
        if !valid(name) || name.contains("://") || (name.contains(':') && name.contains('@')) {
            return Err(io::Error::other(
                "Use a tag name of 1 to 64 characters without commas, control characters or addresses.",
            ));
        }
        let target = self.names.get(&folded(name)).copied();
        let stale = || io::Error::other("Tags changed. Refresh and try again.");
        let Some(original) = original else {
            if merge.is_some() {
                return Err(stale());
            }
            if target.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let i = self.add(name, color);
            return Ok(self.tags[i].clone());
        };
        let i = self
            .ids
            .get(&folded(&original.id))
            .copied()
            .filter(|&i| &self.tags[i] == original)
            .ok_or_else(stale)?;
        if let Some(j) = target.filter(|&j| j != i) {
            let Some(accepted) = merge else {
                return Err(io::ErrorKind::AlreadyExists.into());
            };
            if &self.tags[j] != accepted {
                return Err(stale());
            }
            for (_, to) in &mut self.redirects {
                if to == &original.id {
                    *to = accepted.id.clone();
                }
            }
            self.redirects
                .push((original.id.clone(), accepted.id.clone()));
            self.tags.remove(i);
            self.epoch = self.epoch.checked_add(1).ok_or_else(invalid)?;
            return Ok(accepted.clone());
        }
        if merge.is_some() {
            return Err(stale());
        }
        if self.tags[i].name != name {
            self.epoch = self.epoch.checked_add(1).ok_or_else(invalid)?
        }
        self.tags[i].name = name.into();
        self.tags[i].color = color;
        Ok(self.tags[i].clone())
    }
}

pub(crate) fn quick() -> io::Result<Vec<Tag>> {
    Ok(Catalog::read(&stars_dir())?.tags)
}

fn locked(dir: &Path) -> io::Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    stars::lock_existing(dir)?.ok_or(io::ErrorKind::NotFound.into())
}

pub(crate) fn load() -> io::Result<Vec<Tag>> {
    let dir = stars_dir();
    let existing = Catalog::read(&dir)?;
    if existing.initialized {
        return Ok(existing.tags);
    }
    let filters = saved::tag_names()?;
    let lock = locked(&dir)?;
    let mut catalog = Catalog::read(&dir)?;
    if !catalog.initialized {
        catalog.import(&dir, filters)?;
        catalog.persist(&dir, &lock)?;
    }
    Ok(catalog.tags)
}

pub(crate) fn save(
    original: Option<&Tag>,
    name: &str,
    color: [u8; 3],
    merge_into: Option<&Tag>,
) -> io::Result<Tag> {
    let dir = stars_dir();
    let lock = locked(&dir)?;
    let mut catalog = Catalog::read(&dir)?;
    if !catalog.initialized {
        catalog.import(&dir, saved::tag_names()?)?;
    }
    let changed = catalog.edit(original, name, color, merge_into)?;
    catalog.persist(&dir, &lock)?;
    Ok(changed)
}

pub(crate) fn resolve(name: &str) -> io::Result<String> {
    let catalog = Catalog::read(&stars_dir())?;
    Ok(if catalog.names.contains_key(&folded(name)) {
        name
    } else {
        catalog.display(name)
    }
    .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::{gio, prelude::*};
    use stars::Annotation;

    #[test]
    fn legacy_tags_follow_renames_merges_and_reused_names_without_rewriting_records() {
        let root = tempfile::tempdir().unwrap();
        let dir = &root.path().join("notes");
        let doc = root.path().join("file");
        fs::write(&doc, b"unchanged").unwrap();
        let uri = gio::File::for_path(&doc).uri();
        stars::add(dir, &uri).unwrap();
        let note = stars::for_edit(dir, &uri).unwrap();
        let old = Annotation::parse(4, "Work, Client, personal").unwrap();
        stars::update(dir, &note, Some(old.clone())).unwrap();
        let before = stars::for_edit(dir, &uri).unwrap();
        let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let bytes = fs::read(&path).unwrap();
        let lock = locked(dir).unwrap();
        let mut catalog = Catalog::read(dir).unwrap();
        catalog.import(dir, vec!["Saved only".into()]).unwrap();
        assert_eq!(catalog.tags.len(), 7 + 4);
        let work = catalog.tags[catalog.names["work"]].clone();
        let client = catalog.tags[catalog.names["client"]].clone();
        let change = catalog
            .edit(Some(&work), "WORK", [0, 90, 200], None)
            .unwrap();
        assert_eq!(change.id, work.id);
        catalog.persist(dir, &lock).unwrap();
        drop(lock);
        assert_eq!(
            stars::all(dir).unwrap()[0].annotation.tags,
            "WORK, Client, personal"
        );
        assert!(stars::update(dir, &before, Some(old)).is_err());

        let lock = locked(dir).unwrap();
        let mut catalog = Catalog::read(dir).unwrap();
        assert_eq!(
            catalog
                .edit(Some(&change), "Client", [0; 3], None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut stale = client.clone();
        stale.color = [1; 3];
        assert!(
            catalog
                .edit(Some(&change), "Client", [0; 3], Some(&stale))
                .is_err()
        );
        assert_eq!(
            catalog
                .edit(Some(&change), "Client", [0; 3], Some(&client))
                .unwrap(),
            client
        );
        catalog.persist(dir, &lock).unwrap();
        drop(lock);
        let current = stars::all(dir).unwrap().pop().unwrap();
        assert_eq!(current.annotation.tags, "Client, personal");
        assert!(current.starred);
        assert_eq!(current.annotation.rating, 4);
        assert_eq!(fs::read(&path).unwrap(), bytes);

        let lock = locked(dir).unwrap();
        let mut catalog = Catalog::read(dir).unwrap();
        let second = catalog.edit(None, "Work", [2, 3, 4], None).unwrap();
        assert_ne!(second.id, work.id);
        catalog.persist(dir, &lock).unwrap();
        drop(lock);
        assert_eq!(
            stars::all(dir).unwrap()[0].annotation.tags,
            "Client, personal"
        );
        stars::update(
            dir,
            &current,
            Some(Annotation::parse(4, "Client, Work, personal").unwrap()),
        )
        .unwrap();
        assert_eq!(
            stars::all(dir).unwrap()[0].annotation.tags,
            "Client, Work, personal"
        );
        assert_eq!(fs::read(&doc).unwrap(), b"unchanged");
    }
}
