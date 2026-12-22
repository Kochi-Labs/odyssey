//! Action policy for one location, independent of a particular I/O library.
//! An allowed action can be attempted. Permissions, seek support, publication
//! and undo still depend on the item, stream and operation at execution time.
use std::{fmt, fs::Metadata, os::unix::fs::MetadataExt};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Backend {
    Native,
    Remote,
    /// Entries inside an archive. The enclosing file is a native item.
    Archive,
    #[default]
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    List,
    Copy,
    Preview,
    SearchSubfolders,
    BrowseArchive,
    /// Includes create, rename, cut and accepting a transfer.
    Modify,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied {
    Stale,
    ReadOnly,
    Unsupported,
    MissingIdentity,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stale => "Refresh the listing before continuing.",
            Self::ReadOnly => "Read only",
            Self::Unsupported => "This location does not support the requested action.",
            Self::MissingIdentity => "Could not verify the item identity and version.",
        })
    }
}

impl std::error::Error for Denied {}

/// Snapshot for immediate use. Recompute after a dialog or asynchronous read.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub backend: Backend,
    pub stale: bool,
    pub read_only: bool,
}

impl Backend {
    pub const fn capabilities(self) -> Capabilities {
        Capabilities {
            backend: self,
            stale: false,
            read_only: matches!(self, Self::Archive),
        }
    }
}

impl Capabilities {
    pub fn check(self, action: Action) -> Result<(), Denied> {
        if self.backend == Backend::Unsupported {
            return Err(Denied::Unsupported);
        }
        // A refresh must remain possible even when the last listing failed.
        if action == Action::List {
            return Ok(());
        }
        if self.stale {
            return Err(Denied::Stale);
        }
        if action == Action::Modify && (self.read_only || self.backend == Backend::Archive) {
            return Err(Denied::ReadOnly);
        }
        if self.backend == Backend::Archive
            || (action == Action::BrowseArchive && self.backend != Backend::Native)
        {
            return Err(Denied::Unsupported);
        }
        Ok(())
    }

    pub fn allows(self, action: Action) -> bool {
        self.check(action).is_ok()
    }
}

/// Compare within one filesystem or remote account. Archive scans verify the
/// enclosing file's native identity and separately check its size and ctime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Identity<'a> {
    Native { device: u64, inode: u64 },
    Remote { id: &'a str, etag: &'a str },
}

impl<'a> Identity<'a> {
    pub fn native(meta: &Metadata) -> Self {
        Self::Native {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }

    /// Remote removal and a direct move require a strong version as well as
    /// a file ID. An ordinary copy can proceed without either.
    pub fn remote(id: Option<&'a str>, etag: Option<&'a str>) -> Result<Self, Denied> {
        let id = id
            .filter(|s| !s.is_empty())
            .ok_or(Denied::MissingIdentity)?;
        let etag = etag
            .filter(|s| !s.is_empty() && !s.starts_with("W/"))
            .ok_or(Denied::MissingIdentity)?;
        Ok(Self::Remote { id, etag })
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};

    #[test]
    fn native_share_and_archive_actions_follow_the_current_listing() {
        let native = Backend::Native.capabilities();
        let mut share = Backend::Remote.capabilities();
        let archive = Backend::Archive.capabilities();
        for action in [List, Copy, Preview, SearchSubfolders, Modify] {
            assert!(native.allows(action));
            assert!(share.allows(action));
            assert_eq!(archive.allows(action), action == List);
            assert!(!Backend::Unsupported.capabilities().allows(action));
        }
        assert!(native.allows(BrowseArchive));
        assert!(!share.allows(BrowseArchive));
        assert!(!archive.allows(BrowseArchive));
        assert_eq!(archive.check(Modify), Err(Denied::ReadOnly));
        share.read_only = true;
        assert!(share.allows(Copy));
        assert!(share.allows(Preview));
        assert_eq!(share.check(Modify), Err(Denied::ReadOnly));
        share.stale = true;
        assert!(share.allows(List));
        assert_eq!(share.check(Copy), Err(Denied::Stale));
        assert_eq!(share.check(Modify), Err(Denied::Stale));
    }

    #[test]
    fn identity_requires_a_stable_item_and_version_on_the_share() {
        let file = tempfile::tempfile().unwrap();
        let metadata = || Identity::native(&file.metadata().unwrap());
        assert_eq!(metadata(), metadata());
        assert_ne!(
            metadata(),
            Identity::native(&tempfile::tempfile().unwrap().metadata().unwrap())
        );
        for (id, tag) in [
            (None, Some("a")),
            (Some(""), Some("a")),
            (Some("x"), None),
            (Some("x"), Some("W/weak")),
        ] {
            assert_eq!(Identity::remote(id, tag), Err(Denied::MissingIdentity));
        }
        assert_ne!(
            Identity::remote(Some("x"), Some("a")).unwrap(),
            Identity::remote(Some("x"), Some("b")).unwrap()
        );
    }
}
