//! Reconcile a batch against the current filesystem. Monitor event order alone
//! cannot distinguish a rename followed by a replacement at the original path.
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*};

use crate::scan::{Entry, EntryBatch, hidden_names};

#[derive(Default)]
pub(super) struct Changes {
    pub names: HashSet<PathBuf>,
    pub rescan: bool,
}

impl Changes {
    pub fn record(
        &mut self,
        folder: &gio::File,
        file: &gio::File,
        other: Option<&gio::File>,
        event: gio::FileMonitorEvent,
    ) {
        use gio::FileMonitorEvent::*;
        let mut record_child = |child: &gio::File| {
            if !child.parent().is_some_and(|parent| parent.equal(folder)) {
                return false;
            }
            let Some(name) = child.basename() else {
                return false;
            };
            let ordinary = name != Path::new(".hidden");
            self.names.insert(name);
            ordinary
        };
        let local = record_child(file);
        let known = match event {
            Created | Deleted | MovedIn | MovedOut => true,
            Renamed | Moved => other.is_some_and(record_child),
            _ => false,
        };
        self.rescan |= !folder.is_native() || !local || !known;
    }

    pub fn pending(&self) -> bool {
        self.rescan || !self.names.is_empty()
    }
}

pub(super) fn linked_manifest(folder: &Path) -> bool {
    fs::symlink_metadata(folder.join(".hidden"))
        .is_ok_and(|meta| meta.is_symlink() || (meta.is_file() && meta.nlink() > 1))
}

// Simple links to another directory entry keep their row objects on unrelated
// edits. For multi-hop or nonlocal targets the event may affect resolution.
pub(super) fn link_target_changed(folder: &Path, link: &Path, names: &HashSet<PathBuf>) -> bool {
    let Ok(target) = fs::read_link(folder.join(link)) else {
        return true;
    };
    let target = target.strip_prefix(folder).unwrap_or(&target);
    if target
        .file_name()
        .is_none_or(|name| Path::new(name) != target)
    {
        return true;
    }
    names.contains(target)
        || fs::symlink_metadata(folder.join(target)).is_ok_and(|m| m.is_symlink())
}

pub(super) fn reconcile(
    folder: &gio::File,
    path: &Path,
    previous: &[Entry],
    names: &HashSet<PathBuf>,
    cancel: &gio::Cancellable,
) -> Result<Vec<Entry>, glib::Error> {
    let hidden = hidden_names(path, cancel)?;
    let mut updates = EntryBatch::default();
    for name in names {
        cancel.set_error_if_cancelled()?;
        match folder.child(name).query_info(
            "standard::name,standard::display-name,standard::type,standard::is-symlink",
            gio::FileQueryInfoFlags::NONE,
            Some(cancel),
        ) {
            Ok(info) => {
                info.set_is_hidden(
                    name.as_os_str().as_encoded_bytes().starts_with(b".")
                        || hidden.contains(name.as_os_str()),
                );
                updates.push(Entry::from_info(&info));
            }
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    let mut updates = updates.finish();
    updates.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut updates = updates.into_iter().peekable();
    let mut next = Vec::with_capacity(previous.len() + updates.len());
    for (i, entry) in previous.iter().enumerate() {
        if i % 256 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        if names.contains(entry.name()) {
            continue;
        }
        while updates
            .peek()
            .is_some_and(|new| new.sort_key() < entry.sort_key())
        {
            next.push(updates.next().unwrap());
        }
        next.push(entry.clone());
    }
    next.extend(updates);
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_rename_collects_both_names_and_manifest_requires_rescan() {
        let folder = gio::File::for_path("/tmp/odyssey-classifier");
        let mut changes = Changes::default();
        changes.record(
            &folder,
            &folder.child("before"),
            Some(&folder.child("after")),
            gio::FileMonitorEvent::Renamed,
        );
        assert!(!changes.rescan);
        assert_eq!(
            changes.names,
            HashSet::from(["before".into(), "after".into()])
        );
        changes.record(
            &folder,
            &folder.child(".hidden"),
            None,
            gio::FileMonitorEvent::Changed,
        );
        assert!(changes.rescan);
    }
}
