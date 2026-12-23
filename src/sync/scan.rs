use super::*;
use std::os::unix::fs::MetadataExt;

const ATTRS: &str = "standard::name,standard::type,standard::is-symlink,standard::size,id::file,id::filesystem,time::modified,time::modified-usec,etag::value,unix::is-mountpoint";
pub(super) const FLAGS: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
pub(super) fn changed() -> io::Error {
    io::Error::other("A folder or file changed. Review the folders again.")
}

pub(super) fn lookup(file: &gio::File, c: &gio::Cancellable) -> Result<Option<gio::FileInfo>> {
    match file.query_info(ATTRS, FLAGS, Some(c)) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.matches(gio::IOErrorEnum::NotFound) => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

pub(super) fn info(file: &gio::File, c: &gio::Cancellable) -> Result<gio::FileInfo> {
    lookup(file, c)?.ok_or_else(changed)
}
fn kind(m: &gio::FileInfo) -> &'static str {
    if m.boolean("standard::is-symlink") {
        return "!";
    }
    match m.file_type() {
        gio::FileType::Regular => "",
        gio::FileType::Directory => "D",
        _ => "!",
    }
}
pub(super) fn identity(file: &gio::File, m: &gio::FileInfo) -> Result<(String, String)> {
    if file.is_native() {
        let meta = std::fs::symlink_metadata(file.path().ok_or_else(changed)?)?;
        if meta.is_symlink()
            || meta.is_dir() != (kind(m) == "D")
            || meta.is_file() != kind(m).is_empty()
        {
            return Err(changed());
        }
        let id =
            hash(format!("{}:{}:{:?}", meta.dev(), meta.ino(), meta.created().ok()).as_bytes());
        let version = hash(
            format!(
                "{id}:{}:{}:{}:{}:{}",
                meta.ctime(),
                meta.ctime_nsec(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.len()
            )
            .as_bytes(),
        );
        Ok((id, version))
    } else {
        let id = m
            .attribute_string("id::file")
            .map(|id| hash(format!("{:?}:{id}", m.attribute_string("id::filesystem")).as_bytes()))
            .unwrap_or_default();
        let version = crate::network::revision(m).unwrap_or_default();
        Ok((id, version))
    }
}
pub(super) fn digest(file: &gio::File, c: &gio::Cancellable) -> Result<String> {
    let stream = file.read(Some(c)).map_err(io::Error::other)?;
    let mut sum = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
    let mut buffer = [0; 65536];
    loop {
        let n = stream
            .read(&mut buffer[..], Some(c))
            .map_err(io::Error::other)?;
        if n == 0 {
            break;
        }
        sum.update(&buffer[..n]);
    }
    stream.close(Some(c)).map_err(io::Error::other)?;
    Ok(sum.string().unwrap())
}

// Do not mistake a nested bind mount for part of its parent, even if both
// use the same device number. A missing final component is checked separately.
pub(super) fn boundary(root: &gio::File, path: &Path) -> Result<()> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    if root.is_native() && !path.as_os_str().is_empty() {
        let base = File::open(root.path().ok_or_else(changed)?)?;
        openat2(
            &base,
            path,
            OFlags::PATH,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map_err(|e| io::Error::other(format!("Cannot cross a mount or link during sync: {e}")))?;
    }
    Ok(())
}
pub(super) fn entry(
    file: &gio::File,
    m: &gio::FileInfo,
    cache: Option<(&state::Saved, usize)>,
    c: &gio::Cancellable,
) -> Result<Entry> {
    let (id, stamp) = identity(file, m)?;
    let mut content = kind(m).to_string();
    if content.is_empty() {
        if let Some((item, side)) = cache
            && file.is_native()
            && item.stamps[side] == stamp
            && item.content.len() == 64
        {
            content.clone_from(&item.content);
        } else {
            content = digest(file, c)?;
            if identity(file, &info(file, c)?)?.1 != stamp {
                return Err(changed());
            }
        }
    }
    Ok(Entry { content, id, stamp })
}

pub(super) fn tree(
    root: &gio::File,
    history: &History,
    side: usize,
    c: &gio::Cancellable,
) -> Result<Tree> {
    let mut tree = Tree::new();
    let mut dirs = vec![PathBuf::new()];
    let private = [
        state_root().join("odyssey"),
        glib::user_data_dir().join("Trash"),
    ];
    while let Some(path) = dirs.pop() {
        c.set_error_if_cancelled().map_err(io::Error::other)?;
        let folder = if path.as_os_str().is_empty() {
            root.clone()
        } else {
            root.resolve_relative_path(&path)
        };
        let meta = info(&folder, c)?;
        if kind(&meta) != "D" {
            return Err(changed());
        }
        let mut record = entry(&folder, &meta, None, c)?;
        let before = (record.id.clone(), record.stamp.clone());
        if path.as_os_str().is_empty() {
            if folder.is_native()
                && folder
                    .path()
                    .is_some_and(|p| private.iter().any(|dir| p.starts_with(dir)))
            {
                return Err(io::Error::other(
                    "Choose a folder outside Odyssey’s private state.",
                ));
            }
            // A detached volume may reveal an empty directory at the same path.
            record.stamp = record.id.clone();
            if let Some(old) = history.items.get(&path)
                && old.stamps[side] != record.stamp
            {
                return Err(io::Error::other(
                    "The original folder is unavailable or has been replaced. Reconnect it before syncing.",
                ));
            }
        } else if tree.get(&path) != Some(&record) {
            return Err(changed());
        }
        tree.insert(path.clone(), record);
        let list = folder
            .enumerate_children(ATTRS, FLAGS, Some(c))
            .map_err(io::Error::other)?;
        while let Some(m) = list.next_file(Some(c)).map_err(io::Error::other)? {
            let name = m.name();
            if name.file_name() != Some(name.as_os_str())
                || name.as_os_str().as_encoded_bytes().contains(&b'/')
            {
                return Err(changed());
            }
            let rel = path.join(&name);
            if tree.len() >= 100_000
                || rel.components().count() > 64
                || rel.as_os_str().len() > 4096
            {
                return Err(io::Error::other(
                    "Sync supports 99,999 items per side and 64 levels. Choose smaller folders.",
                ));
            }
            let f = folder.child(&name);
            if !f.parent().is_some_and(|p| p.equal(&folder))
                || !f.equal(&root.resolve_relative_path(&rel))
            {
                return Err(changed());
            }
            let reserved = name.as_os_str().as_encoded_bytes();
            let record = if kind(&m) == "!"
                || reserved.starts_with(b".odyssey-")
                || reserved.starts_with(b".Trash")
                || f.is_native() && f.path().is_some_and(|p| private.contains(&p))
            {
                Entry {
                    content: "!".into(),
                    stamp: String::new(),
                    id: String::new(),
                }
            } else {
                if m.boolean("unix::is-mountpoint") {
                    return Err(io::Error::other(
                        "Nested mount found. Select a smaller folder.",
                    ));
                }
                boundary(root, &rel)?;
                if kind(&m) == "D" {
                    dirs.push(rel.clone())
                }
                entry(&f, &m, history.items.get(&rel).map(|v| (v, side)), c)?
            };
            if tree.insert(rel, record).is_some() {
                return Err(changed());
            }
        }
        // GIO enumeration errors and a moving directory invalidate the pass.
        if identity(&folder, &info(&folder, c)?)? != before {
            return Err(changed());
        }
    }
    Ok(tree)
}
