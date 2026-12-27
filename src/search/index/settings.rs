//! Only consult this catalog on explicit management or rebuild requests.
//! A missing mount must never be accessed to delete its snapshot.
use super::*;
use std::{
    collections::{BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    path::Component,
};

const MAX_POLICY: usize = 16 * 1024;
pub(super) const MAX_ROOTS: usize = 256;

pub(super) struct Policy {
    // Most visited folders have no exclusions. Check the borrowed parent
    // and basename directly instead of allocating a path per child.
    excluded: HashMap<PathBuf, HashSet<OsString>>,
}

impl Policy {
    pub(super) fn parse(root: &Path, base: &Path, text: &str) -> Option<Self> {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| glib::home_dir().join(".local/state"));
        Self::parse_with_state(root, base, text, state)
    }

    pub(super) fn parse_with_state(
        root: &Path,
        base: &Path,
        text: &str,
        state: PathBuf,
    ) -> Option<Self> {
        if text.len() > MAX_POLICY || text.contains('\0') {
            return None;
        }
        let mut excluded: HashMap<PathBuf, HashSet<OsString>> = HashMap::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let path = Path::new(line);
            if !path.components().all(|c| matches!(c, Component::Normal(_))) {
                return None;
            }
            excluded
                .entry(root.join(path.parent()?))
                .or_default()
                .insert(path.file_name()?.to_owned());
        }
        // XDG homes can be visible, and need not share a parent.
        for home in [
            base.to_owned(),
            glib::user_cache_dir(),
            glib::user_config_dir(),
            glib::user_data_dir(),
            state,
        ] {
            excluded
                .entry(home)
                .or_default()
                .insert(OsString::from("odyssey"));
        }
        Some(Self { excluded })
    }

    pub(super) fn eligible(&self, root: &Path) -> bool {
        root.is_absolute()
            && root.file_name().is_some()
            && !root
                .components()
                .any(|part| part.as_os_str().as_bytes().starts_with(b"."))
            && root
                .ancestors()
                .all(|path| match (path.parent(), path.file_name()) {
                    (Some(folder), Some(name)) => self.include(folder, name),
                    _ => true,
                })
            && pin(root).and_then(|file| root_id(&file)).is_ok()
            && fs::canonicalize(root).is_ok_and(|resolved| resolved.as_os_str() == root.as_os_str())
    }

    pub(super) fn include(&self, folder: &Path, name: &OsStr) -> bool {
        self.excluded
            .get(folder)
            .is_none_or(|names| !names.contains(name))
    }
}

pub(super) struct Snapshot {
    pub(super) db: PathBuf,
    pub(super) root: Option<PathBuf>,
    pub(super) exclusions: String,
    pub(super) bytes: u64,
    pub(super) can_refresh: bool,
}

fn policy(db: &Path, base: &Path) -> Option<(PathBuf, String)> {
    let conn = reader(db)?;
    let (path, text): (Vec<u8>, String) = conn
        .query_row(
            "SELECT path, exclusions FROM root WHERE version=2 AND length(path) BETWEEN 1 AND 4096
            AND length(CAST(exclusions AS BLOB)) <= ?1
            AND instr(path, x'00')=0 AND instr(CAST(exclusions AS BLOB), x'00')=0
            AND NOT EXISTS (SELECT 1 FROM root LIMIT 1 OFFSET 1)",
            [MAX_POLICY],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    let root = PathBuf::from(OsStr::from_bytes(&path));
    Policy::parse(&root, base, &text)?;
    // Never take an unlink target or a new build path from a SQLite row.
    (root.is_absolute() && database(db.parent()?, &root) == db).then_some((root, text))
}

fn cache_name(name: &str) -> Option<&str> {
    let (name, rest) = if let Some(stage) = name.strip_prefix('.') {
        stage
            .split_once(".pending-")
            .map(|(prefix, _)| (prefix, ""))?
    } else {
        name.split_at_checked(71)?
    };
    let hash = name.strip_suffix(".sqlite")?;
    (hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(rest, "" | "-journal" | "-shm" | "-wal"))
    .then_some(name)
}

pub(super) fn catalog(base: &Path) -> io::Result<Vec<Snapshot>> {
    let dir = match private_dir(base, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(key) = name.to_str().and_then(cache_name) {
            names.insert(dir.join(key));
            if names.len() > MAX_ROOTS {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|db| {
            let (root, exclusions) = policy(&db, base)
                .map(|(path, text)| (Some(path), text))
                .unwrap_or_default();
            let meta = fs::symlink_metadata(&db);
            // An orphan stage can be cleaned on the next build. An existing
            // snapshot with unreadable exclusions requires explicit deletion.
            let can_refresh = root.is_some()
                || meta
                    .as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
            Snapshot {
                db,
                root,
                exclusions,
                bytes: meta.map_or(0, |m| m.len()),
                can_refresh,
            }
        })
        .collect())
}

pub(super) fn valid_db(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| cache_name(name) == Some(name))
}

pub(super) fn overlaps(snapshots: &[Snapshot], root: &Path) -> bool {
    snapshots
        .iter()
        .filter_map(|entry| entry.root.as_deref())
        .any(|path| root != path && (path.starts_with(root) || root.starts_with(path)))
}
