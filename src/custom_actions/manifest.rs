//! Action packs are inert UTF-8 files. Reading a pack never executes code.
use super::{Action, Target, config};
use gtk::{gio, glib};
use rustix::fs::{AtFlags, Dir, unlinkat};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Pack {
    pub id: String,
    pub action: Action,
    pub enabled: bool,
    previous: Previous,
    folder: bool,
    mime: Option<String>,
    min: usize,
    max: usize,
    digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Previous {
    Missing,
    Invalid,
    Saved(Box<Pack>),
}

fn invalid() -> io::Error {
    io::Error::other("Invalid or unsupported action pack.")
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_+.".contains(&c))
}
pub(super) fn parse(data: &str) -> io::Result<Pack> {
    if data.len() > config::MAX_BYTES as usize
        || data
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\r')
    {
        return Err(invalid());
    }
    let mut lines = data.lines();
    if lines.next() != Some("[Action]") {
        return Err(invalid());
    }
    let mut fields = HashMap::new();
    let mut names = HashMap::new();
    let mut args = vec![];
    for line in lines {
        if line.contains('\r') {
            return Err(invalid());
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = line.split_once('=').ok_or_else(invalid)?;
        if k == "Arg" {
            if args.len() >= config::MAX_ARGS {
                return Err(invalid());
            }
            args.push(v.to_owned());
            continue;
        }
        if let Some(lang) = k.strip_prefix("Name[").and_then(|s| s.strip_suffix(']')) {
            if !token(lang)
                || v.trim().is_empty()
                || v.len() > 128
                || names.insert(lang, v).is_some()
            {
                return Err(invalid());
            }
        } else if fields.insert(k, v).is_some() {
            return Err(invalid());
        }
    }
    let id = fields.remove("Id").ok_or_else(invalid)?;
    let name = fields.remove("Name").ok_or_else(invalid)?;
    let program = PathBuf::from(fields.remove("Program").ok_or_else(invalid)?);
    let folder = match fields.remove("Kind") {
        Some("file") => false,
        Some("folder") => true,
        _ => return Err(invalid()),
    };
    let mime = fields.remove("Mime");
    let min = fields
        .remove("MinSelection")
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    let max = fields
        .remove("MaxSelection")
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    if fields.remove("Version") != Some("1")
        || !fields.is_empty()
        || !token(id)
        || !id.as_bytes()[0].is_ascii_alphanumeric()
        || name.trim().is_empty()
        || name.len() > 128
        || !program.is_absolute()
        || min == 0
        || min > max
        || max > 64
        || mime.is_some_and(|m| {
            folder || !m.split_once('/').is_some_and(|(a, b)| token(a) && token(b))
        })
    {
        return Err(invalid());
    }
    let label = glib::language_names()
        .iter()
        .find_map(|lang| names.get(lang.as_str()).copied())
        .unwrap_or(name)
        .to_owned();
    Ok(Pack {
        id: id.into(),
        action: Action {
            label,
            program,
            args,
        },
        enabled: false,
        previous: Previous::Missing,
        folder,
        mime: mime.map(String::from),
        min,
        max,
        digest: glib::compute_checksum_for_data(glib::ChecksumType::Sha256, data.as_bytes())
            .unwrap()
            .into(),
    })
}

impl Pack {
    pub(super) fn previous(&self) -> Option<&Pack> {
        match &self.previous {
            Previous::Saved(pack) => Some(pack),
            _ => None,
        }
    }

    pub(super) fn label(&self) -> String {
        format!("{} · {}", self.action.label, self.id)
    }

    pub fn matches(&self, targets: &[Target]) -> bool {
        (self.min..=self.max).contains(&targets.len())
            && targets.iter().all(|t| {
                self.folder == t.folder
                    && self.mime.as_ref().is_none_or(|m| {
                        let (mime, unknown) = gio::content_type_guess(Some(&t.path), None);
                        !unknown && mime.as_str() == m
                    })
            })
    }
    fn filename(&self) -> String {
        format!("{}.action", self.id)
    }
    fn backup(&self) -> String {
        format!("{}.previous", self.id)
    }
    pub fn summary(&self) -> String {
        format!(
            "{}\nKind={}   Mime={}   {}–{}\n",
            self.id,
            if self.folder { "folder" } else { "file" },
            self.mime.as_deref().unwrap_or("*"),
            self.min,
            self.max
        )
    }
    fn approval(&self) -> String {
        format!("{}.approved", self.id)
    }
}

fn load(dir: &File, name: &str, review_backup: bool) -> io::Result<Pack> {
    // Disabled packs have no approval file. The command picker can skip
    // their entire manifest (up to 64 KiB each) and their rollback copy.
    // The manager still needs to review them, including broken approvals.
    let id = name
        .strip_suffix(".action")
        .filter(|id| token(id))
        .ok_or_else(invalid)?;
    let approval = config::read(dir, &format!("{id}.approved"));
    if !review_backup && approval.is_err() {
        return Err(invalid());
    }
    let mut p = parse(&config::read(dir, name)?)?;
    if p.filename() != name {
        return Err(invalid());
    }
    // Only the manager needs rollback bytes. Include the exact previous
    // manifest in the reviewed snapshot so even a same-ID swap invalidates it.
    if review_backup {
        p.previous = match config::read(dir, &p.backup()).and_then(|text| parse(&text)) {
            Ok(previous) if previous.id == p.id => Previous::Saved(Box::new(previous)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Previous::Missing,
            _ => Previous::Invalid,
        };
    }
    p.enabled = approval.is_ok_and(|d| d == p.digest);
    Ok(p)
}

// Hard bounds on both directory iteration and I/O, including invalid entries.
// The canonical file name gives each ID exactly one slot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Manager,
    Commands,
    Import,
}

fn scan(dir: &File, purpose: Purpose) -> io::Result<Vec<Pack>> {
    let mut result = vec![];
    let mut seen = 0;
    for (i, entry) in Dir::read_from(dir)?.enumerate() {
        if i >= 256 {
            return Err(invalid());
        }
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if name.ends_with(".action") {
            seen += 1;
            if seen + usize::from(purpose == Purpose::Import) > config::MAX_ACTIONS {
                return Err(invalid());
            }
            if purpose != Purpose::Import
                && let Ok(p) = load(dir, name, purpose == Purpose::Manager)
                && (purpose == Purpose::Manager || p.enabled)
            {
                result.push(p)
            }
        }
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

pub(super) fn list(root: &Path) -> io::Result<Vec<Pack>> {
    catalog(root, Purpose::Manager)
}

pub(super) fn commands(root: &Path) -> io::Result<Vec<Pack>> {
    catalog(root, Purpose::Commands)
}

fn catalog(root: &Path, purpose: Purpose) -> io::Result<Vec<Pack>> {
    match config::folder(root, true, false) {
        Ok(dir) => scan(&dir, purpose),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}

// An unrelated child forked by another thread may briefly inherit this open
// file description before exec. Explicit unlock avoids a spurious busy error.
struct Lock<'a>(&'a File);
impl<'a> Lock<'a> {
    fn acquire(dir: &'a File) -> io::Result<Self> {
        dir.try_lock().map_err(io::Error::other)?;
        Ok(Self(dir))
    }
}
impl Drop for Lock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn stage(dir: &File, data: &str) -> io::Result<tempfile::NamedTempFile> {
    // Keep staging and rename on the pinned directory, even if its path moves.
    let base = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mut tmp = tempfile::NamedTempFile::new_in(&base)?;
    tmp.write_all(data.as_bytes())?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}
fn atomic(dir: &File, name: &str, data: &str, replace: bool) -> io::Result<()> {
    let tmp = stage(dir, data)?;
    let dest = tmp.path().with_file_name(name);
    if replace {
        tmp.persist(dest)?;
    } else {
        tmp.persist_noclobber(dest)?;
    }
    dir.sync_all()
}

fn revoke(dir: &File, pack: &Pack) -> io::Result<()> {
    match unlinkat(dir, pack.approval(), AtFlags::empty()) {
        Ok(()) => dir.sync_all(),
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn source(path: &Path) -> io::Result<String> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let parent = path.parent().ok_or_else(invalid)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(invalid)?;
    let source = File::from(rustix::fs::openat2(
        rustix::fs::CWD,
        parent,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
        rustix::fs::ResolveFlags::NO_SYMLINKS,
    )?);
    config::read(&source, name)
}
// The UI reviews the exact bounded bytes we will publish. The chooser's
// path can be replaced or disappear while the user is reading the dialog.
pub(super) struct Incoming {
    data: String,
    pack: Pack,
}

impl Incoming {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let data = source(path)?;
        let pack = parse(&data)?;
        Ok(Self { data, pack })
    }

    pub(super) fn pack(&self) -> &Pack {
        &self.pack
    }
}

pub(super) fn import(root: &Path, incoming: Incoming) -> io::Result<()> {
    let Incoming { data, pack: p } = incoming;
    let dir = config::folder(root, true, true)?;
    let _lock = Lock::acquire(&dir)?;
    scan(&dir, Purpose::Import)?;
    for name in [p.filename(), p.approval(), p.backup()] {
        if !matches!(
            rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(rustix::io::Errno::NOENT)
        ) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
    }
    atomic(&dir, &p.filename(), &data, false)
}

pub(super) enum Change {
    Enable,
    Disable,
    Remove,
    Update(Box<Incoming>),
    Restore,
}
pub(super) fn change(root: &Path, pack: &Pack, op: Change) -> io::Result<()> {
    let dir = config::folder(root, true, false)?;
    let _lock = Lock::acquire(&dir)?;
    if load(&dir, &pack.filename(), true)? != *pack {
        return Err(invalid());
    }
    // A reserved suffix alone does not establish ownership.
    match config::read(&dir, &pack.approval()) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Ok(d) if d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()) => (),
        _ => return Err(invalid()),
    }
    // A damaged rollback file must not prevent revoking a valid approval.
    if pack.previous == Previous::Invalid && !matches!(op, Change::Disable) {
        return Err(invalid());
    }
    match op {
        Change::Enable => atomic(&dir, &pack.approval(), &pack.digest, true),
        Change::Disable => revoke(&dir, pack),
        Change::Update(incoming) => {
            let Incoming {
                data: next,
                pack: candidate,
            } = *incoming;
            if candidate.id != pack.id {
                return Err(invalid());
            }
            if next == config::read(&dir, &pack.filename())? {
                return Err(invalid());
            }
            let staged = stage(&dir, &next)?;
            revoke(&dir, pack)?;
            // Exchange only after the replacement is fully synced. The old
            // version remains in the staging slot until rollback is published.
            let swap = |path: &Path| {
                rustix::fs::renameat_with(
                    &dir,
                    path,
                    &dir,
                    pack.filename(),
                    rustix::fs::RenameFlags::EXCHANGE,
                )
            };
            swap(staged.path())?;
            if let Err(e) = staged.persist(format!(
                "/proc/self/fd/{}/{}",
                dir.as_raw_fd(),
                pack.backup()
            )) {
                swap(e.file.path())?;
                return Err(e.error);
            }
            dir.sync_all()
        }
        Change::Restore => {
            if pack.previous().is_none() {
                return Err(invalid());
            }
            revoke(&dir, pack)?;
            rustix::fs::renameat_with(
                &dir,
                pack.backup(),
                &dir,
                pack.filename(),
                rustix::fs::RenameFlags::EXCHANGE,
            )?;
            dir.sync_all()
        }
        Change::Remove => {
            revoke(&dir, pack)?;
            if pack.previous().is_some() {
                unlinkat(&dir, pack.backup(), AtFlags::empty())?;
            }
            unlinkat(&dir, pack.filename(), AtFlags::empty())?;
            dir.sync_all()
        }
    }
}
