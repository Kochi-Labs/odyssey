//! Reconcile a batch against the current filesystem. Monitor event order alone
//! cannot distinguish a rename followed by a replacement at the original path.
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*};

use crate::scan::{
    Entry, EntryBatch, SortKey, SortValues, TRASH_ATTRIBUTES, hidden_names, merge_sorted,
};

use super::Snapshot;

#[derive(Clone)]
pub(crate) enum NameEdit {
    Discard(PathBuf),
    Rename(PathBuf, PathBuf),
}

#[derive(Clone, Default)]
pub(super) struct Changes {
    pub edits: Vec<NameEdit>,
    pub names: HashSet<PathBuf>,
    pub rescan: bool,
    pub remote_change: Option<std::time::Instant>,
    // Only metadata-based sorting or grouping needs this native journal.
    written: HashSet<PathBuf>,
    detached: HashSet<PathBuf>,
}

impl Changes {
    pub fn record(
        &mut self,
        folder: &gio::File,
        file: &gio::File,
        other: Option<&gio::File>,
        event: gio::FileMonitorEvent,
        key: SortKey,
    ) {
        use gio::FileMonitorEvent::*;
        let trash = folder.has_uri_scheme("trash");
        // GVfs emits a root count change alongside the affected child event.
        if trash && event == AttributeChanged && file.equal(folder) {
            return;
        }
        let mut record_child = |child: &gio::File| {
            let name = child
                .basename()
                .filter(|_| child.parent().is_some_and(|parent| parent.equal(folder)))?;
            if !trash && name == Path::new(".hidden") {
                self.rescan = true;
            }
            self.names.insert(name.clone());
            Some(name)
        };
        let from = record_child(file);
        let to = if matches!(event, Renamed | Moved) {
            other.and_then(record_child)
        } else {
            None
        };
        if key != SortKey::Name
            && folder.is_native()
            && let Some(name) = from.as_ref()
        {
            match event {
                Changed | ChangesDoneHint | AttributeChanged => {
                    self.written.insert(name.clone());
                }
                Deleted | MovedOut | MovedIn | Moved | Renamed => {
                    self.detached.insert(name.clone());
                    self.detached.extend(to.iter().cloned());
                }
                _ => {}
            }
        }
        match (event, from, to) {
            (Renamed | Moved, Some(from), Some(to)) => self.edits.push(NameEdit::Rename(from, to)),
            (Created | Deleted | MovedIn | MovedOut, Some(name), _) => {
                self.edits.push(NameEdit::Discard(name));
            }
            (Renamed | Moved, Some(from), None) => {
                self.edits.push(NameEdit::Discard(from));
                self.rescan = true;
            }
            (Changed | ChangesDoneHint | AttributeChanged, Some(_), _) => {}
            _ => self.rescan = true,
        }
        self.rescan |= !trash && !folder.is_native();
    }

    pub fn append(&mut self, mut newer: Self) {
        self.edits.append(&mut newer.edits);
        self.names.extend(newer.names);
        self.rescan |= newer.rescan;
        self.remote_change = newer.remote_change.or(self.remote_change);
        self.written.extend(newer.written);
        self.detached.extend(newer.detached);
    }

    pub fn carry_alias_changes(&mut self, prior: &Self) {
        // The filesystem read can see a replacement before its monitor event
        // is published. Preserve just the overlaps for the queued scan.
        self.written
            .extend(self.detached.intersection(&prior.written).cloned());
        self.detached
            .extend(self.written.intersection(&prior.detached).cloned());
    }

