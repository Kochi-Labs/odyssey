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

fn propose(folder: &Path, name: &OsStr, kind: Kind) -> io::Result<Item> {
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
                return Ok(Item {
                    output,
                    identity: identity(&meta),
                });
            }
            Err(e) => return Err(e),
        }
    }
}

pub(crate) struct Plan {
    folder: File,
    kind: Kind,
    paths: Vec<PathBuf>,
    proposals: Vec<io::Result<Item>>,
    pub text: String,
}

impl Plan {
    pub fn prepare(
        folder: &Path,
        paths: impl Iterator<Item = PathBuf>,
        kind: Kind,
    ) -> io::Result<Self> {
        let folder = directory(folder, 0)?;
        let base = pinned(&folder);
        let mut text = String::new();
        let (paths, proposals) = paths
            .map(|source| {
                let name = source.file_name().expect("selected child");
                let proposal = propose(&base, name, kind);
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
            kind,
            paths,
            proposals,
            text,
        })
    }

    pub fn submit(self, jobs: &Jobs) -> io::Result<JobId> {
        let batch = Batch::default();
        let mut proposals = self.proposals.into_iter();
        let operation = match self.kind {
            Kind::Duplicate => Operation::Duplicate,
            Kind::Link => Operation::CreateLinks,
        };
        jobs.enqueue_operation(operation, self.paths, move |path, cancel, progress| {
            let item = proposals.next().expect("one proposal per path")?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            let base = pinned(&self.folder);
            let source = base.join(name);
            if identity(&fs::symlink_metadata(&source)?) != item.identity {
                return Err(io::Error::other("Source changed after preview"));
            }
            check(cancel)?;
            match self.kind {
                Kind::Duplicate => batch.transfer_checked(
                    &source,
                    (&base, &item.output),
                    cancel,
                    progress,
                    Request::Copy(None),
                ),
                // A relative link names the entry itself, including a broken
                // symlink. symlink(2) never replaces an existing directory entry.
                Kind::Link => symlink(name, base.join(item.output)),
            }
        })
    }
}
