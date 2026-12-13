//! A search keeps raw paths and creates GTK row objects when the list requests them.
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Results {
        pub(super) paths: RefCell<Vec<PathBuf>>,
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
            self.paths.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let mut objects = self.objects.borrow_mut();
            if let Some(row) = objects.get(&position).and_then(glib::WeakRef::upgrade) {
                return Some(row.upcast());
            }
            let path = self.paths.borrow().get(position as usize)?.clone();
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
    pub(super) fn append(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let position = self.n_items();
        self.imp().paths.borrow_mut().extend(paths);
        self.items_changed(position, 0, self.n_items() - position);
    }

    pub(super) fn clear(&self) {
        let removed = self.n_items();
        if removed != 0 {
            self.imp().paths.take();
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
    fn hits_are_materialized_on_access_and_replaced_on_the_next_query() {
        let model = Results::default();
        model.append((0..100_000).map(|n| PathBuf::from(n.to_string())).collect());
        assert!(model.imp().objects.borrow().is_empty());
        let row = model.item(42).unwrap();
        assert_eq!(model.item(42).unwrap(), row);
        model.clear();
        model.append(vec!["next".into()]);
        assert!(model.item(42).is_none());
        let next = model
            .item(0)
            .and_downcast::<glib::BoxedAnyObject>()
            .unwrap();
        assert_eq!(*next.borrow::<PathBuf>(), PathBuf::from("next"));
    }
}
