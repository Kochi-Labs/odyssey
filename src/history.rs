use gtk::{gio, prelude::*};

#[derive(Clone, Default)]
pub(crate) struct FolderHistory {
    folders: Vec<gio::File>,
    current: usize,
}

impl FolderHistory {
    pub(crate) fn visit(&mut self, folder: &gio::File) {
        if self
            .folders
            .get(self.current)
            .is_some_and(|f| f.equal(folder))
        {
            return;
        }
        self.folders.truncate(self.current + 1);
        self.current = self.folders.len();
        self.folders.push(folder.clone());
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.current > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.current + 1 < self.folders.len()
    }

    pub(crate) fn back(&mut self) -> Option<&gio::File> {
        if !self.can_go_back() {
            return None;
        }
        self.current -= 1;
        Some(&self.folders[self.current])
    }

    pub(crate) fn forward(&mut self) -> Option<&gio::File> {
        if !self.can_go_forward() {
            return None;
        }
        self.current += 1;
        Some(&self.folders[self.current])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};

    #[test]
    fn walks_both_directions_without_skipping_or_wrapping() {
        let mut history = FolderHistory::default();
        let root = gio::File::for_path("/one");
        let child = root.child("two");
        let trash = gio::File::for_uri("trash:///");
        history.visit(&root);
        assert!(history.back().is_none());
        assert!(history.forward().is_none());
        history.visit(&child);
        history.visit(&trash);
        assert!(history.back().unwrap().equal(&child));
        assert!(history.back().unwrap().equal(&root));
        assert!(history.back().is_none());
        assert!(history.forward().unwrap().equal(&child));
        assert!(history.forward().unwrap().equal(&trash));
        assert!(history.forward().is_none());
    }

    #[test]
    fn only_a_new_visit_discards_the_forward_path() {
        let mut history = FolderHistory::default();
        let parent = gio::File::for_path("/parent");
        history.visit(&parent);
        history.visit(&parent.child("first"));
        assert!(history.back().unwrap().equal(&parent));
        history.visit(&gio::File::for_path("/parent"));
        assert!(history.can_go_forward());
        assert!(!history.can_go_back());
        let raw_path = Path::new(OsStr::from_bytes(b"/parent/non-utf8-\xff"));
        history.visit(&gio::File::for_path(raw_path));
        assert!(!history.can_go_forward());
        assert!(history.back().unwrap().equal(&parent));
        assert_eq!(history.forward().unwrap().path().as_deref(), Some(raw_path));
    }
}
