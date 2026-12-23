//! Read both trees through directory descriptors. Only regular files missing
//! from an existing peer directory can turn into a copy request.
mod names;
mod pages;

use crate::{job_copy::CopyIdentity, jobs::Jobs, transfer::DestinationGuard, undo::MAX_ITEMS};
use gtk::{gio, prelude::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs::{self, File, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

// Combined across panes. The separate directory bound keeps the overlap
// detector small even when every entry is a shared empty directory.
const MAX_ENTRIES: usize = 2_000_000;
const MAX_DIRECTORY_PAIRS: usize = 100_000;
const MAX_LINES: usize = 500;
const MAX_DEPTH: usize = 48;

pub(super) struct Choice {
    pub label: String,
    pub bytes: u64,
    pub from: usize,
    source: PathBuf,
    version: CopyIdentity,
    destination: PathBuf,
    guard: DestinationGuard,
}

#[derive(Default)]
pub(super) struct Plan {
    pub choices: Vec<Choice>,
    pub total_choices: usize,
    pub total_bytes: u128,
    pub page: usize,
    pub report: String,
    roots: [PathBuf; 2],
    pages: pages::Pages,
    lines: usize,
    matching: usize,
    excluded: usize,
}

fn open(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

fn pinned(folder: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()))
}

struct Scan<'a> {
    entries: usize,
    visited: BTreeSet<(u64, u64)>,
    cancel: &'a gio::Cancellable,
    buffers: Option<[Vec<u8>; 2]>,
}

impl Plan {
    fn note(&mut self, path: &Path, description: &str) {
        if self.lines < MAX_LINES {
            let _ = writeln!(self.report, "{description}  {path:?}");
        }
        self.lines += 1;
    }

    fn walk(
        &mut self,
        scan: &mut Scan<'_>,
        dirs: [File; 2],
        relative: &Path,
        depth: usize,
    ) -> io::Result<()> {
        let mut names = names::Names::default();
        let mut guards = [None, None];
        for (index, dir) in dirs.iter().enumerate() {
            let meta = dir.metadata()?;
            if !scan.visited.insert((meta.dev(), meta.ino())) {
                return Err(io::Error::other(
                    "Folders overlap or contain a repeated mount.",
                ));
            }
            if scan.visited.len() > 2 * MAX_DIRECTORY_PAIRS {
                return Err(io::Error::other(
                    "More than 100,000 shared folders. Compare smaller folders.",
                ));
            }
            if let Ok(born) = meta.created()
                && crate::local_recovery::supported(dir)
            {
                guards[index] = Some((meta.dev(), meta.ino(), born));
            }
            for entry in fs::read_dir(pinned(dir))? {
                scan.cancel
                    .set_error_if_cancelled()
                    .map_err(io::Error::other)?;
                scan.entries += 1;
                if scan.entries > MAX_ENTRIES {
                    return Err(io::Error::other(
                        "More than 2,000,000 entries. Compare smaller folders.",
                    ));
                }
                names.insert(entry?.file_name())?;
            }
        }
        let [left, right] = dirs.each_ref().map(pinned);
        names.finish()?;
        while let Some(name) = names.next_name()? {
            scan.cancel
                .set_error_if_cancelled()
                .map_err(io::Error::other)?;
            let path = relative.join(&name);
            let a = left.join(&name);
            let b = right.join(&name);
            let status = match (fs::symlink_metadata(&a), fs::symlink_metadata(&b)) {
                (Ok(x), Ok(y)) if x.is_dir() && y.is_dir() && depth < MAX_DEPTH => {
                    match (open(&a), open(&b)) {
                        (Ok(x), Ok(y)) => {
                            self.walk(scan, [x, y], &path, depth + 1)?;
                            continue;
                        }
                        _ => "Unreadable folder",
                    }
                }
                (Ok(x), Ok(y)) if x.is_file() && y.is_file() => {
                    if x.len() != y.len() {
                        "Different sizes"
                    } else if let Some(buffers) = &mut scan.buffers {
                        match crate::duplicates::verify_pair(
                            [(a, &x), (b, &y)],
                            buffers,
                            scan.cancel,
                        ) {
                            Ok(true) => {
                                self.matching += 1;
                                continue;
                            }
                            Ok(false) => "Different contents",
                            Err(error) if scan.cancel.is_cancelled() => return Err(error),
                            Err(_) => "Unreadable or changed",
                        }
                    } else if (x.mtime(), x.mtime_nsec()) == (y.mtime(), y.mtime_nsec()) {
                        self.matching += 1;
                        continue;
                    } else {
                        "Different timestamps"
                    }
                }
                (Ok(x), Err(e)) if e.kind() == io::ErrorKind::NotFound => {
                    self.missing(&path, 0, &x, guards[1])?;
                    continue;
                }
                (Err(e), Ok(y)) if e.kind() == io::ErrorKind::NotFound => {
                    self.missing(&path, 1, &y, guards[0])?;
                    continue;
                }
                (Ok(_), Ok(_)) => "Type conflict, link, special file or depth limit",
                _ => "Unreadable or changed",
            };
            self.excluded += 1;
            self.note(&path, status);
        }
        Ok(())
    }

