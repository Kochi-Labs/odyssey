//! Capture choices before they enter the operations queue. The absolute name
//! alone is insufficient when an archive is replaced while the user browses.
use super::*;
use std::{fs, os::unix::fs::MetadataExt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Version {
    device: u64,
    inode: u64,
    len: u64,
    changed: (i64, i64),
    regular: bool,
    single_writable: bool,
    volumes: Option<u64>,
}
impl Version {
    // A .7z.001 selected *for compression* is just one ordinary file. Only
    // opening the split archive should inspect its neighbouring volumes.
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        Self::from_metadata(&fs::symlink_metadata(path)?, None)
    }

    pub(super) fn archive(path: &Path) -> io::Result<Self> {
        let mut version = Self::read(path)?;
        if !version.regular {
            return Err(io::Error::other("Select regular archive files."));
        }
        version.volumes = super::seven::snapshot(path)?;
        Ok(version)
    }

    pub(super) fn can_replace(self) -> bool {
        self.single_writable && self.volumes.is_none()
    }

    fn from_metadata(m: &fs::Metadata, volumes: Option<u64>) -> io::Result<Self> {
        if !m.is_file() && !m.is_dir() {
            return Err(io::Error::other(
                "Only regular files and folders are supported",
            ));
        }
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
            len: m.len(),
            changed: (m.ctime(), m.ctime_nsec()),
            regular: m.is_file(),
            single_writable: m.is_file() && m.nlink() == 1 && !m.permissions().readonly(),
            volumes,
        })
    }
    pub(super) fn check(self, path: &Path) -> io::Result<()> {
        self.check_open(path, &fs::symlink_metadata(path)?)
    }
    pub(super) fn check_open(self, path: &Path, m: &fs::Metadata) -> io::Result<()> {
        let volumes = if self.volumes.is_some() {
            super::seven::snapshot(path)?
        } else {
            None
        };
        if self != Self::from_metadata(m, volumes)? {
            return Err(io::Error::other(
                "The selected item changed. Open it again before continuing.",
            ));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Destination {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Destination {
    pub(super) fn new(path: PathBuf) -> io::Result<Self> {
        let (parent, name) = destination(&path)?;
        match fs::symlink_metadata(crate::job_copy::fd_path(&parent).join(name)) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Destination already exists. Choose a new name.",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let m = parent.metadata()?;
        Ok(Self {
            path,
            device: m.dev(),
            inode: m.ino(),
        })
    }

    pub(super) fn pinned(&self) -> io::Result<(File, PathBuf)> {
        let (parent, name) = destination(&self.path)?;
        let m = parent.metadata()?;
        if (self.device, self.inode) != (m.dev(), m.ino()) {
            return Err(io::Error::other(
                "The destination changed. Select it again.",
            ));
        }
        let target = crate::job_copy::fd_path(&parent).join(name);
        if target.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination already exists. Choose another name or folder.",
            ));
        }
        Ok((parent, target))
    }
}

pub(super) async fn prepare(
    jobs: &Jobs,
    paths: crate::directory::SelectedPaths,
    output: PathBuf,
    extracting: bool,
    level: create::Level,
) -> io::Result<()> {
    let requests = gio::spawn_blocking(move || -> io::Result<_> {
        if extracting {
            paths
                .map(|source| {
                    let target = output.join(folder_name(&source)?);
                    let version = Version::archive(&source)?;
                    Ok((Destination::new(target)?, vec![(source, version)]))
                })
                .collect::<io::Result<Vec<_>>>()
        } else {
            let sources = paths
                .map(|source| Version::read(&source).map(|version| (source, version)))
                .collect::<io::Result<Vec<_>>>()?;
            Ok(vec![(Destination::new(archive_name(output)?)?, sources)])
        }
    })
    .await
    .map_err(|_| io::Error::other("Could not inspect archive selection"))??;
    // Refuse conflicting batch targets before any job is queued.
    let mut outputs = std::collections::HashSet::new();
    for (target, _) in &requests {
        if !outputs.insert(&target.path) {
            return Err(io::Error::other(
                "Several archives would create the same folder. Extract them separately.",
            ));
        }
    }
    for (target, sources) in requests {
        let output = target.path.clone();
        let op = if extracting {
            Operation::Extract(output.clone().into())
        } else {
            Operation::Compress(output.clone().into())
        };
        let retryable = sources.iter().all(|(_, stamp)| stamp.regular);
        let execute = move |_: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)| {
            let mut t = Transfer {
                creation: (!extracting).then_some(create::Settings {
                    sources: &sources,
                    level,
                }),
                reviewed: if extracting { Some(sources[0].1) } else { None },
                cancel,
                progress,
                buffer: Vec::new(),
            };
            for (source, stamp) in &sources {
                t.checkpoint()?;
                stamp.check(source)?;
            }
            let (_parent, out) = target.pinned()?;
            if extracting {
                extract(&sources[0].0, &out, &mut t)
            } else {
                compress(sources.iter().map(|(path, _)| path.clone()), &out, &mut t)
            }
        };
        if retryable {
            jobs.enqueue_archive(op, [output], execute)?;
        } else {
            jobs.enqueue_operation(op, [output], execute)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queued_replacement_and_retarget_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("archive.zip");
        fs::write(&source, b"one").unwrap();
        let before = Version::read(&source).unwrap();
        fs::rename(&source, tmp.path().join("old")).unwrap();
        fs::write(&source, b"two").unwrap();
        assert!(before.check(&source).is_err());
        let folder = tmp.path().join("chosen");
        fs::create_dir(&folder).unwrap();
        let output = Destination::new(folder.join("out")).unwrap();
        fs::rename(&folder, tmp.path().join("moved")).unwrap();
        fs::create_dir(&folder).unwrap();
        assert!(output.pinned().is_err());
    }
}
