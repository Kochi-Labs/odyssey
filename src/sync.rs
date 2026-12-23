//! On-demand, three-way synchronization. Only equal, verified items become
//! a baseline. An absent entry in an incomplete scan is never a deletion.
mod apply;
mod recent;
mod scan;
pub(crate) mod service;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod webdav_tests;

use gtk::{gio, glib, prelude::*};
use state::{History, state_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Result},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mode {
    Safe,
    Automatic,
    Mirror,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Action {
    Copy(usize),  // from this pane
    Trash(usize), // on this pane
    Conflict,
    Skip,
    Blocked,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    // "D" = directory, "!" = protected, otherwise a digest of the contents.
    content: String,
    stamp: String,
    id: String,
}
type Tree = BTreeMap<PathBuf, Entry>;
pub(crate) struct Change {
    pub path: PathBuf,
    pub action: Action,
    pub present: [bool; 2],
    // Captured before the preview changes the selected action. A skipped
    // ordinary two-sided conflict already stays skipped on the next scan.
    would_replay: bool,
}
pub(crate) fn cancellation(error: &io::Error) -> bool {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<glib::Error>())
        .is_some_and(|e| e.matches(gio::IOErrorEnum::Cancelled))
}
impl Change {
    fn with_path(&self, error: io::Error) -> io::Error {
        // Preserve the GIO error type so the UI can distinguish an expected
        // cancellation from an unrelated failure racing with the Stop button.
        if cancellation(&error) {
            error
        } else {
            io::Error::other(format!("{:?}: {error}", self.path))
        }
    }
    pub fn possible_backup(&self) -> bool {
        self.action == Action::Blocked
            && self.path.file_name().is_some_and(|name| {
                let bytes = name.as_encoded_bytes();
                bytes.starts_with(b".odyssey-backup-") || bytes.starts_with(b".odyssey-sync-")
            })
    }
    pub fn prefer(&self, side: usize) -> Action {
        if self.present[side] {
            Action::Copy(side)
        } else {
            Action::Trash(1 - side)
        }
    }
}

pub(crate) struct Plan {
    pub changes: Vec<Change>,
    roots: [gio::File; 2],
    trees: [Tree; 2],
    history: History,
    _lock: File,
    pub interrupted: bool,
    pub recent: recent::Recent,
}
fn hash(bytes: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes)
        .unwrap()
        .into()
}
fn key(uris: &[String; 2]) -> String {
    let mut ids = uris.each_ref().map(String::as_str);
    ids.sort();
    hash(ids.join("\0").as_bytes())
}
fn valid_pair(uris: &[String; 2]) -> bool {
    uris[0] != uris[1]
        && uris.iter().all(|u| {
            u.len() <= 8192
                && !u.chars().any(char::is_control)
                && ((u.starts_with("file:///")
                    && !u.contains(['?', '#'])
                    && crate::file_manager::local_uri(u).is_some())
                    || crate::places::valid_remote_uri(u))
        })
}

fn decide(values: [Option<&str>; 2], old: Option<&str>, mode: Mode) -> Option<Action> {
    use Action::*;
    let [a, b] = values;
    if values.contains(&Some("!"))
        || (a.is_some() && b.is_some() && (a == Some("D")) != (b == Some("D")))
    {
        return Some(Blocked);
    }
    if a == b {
        return None;
    }
    if mode == Mode::Mirror {
        return Some(if a.is_some() { Copy(0) } else { Trash(1) });
    }
    for side in 0..2 {
        if values[1 - side] == old {
            return Some(if values[side].is_some() {
                Copy(side)
            } else {
                Trash(1 - side)
            });
        }
    }
    Some(Conflict)
}