    fn missing(
        &mut self,
        path: &Path,
        from: usize,
        meta: &Metadata,
        guard: Option<pages::Folder>,
    ) -> io::Result<()> {
        if let Some(guard) = guard
            && meta.is_file()
        {
            self.pages
                .push(self.total_choices, path, from, meta, guard)?;
            self.total_choices += 1;
            self.total_bytes += u128::from(meta.len());
        } else {
            let side = ["Left", "Right"][from];
            self.excluded += 1;
            self.note(path, &format!("{side} only · excluded"));
        }
        Ok(())
    }

    pub fn show_page(&mut self, page: usize) -> io::Result<()> {
        if page >= self.total_choices.div_ceil(MAX_ITEMS) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let count = (self.total_choices - page * MAX_ITEMS).min(MAX_ITEMS);
        // Publish only complete pages. An I/O error must leave the existing
        // labels and the choices they authorize together.
        self.choices = self.pages.read(page, count, &self.roots)?;
        self.page = page;
        Ok(())
    }

    pub fn scan(roots: [PathBuf; 2], verify: bool, cancel: &gio::Cancellable) -> io::Result<Self> {
        // Preserve the paths displayed to the user for the worker's identity
        // checks. A retargeted pane must not authorize writes to its old path.
        let canonical = [roots[0].canonicalize()?, roots[1].canonicalize()?];
        if canonical[0].starts_with(&canonical[1]) || canonical[1].starts_with(&canonical[0]) {
            return Err(io::Error::other(
                "Choose two distinct folders that do not overlap.",
            ));
        }
        let dirs = [open(&canonical[0])?, open(&canonical[1])?];
        let mut plan = Self {
            roots,
            ..Self::default()
        };
        let mut scan = Scan {
            entries: 0,
            visited: BTreeSet::new(),
            cancel,
            buffers: verify.then(|| [vec![0; 65536], vec![0; 65536]]),
        };
        plan.walk(&mut scan, dirs, Path::new(""), 0)?;
        cancel.set_error_if_cancelled().map_err(io::Error::other)?;
        if plan.total_choices > 0 {
            plan.show_page(0)?;
        }
        let kind = if verify {
            "byte matches"
        } else {
            "size and time matches (contents unchecked)"
        };
        let suffix = if plan.lines > MAX_LINES {
            " · showing first 500 exclusions"
        } else {
            ""
        };
        plan.report.insert_str(
            0,
            &format!(
                "{} {kind} · {} excluded{suffix}\n",
                plan.matching, plan.excluded
            ),
        );
        Ok(plan)
    }

    pub fn submit(self, jobs: &Jobs, selected: impl IntoIterator<Item = bool>) -> io::Result<()> {
        let mut groups = BTreeMap::new();
        let mut selected = selected.into_iter();
        for choice in self.choices {
            if selected.next().ok_or(io::ErrorKind::InvalidInput)? {
                let group = groups
                    .entry(choice.destination)
                    .or_insert_with(|| (choice.guard, Vec::new()));
                group.1.push((choice.source, choice.version));
            }
        }
        if selected.next().is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for (folder, (guard, items)) in groups {
            jobs.copy_reviewed(folder, guard, items)?;
        }
        Ok(())
    }
}
