//! A duplicate or link stays in its source folder. Only the worker writes
//! files, using exactly the destination basenames reviewed in the dialog.
use std::fmt::Write;

use super::*;
use crate::jobs::{JobId, Jobs, Operation};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Duplicate,
    Link,
}

struct Item {
    output: OsString,
    identity: (u64, u64, i64, i64),
}

fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn propose(folder: &Path, name: &OsStr, kind: Kind) -> io::Result<(Item, bool)> {
    let meta = fs::symlink_metadata(folder.join(name))?;
    if !(meta.is_dir() || meta.is_file() || meta.is_symlink()) {
        return Err(io::Error::other("Unsupported item type"));
    }
    let (prefix, prep) = match kind {
        Kind::Duplicate => ("Copy", "of"),
        Kind::Link => ("Link", "to"),
    };
    // Injective prefixes keep distinct source names distinct even in a batch.
    // symlink_metadata treats a dangling link as an occupied destination.
    let mut number = 1;
    loop {
        let mut output = OsString::from(if number == 1 {
            format!("{prefix} {prep} ")
        } else {
            format!("{prefix} {number} {prep} ")
        });
        output.push(name);
        match fs::symlink_metadata(folder.join(&output)) {
            Ok(_) => number += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok((
                    Item {
                        output,
                        identity: identity(&meta),
                    },
                    meta.is_file(),
                ));
            }
            Err(e) => return Err(e),
        }
    }
}

pub(crate) struct Plan {
    folder: File,
    folder_path: PathBuf,
    kind: Kind,
    paths: Vec<PathBuf>,
    proposals: Vec<io::Result<Item>>,
    pub text: String,
    pub limited_undo: bool,
}

impl Plan {
    pub fn prepare(
        folder: &Path,
        paths: impl Iterator<Item = PathBuf>,
        kind: Kind,
    ) -> io::Result<Self> {
        let folder_path = folder.to_owned();
        let folder = directory(folder, 0)?;
        let base = pinned(&folder);
        let mut text = String::new();
        let mut has_non_file = false;
        let (paths, proposals): (Vec<_>, Vec<_>) = paths
            .map(|source| {
                let name = source.file_name().expect("selected child");
                let proposal = propose(&base, name, kind).map(|(item, regular)| {
                    has_non_file |= !regular;
                    item
                });
                // OsStr's debug representation escapes control and non-UTF-8 bytes
                // so that two visually identical names can still be distinguished.
                match &proposal {
                    Ok(item) => writeln!(text, "{name:?} → {:?}", item.output),
                    Err(error) => writeln!(text, "{name:?} — Cannot create: {error}"),
                }
                .unwrap();
                (source, proposal)
            })
            .unzip();
        Ok(Self {
            folder,
            folder_path,
            kind,
            limited_undo: matches!(kind, Kind::Duplicate)
                && (has_non_file || paths.len() > crate::undo::MAX_ITEMS),
            paths,
            proposals,
            text,
        })
    }

    pub fn submit(self, jobs: &Jobs) -> io::Result<JobId> {
        // Keep writes anchored to the reviewed folder. Undo needs the visible
        // path after the worker exits, never its temporary /proc/self/fd alias.
        let folder = Arc::new(self.folder);
        let batch = Batch {
            destination: OnceCell::from(Ok(folder.clone())),
            ..Batch::default()
        };
        let mut proposals = self.proposals.into_iter();
        let operation = match self.kind {
            Kind::Duplicate => Operation::Duplicate,
            Kind::Link => Operation::CreateLinks,
        };
        jobs.enqueue_with_history(
            operation,
            self.paths,
            move |path, cancel, progress, undo, journal| {
                let item = proposals.next().expect("one proposal per path")?;
                let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                let base = pinned(&folder);
                let source = base.join(name);
                let mut verify = |meta: &Metadata| {
                    if identity(meta) != item.identity {
                        return Err(io::Error::other("Source changed after preview"));
                    }
                    Ok(())
                };
                check(cancel)?;
                match self.kind {
                    Kind::Duplicate => batch.transfer_checked(
                        &source,
                        (&self.folder_path, &item.output),
                        cancel,
                        progress,
                        Request::TrackedCopy(&mut verify, journal, undo),
                    ),
                    // A relative link names the entry itself, including a broken
                    // symlink. symlink(2) never replaces an existing directory entry.
                    Kind::Link => {
                        verify(&fs::symlink_metadata(&source)?)?;
                        symlink(name, base.join(item.output))
                    }
                }
            },
        )
    }
}

#[test]
fn duplicate_review_warns_about_limited_history_before_submit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut files = Vec::new();
    for i in 0..=crate::undo::MAX_ITEMS {
        let path = root.join(i.to_string());
        fs::write(&path, b"").unwrap();
        files.push(path);
    }
    let warns = |paths: &[PathBuf], kind| {
        Plan::prepare(root, paths.iter().cloned(), kind)
            .unwrap()
            .limited_undo
    };
    assert!(!warns(&files[..crate::undo::MAX_ITEMS], Kind::Duplicate));
    assert!(warns(&files, Kind::Duplicate));
    let folder = root.join("folder");
    fs::create_dir(&folder).unwrap();
    assert!(warns(&[folder], Kind::Duplicate));
    let link = root.join("link");
    std::os::unix::fs::symlink("0", &link).unwrap();
    assert!(warns(std::slice::from_ref(&link), Kind::Duplicate));
    assert!(!warns(&[link], Kind::Link));
}
