use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct FolderHistory {
    folders: Vec<PathBuf>,
    current: usize,
}

impl FolderHistory {
    pub(crate) fn visit(&mut self, folder: PathBuf) {
        if self.folders.get(self.current) == Some(&folder) {
            return;
        }
        self.folders.truncate(self.current + 1);
        self.current = self.folders.len();
        self.folders.push(folder);
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.current > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.current + 1 < self.folders.len()
    }

    pub(crate) fn back(&mut self) -> Option<&Path> {
        if !self.can_go_back() {
            return None;
        }
        self.current -= 1;
        Some(&self.folders[self.current])
    }

    pub(crate) fn forward(&mut self) -> Option<&Path> {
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
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn walks_both_directions_without_skipping_or_wrapping() {
        let mut history = FolderHistory::default();
        history.visit("/one".into());
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), None);
        history.visit("/one/two".into());
        history.visit("/one/two/three".into());
        assert_eq!(history.back(), Some(Path::new("/one/two")));
        assert_eq!(history.back(), Some(Path::new("/one")));
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), Some(Path::new("/one/two")));
        assert_eq!(history.forward(), Some(Path::new("/one/two/three")));
        assert_eq!(history.forward(), None);
    }

    #[test]
    fn only_a_new_visit_discards_the_forward_path() {
        let mut history = FolderHistory::default();
        history.visit("/parent".into());
        history.visit("/parent/first".into());
        assert_eq!(history.back(), Some(Path::new("/parent")));
        history.visit("/parent".into());
        assert!(history.can_go_forward());
        assert!(!history.can_go_back());
        let raw_path = Path::new(OsStr::from_bytes(b"/parent/non-utf8-\xff"));
        history.visit(raw_path.into());
        assert!(!history.can_go_forward());
        assert_eq!(history.back(), Some(Path::new("/parent")));
        assert_eq!(history.forward(), Some(raw_path));
    }
}
