//! Reconcile a batch against the current filesystem. Monitor event order alone
//! cannot distinguish a rename followed by a replacement at the original path.
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*};

use crate::scan::{Entry, EntryBatch, TRASH_ATTRIBUTES, hidden_names};

pub(crate) enum NameEdit {
    Discard(PathBuf),
    Rename(PathBuf, PathBuf),
}

#[derive(Default)]
pub(super) struct Changes {
    pub edits: Vec<NameEdit>,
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
        match (event, from, to) {
            (Renamed | Moved, Some(from), Some(to)) => self.edits.push(NameEdit::Rename(from, to)),
            (Created | Deleted | MovedIn | MovedOut, Some(name), _) => {
                self.edits.push(NameEdit::Discard(name));
            }
            (Renamed | Moved, Some(from), None) => {
                self.edits.push(NameEdit::Discard(from));
                self.rescan = true;
            }
            (AttributeChanged | Changed | ChangesDoneHint, Some(_), _) if trash => {}
            _ => self.rescan = true,
        }
        self.rescan |= !trash && !folder.is_native();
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
    native_path: Option<&Path>,
    previous: &[Entry],
    names: &HashSet<PathBuf>,
    cancel: &gio::Cancellable,
) -> Result<Vec<Entry>, glib::Error> {
    let hidden = native_path
        .map(|path| hidden_names(path, cancel))
        .transpose()?;
    let (attributes, flags) = if hidden.is_some() {
        (
            "standard::name,standard::display-name,standard::type,standard::is-symlink",
            gio::FileQueryInfoFlags::NONE,
        )
    } else {
        (TRASH_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS)
    };
    let mut updates = EntryBatch::default();
    for name in names {
        cancel.set_error_if_cancelled()?;
        match folder
            .child(name)
            .query_info(attributes, flags, Some(cancel))
        {
            Ok(info) if let Some(hidden) = &hidden => {
                info.set_is_hidden(
                    name.as_os_str().as_encoded_bytes().starts_with(b".")
                        || hidden.contains(name.as_os_str()),
                );
                updates.push(Entry::from_info(&info));
            }
            Ok(info) => updates.push(Entry::from_trash_info(&info)),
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
    fn trash_child_and_count_notification_need_only_one_key() {
        let root = gio::File::for_uri("trash:///");
        let item = root.child(".hidden");
        let mut changes = Changes::default();
        changes.record(&root, &item, None, gio::FileMonitorEvent::Created);
        changes.record(&root, &root, None, gio::FileMonitorEvent::AttributeChanged);
        assert_eq!(changes.names, HashSet::from([PathBuf::from(".hidden")]));
        assert!(!changes.rescan);
        changes.record(&root, &root, None, gio::FileMonitorEvent::Unmounted);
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
