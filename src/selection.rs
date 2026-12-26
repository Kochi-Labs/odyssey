//! Keep GTK selection as compressed row positions. Resolve raw names only
//! while a published change replaces selected rows.
use std::{
    cell::{OnceCell, RefCell},
    collections::HashSet,
    ops::Range,
    path::{Path, PathBuf},
};

use gtk::{gio, glib, prelude::*, subclass::prelude::*};

use crate::directory::{Directory, NameEdit, Rows};

mod imp {
    use super::*;

    pub struct FileSelection {
        pub(super) directory: OnceCell<Directory>,
        pub(super) positions: gtk::Bitset,
        pub(super) awaiting_rename: RefCell<HashSet<PathBuf>>,
    }

    impl Default for FileSelection {
        fn default() -> Self {
            Self {
                directory: OnceCell::new(),
                positions: gtk::Bitset::new_empty(),
                awaiting_rename: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileSelection {
        const NAME: &'static str = "OdysseyFileSelection";
        type Type = super::FileSelection;
        type Interfaces = (gio::ListModel, gtk::SelectionModel);
    }

    impl ObjectImpl for FileSelection {}

    impl ListModelImpl for FileSelection {
        fn item_type(&self) -> glib::Type {
            gio::FileInfo::static_type()
        }

        fn n_items(&self) -> u32 {
            self.directory.get().map_or(0, |d| d.n_items())
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.directory.get()?.item(position)
        }
    }

    impl FileSelection {
        fn range(&self, position: u32, len: u32) -> gtk::Bitset {
            gtk::Bitset::new_range(position, len.min(self.n_items().saturating_sub(position)))
        }
    }

    impl SelectionModelImpl for FileSelection {
        fn selection_in_range(&self, position: u32, n_items: u32) -> gtk::Bitset {
            let range = self.range(position, n_items);
            range.intersect(&self.positions);
            range
        }

        fn is_selected(&self, position: u32) -> bool {
            self.positions.contains(position)
        }

        fn select_item(&self, position: u32, unselect_rest: bool) -> bool {
            self.select_range(position, 1, unselect_rest)
        }

        fn unselect_item(&self, position: u32) -> bool {
            self.unselect_range(position, 1)
        }

        fn select_range(&self, position: u32, n_items: u32, unselect_rest: bool) -> bool {
            let range = self.range(position, n_items);
            if unselect_rest {
                self.set_selection(&range, &self.range(0, self.n_items()))
            } else {
                self.set_selection(&range, &range)
            }
        }

        fn unselect_range(&self, position: u32, n_items: u32) -> bool {
            self.set_selection(&gtk::Bitset::new_empty(), &self.range(position, n_items))
        }

        fn select_all(&self) -> bool {
            self.select_range(0, self.n_items(), false)
        }

        fn unselect_all(&self) -> bool {
            self.unselect_range(0, self.n_items())
        }

        fn set_selection(&self, selected: &gtk::Bitset, mask: &gtk::Bitset) -> bool {
            self.awaiting_rename.borrow_mut().clear();
            let changed = selected.copy();
            changed.difference(&self.positions);
            changed.intersect(mask);
            changed.intersect(&self.range(0, self.n_items()));
            if !changed.is_empty() {
                self.positions.difference(&changed);
                let first = changed.minimum();
                self.obj()
                    .selection_changed(first, changed.maximum() - first + 1);
            }
            true
        }
    }
}

glib::wrapper! {
    pub struct FileSelection(ObjectSubclass<imp::FileSelection>)
        @implements gio::ListModel, gtk::SelectionModel;
}

impl FileSelection {
    pub(super) fn has_selection(&self) -> bool {
        !self.imp().positions.is_empty()
    }

    pub fn new(directory: &Directory) -> Self {
        directory.selection_model()
    }

    pub(super) fn for_directory(directory: &Directory) -> Self {
        let model: Self = glib::Object::new();
        model.imp().directory.set(directory.clone()).unwrap();
        directory.connect_items_changed(glib::clone!(
            #[weak]
            model,
            move |_, position, removed, added| model.items_changed(position, removed, added)
        ));
        model
    }

    // Only the replaced interval needs work. Probe the smaller side so
    // narrowing a large selection and clearing a narrow filter both stay cheap.
    fn remap_filter(bits: &gtk::Bitset, old: &Rows, new: &Rows, replaced: Range<u32>, added: u32) {
        let start = replaced.start;
        let removed = replaced.end - start;
        if removed == 0 || added == 0 {
            bits.splice(start, removed, added);
            return;
        }
        let selected = bits.size_in_range(start, replaced.end - 1);
        if selected == 0 {
            bits.splice(start, removed, added);
            return;
        }
        let retained = gtk::Bitset::new_empty();
        if selected >= u64::from(added) {
            for i in start..start + added {
                if new.position_in(i, old).is_some_and(|j| bits.contains(j)) {
                    retained.add(i);
                }
            }
        } else if let Some((iter, first)) = gtk::BitsetIter::init_at(bits, start) {
            for i in std::iter::once(first)
                .chain(iter)
                .take_while(|&i| i < replaced.end)
            {
                if let Some(j) = old.position_in(i, new) {
                    retained.add(j);
                }
            }
        }
        bits.splice(start, removed, added);
        bits.union(&retained);
    }

    pub(super) fn remap(
        &self,
        old: &Rows,
        new: &Rows,
        replaced: Range<u32>,
        added: u32,
        edits: &[NameEdit],
        upcoming: &[NameEdit],
    ) {
        let bits = &self.imp().positions;
        let deferred = if edits.is_empty() {
            // A filter-only publication can interleave with the next worker.
            HashSet::new()
        } else {
            self.imp().awaiting_rename.take()
        };
        if bits.is_empty() && deferred.is_empty() {
            return;
        }
        if edits.is_empty() && upcoming.is_empty() && old.shares_snapshot(new) {
            Self::remap_filter(bits, old, new, replaced, added);
            return;
        }
        let mut names: HashSet<&Path> = deferred.iter().map(PathBuf::as_path).collect();
        let position = replaced.start;
        let removed = replaced.end - position;
        if removed > 0
            && (added > 0 || !upcoming.is_empty())
            && let Some((iter, first)) = gtk::BitsetIter::init_at(bits, position)
        {
            for i in std::iter::once(first)
                .chain(iter)
                .take_while(|i| *i < position + removed)
            {
                names.insert(old.at(i as usize).unwrap().name());
            }
        }
        bits.splice(position, removed, added);
        if names.is_empty() {
            return;
        }
        for edit in edits {
            match edit {
                NameEdit::Discard(path) => {
                    names.remove(path.as_path());
                }
                NameEdit::Rename(from, to) => {
                    let follow = names.remove(from.as_path());
                    names.remove(to.as_path());
                    if follow {
                        names.insert(to.as_path());
                    }
                }
            }
        }
        // Enumeration may already omit a file renamed while its worker was
        // running. Preserve that raw identity for the queued journal, even
        // if a different file has already appeared under the original name.
        for edit in upcoming {
            if let NameEdit::Rename(from, _) = edit
                && names.remove(from.as_path())
            {
                self.imp().awaiting_rename.borrow_mut().insert(from.clone());
            }
        }
        for i in position..position + added {
            if names.remove(new.at(i as usize).unwrap().name()) {
                bits.add(i);
            }
            if names.is_empty() {
                break;
            }
        }
    }
}
