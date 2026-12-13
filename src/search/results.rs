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

    // A slow filesystem can force a flush before every metadata lookup.
    // Compact those tiny packets without rebuilding any full filenames.
    fn extend(&mut self, other: Self) {
        let offset = self.len();
        for (index, dir) in other.directories {
            if self
                .directories
                .last()
                .is_none_or(|(_, last)| last.as_os_str() != dir.as_os_str())
            {
                self.directories.push((offset + index, dir));
            }
        }
        let bytes = self.names.len();
        self.ends
            .extend(other.ends.into_iter().map(|end| bytes + end));
        self.names.extend(other.names);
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
    // One GTK notification covers all the packets ready on this wake.
    pub(super) fn append(&self, packets: impl IntoIterator<Item = Paths>) {
        let start = self.n_items();
        let mut end = start;
        let mut batches = self.imp().batches.borrow_mut();
        for paths in packets {
            if paths.len() > 0 {
                let count = paths.len() as u32;
                if let Some((_, last)) = batches.last_mut()
                    && last.len() + paths.len() <= super::PACKET_SIZE
                {
                    last.extend(paths);
                } else {
                    batches.push((end, paths));
                }
                end += count;
            }
        }
        drop(batches);
        if end != start {
            self.imp().count.set(end);
            self.items_changed(start, 0, end - start);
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
    fn one_notification_covers_multiple_packets_in_order() {
        let model = Results::default();
        let packet = |name: &str| {
            let mut paths = Paths::default();
            paths.push(Path::new(""), OsStr::new(name));
            paths
        };
        model.connect_items_changed(|model, start, removed, added| {
            assert_eq!((start, removed, added), (0, 0, 2));
            let last = model
                .item(1)
                .and_downcast::<glib::BoxedAnyObject>()
                .unwrap();
            assert_eq!(*last.borrow::<PathBuf>(), Path::new("b"));
        });
        model.append([packet("a"), Paths::default(), packet("b")]);
        assert_eq!(model.n_items(), 2);
    }

    #[test]
    fn sparse_packets_do_not_keep_one_allocation_per_hit() {
        let model = Results::default();
        let raw = OsStr::from_bytes(b"raw-\xff");
        for i in 0..100_000 {
            let mut packet = Paths::default();
            packet.push(Path::new(if i < 50_000 { "a" } else { "b" }), raw);
            model.append([packet]);
        }
        let batches = model.imp().batches.borrow();
        assert!(batches.len() <= 100_000usize.div_ceil(super::super::PACKET_SIZE));
        assert!(
            batches
                .iter()
                .all(|(_, batch)| batch.directories.len() <= 2)
        );
        for (i, dir) in [(0, "a"), (49_999, "a"), (50_000, "b"), (99_999, "b")] {
            let row = model
                .item(i)
                .and_downcast::<glib::BoxedAnyObject>()
                .unwrap();
            assert_eq!(*row.borrow::<PathBuf>(), Path::new(dir).join(raw));
        }
    }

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
            model.append([paths]);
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
        model.append([paths]);
        assert!(model.item(42).is_none());
        let next = model
            .item(0)
            .and_downcast::<glib::BoxedAnyObject>()
            .unwrap();
        assert_eq!(*next.borrow::<PathBuf>(), PathBuf::from("next"));
    }
}
