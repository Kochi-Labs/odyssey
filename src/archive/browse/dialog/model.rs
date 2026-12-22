//! GTK asks for the payload only when it binds a visible row.
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::cell::RefCell;
mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Rows(pub RefCell<Vec<u32>>);
    #[glib::object_subclass]
    impl ObjectSubclass for Rows {
        const NAME: &'static str = "OdysseyArchiveRows";
        type Type = super::Rows;
        type Interfaces = (gio::ListModel,);
    }
    impl ObjectImpl for Rows {}
    impl ListModelImpl for Rows {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }
        fn n_items(&self) -> u32 {
            self.0.borrow().len() as u32
        }
        fn item(&self, pos: u32) -> Option<glib::Object> {
            let id = *self.0.borrow().get(pos as usize)?;
            Some(glib::BoxedAnyObject::new(id).upcast())
        }
    }
}
glib::wrapper! {
    pub struct Rows(ObjectSubclass<imp::Rows>) @implements gio::ListModel;
}
impl Rows {
    pub fn id(&self, pos: u32) -> Option<u32> {
        self.imp().0.borrow().get(pos as usize).copied()
    }
    pub fn replace(&self, ids: Vec<u32>, selection: &gtk::MultiSelection) {
        let selected = selection.selection();
        let old = self.imp().0.replace(ids);
        let count = self.n_items();
        self.items_changed(0, old.len() as u32, count);
        if selected.is_empty() {
            return;
        }
        let keep: std::collections::HashSet<_> = old
            .into_iter()
            .enumerate()
            .filter_map(|(i, id)| selected.contains(i as u32).then_some(id))
            .collect();
        let restored = gtk::Bitset::new_empty();
        for (i, id) in self.imp().0.borrow().iter().enumerate() {
            if keep.contains(id) {
                restored.add(i as u32);
            }
        }
        selection.set_selection(&restored, &gtk::Bitset::new_range(0, count));
    }
}
