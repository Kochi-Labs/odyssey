//! Validate the complete namespace even when only a subtree is being read.
//! Presentation strings are never used to identify an entry.
use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(super) const MAX_MEMBERS: usize = 250_000;
pub(super) const MAX_METADATA: u64 = 64 * 1024 * 1024;
const MAX_PAYLOAD: u64 = 1 << 40;

fn canonical(bytes: &[u8]) -> &[u8] {
    // validate() has rejected empty components except one trailing slash.
    bytes.strip_suffix(b"/").unwrap_or(bytes)
}

enum Selection<'a> {
    All,
    Single { name: &'a [u8], found: bool },
    Many(HashMap<&'a [u8], bool>),
}

impl Selection<'_> {
    fn includes(&mut self, name: &[u8]) -> bool {
        match self {
            Self::All => true,
            // Preview and single-subtree extraction need no hashing.
            Self::Single {
                name: wanted,
                found,
            } => {
                let matches = name
                    .strip_prefix(*wanted)
                    .is_some_and(|rest| rest.is_empty() || rest[0] == b'/');
                *found |= matches;
                matches
            }
            Self::Many(requested) => {
                // Mark every matching prefix, including implied directories
                // and overlapping selections such as "a" plus "a/b".
                let mut include = false;
                for (i, &byte) in name.iter().enumerate() {
                    if byte == b'/'
                        && let Some(found) = requested.get_mut(&name[..i])
                    {
                        *found = true;
                        include = true;
                    }
                }
                if let Some(found) = requested.get_mut(name) {
                    *found = true;
                    include = true;
                }
                include
            }
        }
    }
}

// The entry and metadata limits bound the offset and length. Store one
// contiguous byte pool and sort only these eight-byte records.
struct Entry {
    offset: u32,
    len: u16,
    directory: bool,
    added_slash: bool,
}

impl Entry {
    fn key<'a>(&self, pool: &'a [u8]) -> &'a [u8] {
        let start = self.offset as usize;
        &pool[start..start + self.len as usize]
    }
}

pub(super) struct Members<'a> {
    requested: Selection<'a>,
    entries: Vec<Entry>,
    names: Vec<u8>,
    names_left: u64,
    bytes_left: u64,
}

impl<'a> Members<'a> {
    pub(super) fn new(selection: Option<&'a [PathBuf]>) -> io::Result<Self> {
        let requested = match selection {
            None => Selection::All,
            Some(paths) if paths.is_empty() || paths.len() > MAX_MEMBERS => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Select one or more archive entries.",
                ));
            }
            Some([path]) => {
                super::validate(path)?;
                Selection::Single {
                    name: canonical(path.as_os_str().as_bytes()),
                    found: false,
                }
            }
            Some(paths) => {
                let mut requested = HashMap::with_capacity(paths.len());
                for path in paths {
                    super::validate(path)?;
                    requested.insert(canonical(path.as_os_str().as_bytes()), false);
                }
                Selection::Many(requested)
            }
        };
        Ok(Self {
            requested,
            entries: Vec::new(),
            names: Vec::new(),
            names_left: MAX_METADATA,
            bytes_left: MAX_PAYLOAD,
        })
    }

    pub(super) fn last_path(&self) -> &Path {
        let entry = self.entries.last().unwrap();
        let key = entry.key(&self.names);
        Path::new(OsStr::from_bytes(
            &key[..key.len() - usize::from(entry.added_slash)],
        ))
    }

    pub(super) fn all(&self) -> bool {
        matches!(self.requested, Selection::All)
    }

    // A skipped ZIP member needs no inflation. Skipped TAR data still travels
    // through the decoder, so charge its full size.
    pub(super) fn record(
        &mut self,
        path: &Path,
        directory: bool,
        size: u64,
        sequential: bool,
    ) -> io::Result<bool> {
        if directory && size != 0 {
            return Err(io::Error::other(
                "An archive folder contains unexpected data.",
            ));
        }
        let raw = path.as_os_str().as_bytes();
        // 257 non-empty components require at least 513 bytes.
        if self.entries.len() >= MAX_MEMBERS
            || raw.len() > 4096
            || (raw.len() >= 513 && path.components().count() > 256)
        {
            return Err(io::Error::other(
                "Archive exceeds the entry count or path limit.",
            ));
        }
        self.names_left = self
            .names_left
            .checked_sub(raw.len() as u64)
            .ok_or_else(|| io::Error::other("Archive paths exceed the metadata limit."))?;
        let name = canonical(raw);
        let include = self.requested.includes(name);
        if sequential || include {
            self.bytes_left = self.bytes_left.checked_sub(size).ok_or_else(|| {
                io::Error::other("Decoded archive data exceeds the safety limit.")
            })?;
        }
        // End every key with a slash. This makes a byte prefix exactly a
        // component prefix: "a!" can never sort between "a/" and "a/b/".
        self.entries.push(Entry {
            offset: self.names.len() as u32,
            len: (name.len() + 1) as u16,
            directory,
            added_slash: name.len() == raw.len(),
        });
        self.names.extend_from_slice(name);
        self.names.push(b'/');
        Ok(include)
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        let missing = match self.requested {
            Selection::All => false,
            Selection::Single { found, .. } => !found,
            Selection::Many(requested) => requested.values().any(|found| !found),
        };
        if missing {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "A selected archive entry is missing. Reopen the archive.",
            ));
        }
        let pool = &self.names;
        self.entries
            .sort_unstable_by(|a, b| a.key(pool).cmp(b.key(pool)));
        for pair in self.entries.windows(2) {
            let first = pair[0].key(pool);
            let next = pair[1].key(pool);
            if (!pair[0].directory || first.len() == next.len()) && next.starts_with(first) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Duplicate or conflicting archive entry names.",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooled_keys_preserve_bytes_and_detect_implied_ancestor_conflicts() {
        assert_eq!(size_of::<Entry>(), 8);
        for names in [
            ["a/b/c", "a!", "a"],
            ["a/", "a/ok", "a"],
            ["a/b", "a/b!", "a/b/c"],
        ] {
            let mut members = Members::new(None).unwrap();
            for name in names {
                members
                    .record(Path::new(name), name.ends_with('/'), 0, false)
                    .unwrap();
                assert_eq!(members.last_path().as_os_str().as_bytes(), name.as_bytes());
            }
            assert_eq!(
                members.finish().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn selections_match_only_whole_raw_components() {
        let raw = |bytes: &[u8]| PathBuf::from(OsStr::from_bytes(bytes));
        let paths = [raw(b"a\xff/"), raw(b"a\xff/b")];
        for selection in [&paths[..1], &paths[..]] {
            let mut members = Members::new(Some(selection)).unwrap();
            for (name, include) in [
                (&b"a\xff!"[..], false),
                (b"a\xfe/b", false),
                (b"a\xff/b/c", true),
                (b"a\xff/d", true),
            ] {
                assert_eq!(
                    members.record(&raw(name), false, 1, false).unwrap(),
                    include
                );
                assert_eq!(members.last_path().as_os_str().as_bytes(), name);
            }
            members.finish().unwrap();
        }
    }

    #[test]
    fn depth_limit_survives_short_path_fast_path() {
        let mut members = Members::new(None).unwrap();
        let name = "a/".repeat(256);
        members.record(Path::new(&name), true, 0, false).unwrap();
        assert!(
            members
                .record(Path::new(&(name + "b")), false, 0, false)
                .is_err()
        );
        members.finish().unwrap();
    }
}
