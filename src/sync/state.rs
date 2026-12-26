//! Private, atomically replaced per-pair history. Raw Linux names round-trip.
//! Never infer a deletion from a partial or unreadable state file.
use super::*;
use std::{
    fs,
    io::Write,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
};
const LIMIT: u64 = 96 * 1024 * 1024;
pub(super) fn state_dir() -> Result<PathBuf> {
    let dir = state_root().join("odyssey/sync");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("A private sync state folder is required."));
    }
    Ok(dir)
}

#[derive(Clone, PartialEq)]
pub(super) struct Saved {
    pub content: String,
    pub stamps: [String; 2],
}
pub(super) struct History {
    pub items: BTreeMap<PathBuf, Saved>,
    pub exists: bool,
    path: PathBuf,
    reverse: bool,
    checksum: String,
}
fn invalid() -> io::Error {
    io::Error::other("Invalid sync history. Review the saved pair.")
}
impl History {
    pub fn recent(&self) -> recent::Recent {
        recent::Recent::load(&self.path, self.reverse).unwrap_or_default()
    }
    pub fn save_recent(&self, log: &recent::Recent) -> Result<()> {
        log.save(&self.path, self.reverse)
    }
    pub fn load(dir: &Path, uris: &[String; 2]) -> Result<(Self, File)> {
        let name = key(uris);
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(format!("{name}.lock")))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("This pair is already being synchronized."))?;
        let path = dir.join(format!("{name}.baseline"));
        let reverse = uris[0] > uris[1];
        let mut history = Self {
            items: BTreeMap::new(),
            exists: false,
            path,
            reverse,
            checksum: String::new(),
        };
        match fs::symlink_metadata(&history.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((history, lock)),
            Err(e) => return Err(e),
            Ok(m) if !m.is_file() || m.len() > LIMIT => return Err(invalid()),
            _ => (),
        }
        let data = fs::read_to_string(&history.path)?;
        let (digest, body) = data.split_once('\n').ok_or_else(invalid)?;
        if hash(body.as_bytes()) != digest || body.lines().next() != Some(&name) {
            return Err(invalid());
        }
        for line in body.lines().skip(1) {
            let mut fields = line.split('\t');
            let mut next = || fields.next().ok_or_else(invalid);
            let bytes = glib::base64_decode(next()?);
            let path = Path::new(std::ffi::OsStr::from_bytes(&bytes)).to_owned();
            let content = next()?.to_string();
            let mut stamps = [next()?.to_string(), next()?.to_string()];
            if reverse {
                stamps.reverse()
            }
            if fields.next().is_some()
                || path.is_absolute()
                || path
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
                || history
                    .items
                    .insert(path, Saved { content, stamps })
                    .is_some()
            {
                return Err(invalid());
            }
        }
        if !history.items.contains_key(Path::new("")) {
            return Err(invalid());
        }
        history.exists = true;
        history.checksum = digest.into();
        Ok((history, lock))
    }

    pub fn pending(&self) -> PathBuf {
        self.path.with_extension("pending")
    }
    pub fn interrupted(&self) -> Result<bool> {
        // A dangling symlink must never look like an absent stop marker.
        match fs::symlink_metadata(self.pending()) {
            Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    pub fn begin(&self) -> Result<()> {
        let dir = self.path.parent().unwrap();
        tempfile::NamedTempFile::new_in(dir)?.persist(self.pending())?;
        File::open(dir)?.sync_all()
    }
    pub fn finish(&self) -> Result<()> {
        fs::remove_file(self.pending())?;
        File::open(self.path.parent().unwrap())?.sync_all()
    }
    pub fn save(&self, trees: &[Tree; 2]) -> Result<()> {
        let dir = self.path.parent().unwrap();
        let mut body = format!("{}\n", self.path.file_stem().unwrap().to_string_lossy());
        let paths = trees.iter().flat_map(|t| t.keys()).collect::<BTreeSet<_>>();
        for path in paths {
            let [a, b] = trees.each_ref().map(|t| t.get(path));
            let (content, mut stamps) = match (a, b) {
                (Some(x), Some(y)) if x.content == y.content && x.content != "!" => {
                    (&x.content, [&x.stamp, &y.stamp])
                }
                _ => match self.items.get(path) {
                    Some(old) => (&old.content, old.stamps.each_ref()),
                    None => continue,
                },
            };
            if self.reverse {
                stamps.reverse()
            }
            body.push_str(&format!(
                "{}\t{content}\t{}\t{}\n",
                glib::base64_encode(path.as_os_str().as_bytes()),
                stamps[0],
                stamps[1]
            ));
            if body.len() as u64 + 65 > LIMIT {
                return Err(io::Error::other("Pair too large. Select smaller folders."));
            }
        }
        let digest = hash(body.as_bytes());
        if digest == self.checksum {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(tmp, "{digest}")?;
        tmp.write_all(body.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        File::open(dir)?.sync_all()
    }
}
