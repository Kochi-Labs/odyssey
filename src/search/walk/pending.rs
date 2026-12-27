//! Depth-first traversal. Keep one active path and pack sibling names together
//! instead of allocating the entire parent prefix for every pending directory.
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

struct Level {
    prefix: usize,
    start: usize,
}

#[derive(Default)]
pub(super) struct Pending {
    started: bool,
    names: Vec<u8>,
    levels: Vec<Level>,
}

impl Pending {
    /// Only called for direct directory entries other than "." and "..".
    pub(super) fn push(&mut self, parent: &Path, name: &OsStr) {
        // Every descent makes the path strictly longer. A matching prefix
        // length therefore means another child of this same parent.
        let prefix = parent.as_os_str().len();
        if self
            .levels
            .last()
            .is_none_or(|level| level.prefix != prefix)
        {
            self.levels.push(Level {
                prefix,
                start: self.names.len(),
            });
        }
        // Unix directory entry names cannot contain NUL.
        self.names.push(0);
        self.names.extend_from_slice(name.as_bytes());
    }

    /// Visit the supplied root first, then consume siblings in reverse order.
    pub(super) fn advance(&mut self, folder: &mut PathBuf) -> bool {
        if !self.started {
            self.started = true;
            return true;
        }
        let Some(level) = self.levels.last() else {
            return false;
        };
        let split = self.names.iter().rposition(|&b| b == 0).unwrap();
        // Reuse the existing path allocation, preserving the root spelling
        // (including trailing separators) and arbitrary non-UTF-8 bytes.
        let mut path = std::mem::take(folder).into_os_string().into_vec();
        path.truncate(level.prefix);
        *folder = PathBuf::from(OsString::from_vec(path));
        folder.push(OsStr::from_bytes(&self.names[split + 1..]));
        self.names.truncate(split);
        if split == level.start {
            self.levels.pop();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_ancestor_bytes_after_deep_branches() {
        let mut pending = Pending::default();
        let mut path = PathBuf::from(OsStr::from_bytes(b"/root-\xff//"));
        let mut reference = vec![path.clone()];
        for _ in 0..256 {
            assert!(pending.advance(&mut path));
            assert_eq!(path.as_os_str(), reference.pop().unwrap().as_os_str());
            for name in [OsStr::from_bytes(b"\xfe"), OsStr::new("b"), OsStr::new("c")] {
                pending.push(&path, name);
                reference.push(path.join(name));
            }
        }
        while let Some(expected) = reference.pop() {
            assert!(pending.advance(&mut path));
            assert_eq!(path.as_os_str(), expected.as_os_str());
        }
        assert!(!pending.advance(&mut path));
        assert!(pending.names.is_empty() && pending.levels.is_empty());
    }

    #[test]
    fn wide_queue_stores_one_parent_and_one_delimiter_per_child() {
        let mut path = PathBuf::from("/search").join("p".repeat(120));
        let mut pending = Pending::default();
        assert!(pending.advance(&mut path));
        let mut reference = Vec::new();
        for i in 0..100_000 {
            let name = format!("dir-{i:05}");
            pending.push(&path, name.as_ref());
            reference.push(path.join(name));
        }
        assert_eq!(pending.levels.len(), 1);
        assert_eq!(pending.names.len(), 100_000 * 10);
        // Account for buffer capacities, including the active path. No
        // allocator overhead, process RSS or filesystem fixture is involved.
        let before = reference.capacity() * size_of::<PathBuf>()
            + reference.iter().map(PathBuf::capacity).sum::<usize>();
        let after = pending.names.capacity()
            + pending.levels.capacity() * size_of::<Level>()
            + path.capacity();
        eprintln!("pending buffers for 100,000 siblings: {before} -> {after} bytes");
        assert!(after < before / 8);
        while let Some(expected) = reference.pop() {
            assert!(pending.advance(&mut path));
            assert_eq!(path, expected);
        }
        assert!(!pending.advance(&mut path));
    }
}