    pub fn has_detached_writes(&self) -> bool {
        !self.written.is_disjoint(&self.detached)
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

// A write made through one hard link changes the size and time shown on its
// aliases. Keep unrelated visible rows and their already-loaded details.
pub(super) fn affected_hard_links(
    folder: &Path,
    names: &HashSet<PathBuf>,
    bound: HashSet<PathBuf>,
    changes: &Changes,
) -> Vec<PathBuf> {
    if changes
        .written
        .iter()
        .any(|name| !folder.join(name).try_exists().unwrap_or(false))
    {
        // The source vanished before its removal event arrived. Any bound
        // row may be another link to that inode and must reload its details.
        return bound.into_iter().collect();
    }
    let inode = |name: &Path| {
        fs::metadata(folder.join(name))
            .ok()
            .filter(|meta| meta.is_file() && meta.nlink() > 1)
            .map(|meta| (meta.dev(), meta.ino()))
    };
    let changed: HashSet<_> = names.iter().filter_map(|name| inode(name)).collect();
    bound
        .into_iter()
        .filter(|name| inode(name).is_some_and(|id| changed.contains(&id)))
        .collect()
}

pub(super) fn reconcile(
    folder: &gio::File,
    native_path: Option<&Path>,
    previous: &Snapshot,
    names: &HashSet<PathBuf>,
    changes: &Changes,
    cancel: &gio::Cancellable,
) -> Result<Option<(Vec<Entry>, SortValues)>, glib::Error> {
    let metadata = previous.order.key != SortKey::Name
        || previous.groups.as_ref().is_some_and(|g| g.times.is_some());
    let native_attributes = if !metadata {
        "standard::name,standard::display-name,standard::type,standard::is-symlink"
    } else {
        "standard::name,standard::display-name,standard::type,standard::is-symlink,unix::nlink"
    };
    let hidden = native_path
        .map(|path| hidden_names(path, cancel))
        .transpose()?;
    let (attributes, flags) = if hidden.is_some() {
        (native_attributes, gio::FileQueryInfoFlags::NONE)
    } else {
        (TRASH_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS)
    };
    let key = previous.order.key;
    let attributes = if key == SortKey::Name {
        std::borrow::Cow::Borrowed(attributes)
    } else {
        std::borrow::Cow::Owned(format!("{attributes},{}", key.attributes()))
    };
    let mut updates = EntryBatch::default();
    let mut values = SortValues::with_capacity(key, names.len());
    for name in names {
        cancel.set_error_if_cancelled()?;
        match folder
            .child(name)
            .query_info(&attributes, flags, Some(cancel))
        {
            Ok(info) => {
                let entry = if let Some(hidden) = &hidden {
                    // Linux reports a write under one name even when other
                    // entries refer to the same inode and their sort keys change.
                    if metadata
                        && info.file_type() == gio::FileType::Regular
                        && info.attribute_uint32("unix::nlink") > 1
                    {
                        return Ok(None);
                    }
                    info.set_is_hidden(
                        name.as_os_str().as_encoded_bytes().starts_with(b".")
                            || hidden.contains(name.as_os_str()),
                    );
                    Entry::from_info(&info)
                } else {
                    Entry::from_trash_info(&info)
                };
                values.push(key.value_from_info(&info, entry.file_type()));
                updates.push(entry);
            }
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => {
                // The removal notification may still be in transit.
                if changes.written.contains(name) {
                    return Ok(None);
                }
            }
            Err(error) => return Err(error),
        }
    }
    let mut updates = updates.finish();
    values.arrange(&mut updates, previous.order, cancel)?;
    merge_sorted(
        (&previous.entries, &previous.values),
        (updates, values),
        names,
        previous.order,
        cancel,
    )
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_child_and_count_notification_need_only_one_key() {
        let root = gio::File::for_uri("trash:///");
        let item = root.child(".hidden");
        let mut changes = Changes::default();
        changes.record(
            &root,
            &item,
            None,
            gio::FileMonitorEvent::Created,
            SortKey::Name,
        );
        changes.record(
            &root,
            &root,
            None,
            gio::FileMonitorEvent::AttributeChanged,
            SortKey::Name,
        );
        assert_eq!(changes.names, HashSet::from([PathBuf::from(".hidden")]));
        assert!(!changes.rescan);
        changes.record(
            &root,
            &root,
            None,
            gio::FileMonitorEvent::Unmounted,
            SortKey::Name,
        );
        assert!(changes.rescan);
    }

    #[test]
    fn native_rename_collects_both_names_and_manifest_requires_rescan() {
        let folder = gio::File::for_path("/tmp/odyssey-classifier");
        let mut changes = Changes::default();
        changes.record(
            &folder,
            &folder.child("before"),
            Some(&folder.child("after")),
            gio::FileMonitorEvent::Renamed,
            SortKey::Name,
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
            SortKey::Name,
        );
        assert!(changes.rescan);
    }
}