impl Plan {
    pub fn can_enable(&self) -> bool {
        !self.interrupted && self.trees.iter().all(|t| !t[Path::new("")].id.is_empty())
    }
    pub fn scan(uris: [String; 2], mode: Mode, cancel: &gio::Cancellable) -> Result<Self> {
        let plan = Self::at(uris.clone(), mode, cancel, &state_dir()?)?;
        if mode != Mode::Automatic && service::enabled(&uris) {
            return Err(io::Error::other(
                "Stop this pair’s background sync before starting another review.",
            ));
        }
        Ok(plan)
    }
    fn at(uris: [String; 2], mode: Mode, cancel: &gio::Cancellable, dir: &Path) -> Result<Self> {
        if !valid_pair(&uris) {
            return Err(io::Error::other(
                "Choose two different local or connected folders.",
            ));
        }
        let roots = uris.each_ref().map(|s| gio::File::for_uri(s));
        if roots[0].equal(&roots[1])
            || roots[0].has_prefix(&roots[1])
            || roots[1].has_prefix(&roots[0])
        {
            return Err(io::Error::other(
                "Synchronization folders must not overlap.",
            ));
        }
        let (history, lock) = History::load(dir, &uris)?;
        // A worker retrying an interrupted pair should not walk or hash either
        // folder, especially if one side is a disconnected network share.
        let interrupted = history.interrupted()?;
        if mode == Mode::Automatic && (!history.exists || interrupted) {
            return Err(io::Error::other(
                "Review this pair again before automatic sync.",
            ));
        }
        let trees = [
            scan::tree(&roots[0], &history, 0, cancel)?,
            scan::tree(&roots[1], &history, 1, cancel)?,
        ];
        if mode == Mode::Automatic && trees.iter().any(|t| t[Path::new("")].id.is_empty()) {
            return Err(io::Error::other(
                "Automatic sync requires a reviewed pair with stable folder identities.",
            ));
        }
        let mut seen = BTreeSet::new();
        for entry in trees
            .iter()
            .flat_map(|t| t.values())
            .filter(|e| e.content == "D")
        {
            if !entry.id.is_empty() && !seen.insert(&entry.id) {
                return Err(io::Error::other(
                    "Repeated folder, mount or overlapping roots.",
                ));
            }
        }
        let mut changes = Vec::new();
        let paths = trees.iter().flat_map(|t| t.keys()).collect::<BTreeSet<_>>();
        for path in paths {
            if path.as_os_str().is_empty() {
                continue;
            }
            let values = trees
                .each_ref()
                .map(|t| t.get(path).map(|e| e.content.as_str()));
            let old = history.items.get(path).map(|e| e.content.as_str());
            if let Some(mut action) = decide(values, old, mode) {
                // An edited or new child vetoes automatic removal of its
                // parents. Only empty directories can ever enter Trash.
                if values.contains(&Some("D")) && old.is_some() && old != Some("D") {
                    action = Action::Blocked;
                }
                changes.push(Change {
                    path: path.clone(),
                    action,
                    present: values.map(|v| v.is_some()),
                    would_replay: interrupted
                        && matches!(
                            decide(values, old, Mode::Automatic),
                            Some(Action::Trash(_) | Action::Copy(_))
                        ),
                });
            }
        }
        // A deleted directory with a new or edited descendant is a
        // conflict as a whole. Never delete its unchanged siblings on autopilot.
        let mut protected = BTreeSet::new();
        let mut removed = BTreeSet::new();
        let mut conflicts = BTreeSet::new();
        for item in &changes {
            if item.action == Action::Blocked {
                protected.insert(item.path.clone());
            }
            if matches!(item.action, Action::Trash(_))
                && trees
                    .iter()
                    .any(|t| t.get(&item.path).is_some_and(|v| v.content == "D"))
            {
                removed.insert(item.path.clone());
            } else if !matches!(item.action, Action::Trash(_)) {
                for p in item.path.ancestors().skip(1) {
                    if removed.contains(p) {
                        conflicts.insert(p.to_owned());
                    }
                }
            }
        }
        for item in &mut changes {
            if item.path.ancestors().any(|p| protected.contains(p)) {
                item.action = Action::Blocked
            } else if item.path.ancestors().any(|p| conflicts.contains(p))
                || (interrupted
                    && (matches!(item.action, Action::Trash(_))
                        || (item.present == [true, true]
                            && matches!(item.action, Action::Copy(_)))))
            {
                item.action = Action::Conflict;
            }
        }
        // Put protected staging paths on the first page during recovery.
        if interrupted {
            changes.sort_by_key(|change| !change.possible_backup());
        }
        Ok(Self {
            recent: history.recent(),
            roots,
            trees,
            changes,
            history,
            _lock: lock,
            interrupted,
        })
    }
}

fn automatic(uris: [String; 2], cancel: &gio::Cancellable) -> Result<usize> {
    let plan = Plan::scan(uris, Mode::Automatic, cancel)?;
    let pending = plan
        .changes
        .iter()
        .any(|x| matches!(x.action, Action::Conflict | Action::Blocked));
    let count = plan.apply(cancel)?;
    if pending {
        Err(io::Error::other(
            "Some items need review in Synchronize Folders.",
        ))
    } else {
        Ok(count)
    }
}

fn state_root() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"))
}
