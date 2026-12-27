//! A per-worker, streaming literal matcher. No index, snippets or file contents
//! are retained in the UI. Both buffers are reused across files.
use gtk::{gio, glib, prelude::*};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, Mode, OFlags, ResolveFlags, open, openat2, statat},
};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs::{File, Metadata},
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const CHUNK: usize = 32 * 1024;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_HIDDEN_NAMES: usize = 16_384;
pub(super) const MAX_QUERY: usize = 4096;
const RESOLVE: ResolveFlags = ResolveFlags::NO_XDEV.union(ResolveFlags::NO_SYMLINKS);

fn regular_file(parent: &OwnedFd, name: &OsStr, limit: u64) -> io::Result<(File, Metadata)> {
    let file = File::from(openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        RESOLVE,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, meta))
}

// Content search may not read outside the selected tree, including via a
// hidden-name manifest. Only a missing manifest means no exclusions. Any
// other failure skips this directory before its children can be examined.
pub(super) fn hidden_names(
    parent: &OwnedFd,
    cancel: &gio::Cancellable,
) -> io::Result<HashSet<OsString>> {
    let mut names = HashSet::new();
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let (mut file, meta) = match regular_file(parent, OsStr::new(".hidden"), MAX_MANIFEST) {
        Ok(opened) => opened,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(names),
        Err(e) => return Err(e),
    };
    let mut bytes = vec![0; meta.len() as usize];
    for chunk in bytes.chunks_mut(CHUNK) {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        file.read_exact(chunk)?;
    }
    let current = statat(parent, ".hidden", AtFlags::SYMLINK_NOFOLLOW)?;
    let after = file.metadata()?;
    if current.st_dev != meta.dev()
        || current.st_ino != meta.ino()
        || after.len() != meta.len()
        || after.ctime() != meta.ctime()
        || after.ctime_nsec() != meta.ctime_nsec()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Match the folder scanner's byte-exact, NUL-terminated GIO semantics.
    let manifest = bytes.split(|&b| b == 0).next().unwrap_or_default();
    for (i, line) in manifest.split(|&b| b == b'\n').enumerate() {
        if i.is_multiple_of(256) && cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if !line.is_empty() {
            names.insert(OsStr::from_bytes(line).to_owned());
            if names.len() > MAX_HIDDEN_NAMES {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    Ok(names)
}

pub(super) struct Filter {
    root: PathBuf,
    anchor: OwnedFd,
    needle: String,
    sensitive: bool,
    raw: Vec<u8>,
    window: String,
    #[cfg(feature = "content-index")]
    pub(super) writer: Option<super::index::Writer>,
    #[cfg(feature = "content-index")]
    pub(super) hints: Option<super::index::Hints>,
}

// Use a bitwise reduction so LLVM can check many bytes per instruction.
// Even an early match must reject binary data at the end of a text chunk.
fn binary_controls(text: &str) -> bool {
    text.bytes().fold(false, |bad, b| {
        bad | ((b < 32) & !matches!(b, b'\r' | b'\n' | b'\t')) | (b == 127)
    })
}

impl Filter {
    pub(super) fn new(root: &Path, text: &str, sensitive: bool) -> io::Result<Self> {
        if text.is_empty() || text.len() > MAX_QUERY || text.contains('\0') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // The selected root can itself be a link. Resolve it once. Pinning
        // the directory prevents an ancestor swap redirecting future reads.
        let anchor = open(
            root,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Self::pinned(root, text, sensitive, anchor)
    }
    pub(super) fn pinned(
        root: &Path,
        text: &str,
        sensitive: bool,
        anchor: OwnedFd,
    ) -> io::Result<Self> {
        let needle = if sensitive {
            text.to_owned()
        } else {
            glib::casefold(text).into()
        };
        Ok(Self {
            root: root.to_owned(),
            anchor,
            #[cfg(feature = "content-index")]
            writer: None,
            #[cfg(feature = "content-index")]
            hints: None,
            window: String::with_capacity(CHUNK + needle.len()),
            raw: vec![0; CHUNK],
            needle,
            sensitive,
        })
    }

    pub(super) fn directory(&self, path: &Path, flags: OFlags) -> io::Result<OwnedFd> {
        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let relative = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        Ok(openat2(
            &self.anchor,
            relative,
            flags,
            Mode::empty(),
            RESOLVE,
        )?)
    }

    pub(super) fn matches(
        &mut self,
        parent: &OwnedFd,
        folder: &Path,
        name: &OsStr,
        cancel: &gio::Cancellable,
    ) -> io::Result<bool> {
        #[cfg(feature = "content-index")]
        if let Some(writer) = &mut self.writer {
            writer.checkpoint(cancel)?;
        }
        #[cfg(test)]
        crate::tests::scroll::CONTENT.hit();
        let (mut file, meta) = regular_file(parent, name, MAX_BYTES)?;
        let found = self.scan(&mut file, meta.len(), cancel)?;
        #[cfg(feature = "content-index")]
        let building = self.writer.is_some();
        #[cfg(not(feature = "content-index"))]
        let building = false;
        if found || building {
            // A directory can be renamed while we are enumerating its open
            // descriptor. Before showing a hit check what the user would
            // actually open, even when the original inode is unchanged.
            // The index only stores hints, so keep its descriptor check.
            let after = if building {
                file.metadata()?
            } else {
                std::fs::symlink_metadata(folder.join(name))?
            };
            if meta.dev() != after.dev()
                || meta.ino() != after.ino()
                || meta.len() != after.len()
                || meta.ctime() != after.ctime()
                || meta.ctime_nsec() != after.ctime_nsec()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        #[cfg(feature = "content-index")]
        if let Some(writer) = &mut self.writer {
            writer.add(&meta, cancel);
            return Ok(false);
        }
        Ok(found)
    }

    fn scan(
        &mut self,
        mut file: impl Read,
        mut left: u64,
        cancel: &gio::Cancellable,
    ) -> io::Result<bool> {
        self.window.clear();
        let mut carry = 0;
        let mut found = false;
        while left > 0 {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let count = (self.raw.len() - carry).min(left as usize);
            let end = carry + count;
            file.read_exact(&mut self.raw[carry..end])?;
            left -= count as u64;
            // Keep at most three bytes of an incomplete scalar. An incomplete
            // final scalar and control bytes anywhere invalidate the file,
            // including binary tails following an otherwise valid hit.
            let valid = match std::str::from_utf8(&self.raw[..end]) {
                Ok(text) => text,
                Err(err) if err.error_len().is_none() && left > 0 => {
                    std::str::from_utf8(&self.raw[..err.valid_up_to()]).unwrap()
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            if binary_controls(valid) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            #[cfg(feature = "content-index")]
            if let Some(writer) = &mut self.writer {
                if valid.is_ascii() {
                    let start = writer.text.len();
                    writer.text.push_str(valid);
                    writer.text[start..].make_ascii_lowercase();
                } else {
                    writer.text.push_str(&glib::casefold(valid));
                }
                // Suppress matching while validating all chunks for the builder.
                found = true;
            }
            if !found {
                if self.sensitive {
                    self.window.push_str(valid);
                } else if valid.is_ascii() {
                    let start = self.window.len();
                    self.window.push_str(valid);
                    self.window[start..].make_ascii_lowercase();
                } else {
                    self.window.push_str(&glib::casefold(valid));
                }
                found = self.window.contains(&self.needle);
                // Retain only the suffix that could start a match spanning
                // the next chunk, measured after case folding (ß → ss).
                let cut = self.window.len().saturating_sub(self.needle.len() - 1);
                let cut = self.window.ceil_char_boundary(cut);
                self.window.drain(..cut);
            }
            let len = valid.len();
            self.raw.copy_within(len..end, 0);
            carry = end - len;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_filter_matches_text_policy_at_each_byte_position() {
        for b in 0u8..=127 {
            let expected = b.is_ascii_control() && !matches!(b, b'\r' | b'\n' | b'\t');
            for pos in 0..65 {
                let mut bytes = [b'a'; 65];
                bytes[pos] = b;
                assert_eq!(
                    binary_controls(std::str::from_utf8(&bytes).unwrap()),
                    expected
                );
            }
        }
        assert!(!binary_controls("résumé · 東京"));
    }

    #[test]
    fn content_matches_across_utf8_and_chunk_boundaries_and_validates_tails() {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = gio::Cancellable::new();
        let mut filter = Filter::new(tmp.path(), "STRASSE日", false).unwrap();
        for split in 1.."Straße日".len() {
            let mut data = vec![b' '; CHUNK - split];
            data.extend_from_slice("Straße日".as_bytes());
            assert!(
                filter
                    .scan(data.as_slice(), data.len() as u64, &cancel)
                    .unwrap()
            );
        }
        for suffix in [b"\x00".as_slice(), b"\xe6\x97", b"\xff"] {
            let mut data = "strasse日".as_bytes().to_owned();
            data.resize(CHUNK, b' ');
            data.extend_from_slice(suffix);
            assert!(
                filter
                    .scan(data.as_slice(), data.len() as u64, &cancel)
                    .is_err()
            );
        }
        assert!(!filter.scan("strasse".as_bytes(), 7, &cancel).unwrap());
        assert!(
            filter
                .scan("日".as_bytes(), 3, &cancel)
                .is_ok_and(|hit| !hit)
        );
        let mut sensitive = Filter::new(tmp.path(), "STRASSE日", true).unwrap();
        assert!(!sensitive.scan("Straße日".as_bytes(), 10, &cancel).unwrap());
        cancel.cancel();
        assert_eq!(
            filter.scan(b"x".as_slice(), 1, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn content_opens_relative_to_pinned_root_without_following_replaced_ancestors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        let filter = Filter::new(&root, "text", false).unwrap();
        let flags = OFlags::DIRECTORY | OFlags::RDONLY;
        assert!(filter.directory(&root.join("a/b"), flags).is_ok());
        std::fs::rename(root.join("a"), temp.path().join("other")).unwrap();
        std::os::unix::fs::symlink("../other", root.join("a")).unwrap();
        assert!(filter.directory(&root.join("a/b"), flags).is_err());
    }
}
