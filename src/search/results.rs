//! A search keeps raw paths and creates GTK row objects when the list requests them.
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

// The walker emits siblings together. Keep their directory once, and pack raw
// basenames together so clearing a broad query releases only a few buffers.
#[derive(Default)]
pub(super) struct Paths {
    directories: Vec<(usize, PathBuf)>,
    names: Vec<u8>,
    ends: Vec<usize>,
}

impl Paths {
    pub(super) fn len(&self) -> usize {
        self.ends.len()
    }

    pub(super) fn push(&mut self, parent: &Path, name: &OsStr) {
        if self
            .directories
            .last()
            .is_none_or(|(_, dir)| dir.as_os_str() != parent.as_os_str())
        {
            self.directories.push((self.ends.len(), parent.to_owned()));
        }
        self.names.extend_from_slice(name.as_bytes());
        self.ends.push(self.names.len());
    }

    pub(super) fn get(&self, position: usize) -> Option<PathBuf> {
        let &end = self.ends.get(position)?;
        let start = position.checked_sub(1).map_or(0, |i| self.ends[i]);
        let group = self
            .directories
            .partition_point(|(first, _)| *first <= position)
            - 1;
        Some(
            self.directories[group]
                .1
                .join(OsStr::from_bytes(&self.names[start..end])),
        )
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Results {
        pub(super) batches: RefCell<Vec<(u32, Paths)>>,
        pub(super) count: Cell<u32>,
        pub(super) objects: RefCell<HashMap<u32, glib::WeakRef<glib::BoxedAnyObject>>>,
        pub(super) next_sweep: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Results {
        const NAME: &'static str = "OdysseySearchResults";
        type Type = super::Results;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for Results {}

    impl ListModelImpl for Results {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.count.get()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let mut objects = self.objects.borrow_mut();
            if let Some(row) = objects.get(&position).and_then(glib::WeakRef::upgrade) {
                return Some(row.upcast());
            }
            if position >= self.count.get() {
                return None;
            }
            let batches = self.batches.borrow();
            let batch = batches.partition_point(|(start, _)| *start <= position) - 1;
            let (start, paths) = &batches[batch];
            let path = paths.get((position - start) as usize)?;
            let row = glib::BoxedAnyObject::new(path);
            // Keep item identity for GTK and release cache entries left behind by scrolling.
            if objects.len() >= self.next_sweep.get().max(512) {
                objects.retain(|_, weak| weak.upgrade().is_some());
                self.next_sweep.set(objects.len().saturating_mul(2));
            }
            objects.insert(position, row.downgrade());
            Some(row.upcast())
        }
    }
}

glib::wrapper! {
    pub struct Results(ObjectSubclass<imp::Results>) @implements gio::ListModel;
}

impl Default for Results {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Results {
    pub(super) fn append(&self, paths: Paths) {
        let count = paths.len() as u32;
        if count != 0 {
            let start = self.n_items();
            self.imp().batches.borrow_mut().push((start, paths));
            self.imp().count.set(start + count);
            self.items_changed(start, 0, count);
        }
    }

    pub(super) fn clear(&self) {
        let removed = self.n_items();
        if removed != 0 {
            self.imp().count.set(0);
            self.imp().batches.take();
            self.imp().objects.take();
            self.imp().next_sweep.set(0);
            self.items_changed(0, removed, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_hits_preserve_raw_names_across_directory_changes() {
        let mut paths = Paths::default();
        let raw = OsStr::from_bytes(b"name-\xff");
        let dirs = [
            Path::new("/first"),
            Path::new("/second"),
            Path::new("/first"),
        ];
        for dir in dirs {
            paths.push(dir, raw);
            paths.push(dir, OsStr::new("other"));
        }
        for (i, dir) in dirs.iter().enumerate() {
            assert_eq!(paths.get(2 * i), Some(dir.join(raw)));
            assert_eq!(paths.get(2 * i + 1), Some(dir.join("other")));
        }
        assert_eq!(paths.get(6), None);
    }

    #[test]
    fn hits_are_materialized_on_access_and_replaced_on_the_next_query() {
        let model = Results::default();
        for batch in 0..100 {
            let mut paths = Paths::default();
            for n in 0..1000 {
                paths.push(
                    Path::new("folder"),
                    OsStr::new(&(batch * 1000 + n).to_string()),
                );
            }
            model.append(paths);
        }
        assert!(model.imp().objects.borrow().is_empty());
        let last = model
            .item(99_999)
            .and_downcast::<glib::BoxedAnyObject>()
            .unwrap();
        assert_eq!(*last.borrow::<PathBuf>(), Path::new("folder/99999"));
        let row = model.item(42).unwrap();
        assert_eq!(model.item(42).unwrap(), row);
        model.clear();
        let mut paths = Paths::default();
        paths.push(Path::new(""), OsStr::new("next"));
        model.append(paths);
        assert!(model.item(42).is_none());
        let next = model
            .item(0)
            .and_downcast::<glib::BoxedAnyObject>()
            .unwrap();
        assert_eq!(*next.borrow::<PathBuf>(), PathBuf::from("next"));
    }
}
