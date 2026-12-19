//! Buffered Linux directory traversal. Entry names borrow the read buffer.

use std::{
    ffi::{CStr, OsStr},
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::ffi::OsStrExt,
    },
};

use rustix::{
    fs::{AtFlags, FileType, RawDir, statat},
    io::Errno,
};

#[derive(Debug)]
pub enum VisitError<E> {
    Cancelled(E),
    Read(io::Error),
}

#[inline]
fn native_kind(
    fd: BorrowedFd<'_>,
    name: &CStr,
    mut kind: FileType,
) -> rustix::io::Result<Option<(FileType, bool)>> {
    if kind == FileType::Unknown {
        // Some filesystems leave d_type unset. Anchor both lookups to the
        // open directory, even if its pathname changes during enumeration.
        kind = match statat(fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => FileType::from_raw_mode(stat.st_mode),
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error),
        };
    }
    let is_symlink = kind == FileType::Symlink;
    if is_symlink && let Ok(stat) = statat(fd, name, AtFlags::empty()) {
        kind = FileType::from_raw_mode(stat.st_mode);
    }
    Ok(Some((kind, is_symlink)))
}

/// Visit entries except `.` and `..`, advancing the directory offset.
/// The callback receives the raw name, resolved type and whether the entry is
/// a symlink. Unresolvable links retain their symlink type. Cancellation is
/// checked before reading, every 256 records and at EOF.
pub fn visit<E>(
    fd: impl AsFd,
    mut check_cancelled: impl FnMut() -> Result<(), E>,
    mut visit: impl FnMut(&OsStr, FileType, bool),
) -> Result<(), VisitError<E>> {
    check_cancelled().map_err(VisitError::Cancelled)?;
    let fd = fd.as_fd();
    // Linux dirent64 record lengths are u16. Allow enough space for even
    // the longest record after RawDir aligns the start of its buffer.
    let mut buffer = Vec::with_capacity(65_536 + std::mem::align_of::<u64>());
    let mut children = RawDir::new(fd, buffer.spare_capacity_mut());
    let mut index = 0usize;
    while let Some(result) = children.next() {
        if index != 0 && index.is_multiple_of(256) {
            check_cancelled().map_err(VisitError::Cancelled)?;
        }
        index += 1;
        let child = match result {
            Ok(child) => child,
            Err(Errno::INTR) => continue,
            Err(Errno::NOENT) => break, // an unlinked, open directory reached EOF
            Err(error) => return Err(VisitError::Read(error.into())),
        };
        let raw = child.file_name();
        let name = OsStr::from_bytes(raw.to_bytes());
        if name != "."
            && name != ".."
            && let Some((kind, is_symlink)) = native_kind(fd, raw, child.file_type())
                .map_err(|err| VisitError::Read(err.into()))?
        {
            visit(name, kind, is_symlink);
        }
    }
    check_cancelled().map_err(VisitError::Cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, os::unix::fs::symlink};

    #[test]
    fn read_errors_retain_the_os_error() {
        let file = tempfile::tempfile().unwrap();
        let result = visit(file, || Ok::<_, ()>(()), |_, _, _| unreachable!());
        assert!(matches!(result, Err(VisitError::Read(err))
            if err.raw_os_error() == Some(Errno::NOTDIR.raw_os_error())));
    }

    #[test]
    fn unknown_types_and_links_are_resolved_in_the_open_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let original = root.join("original");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("file"), []).unwrap();
        symlink("file", original.join("link")).unwrap();
        symlink("absent", original.join("dangling")).unwrap();
        let fd = fs::File::open(&original).unwrap();
        fs::rename(&original, root.join("moved")).unwrap();
        fs::create_dir(&original).unwrap();
        fs::create_dir(original.join("file")).unwrap();
        for (name, kind, link) in [
            (c"file", FileType::RegularFile, false),
            (c"link", FileType::RegularFile, true),
            (c"dangling", FileType::Symlink, true),
        ] {
            assert_eq!(
                native_kind(fd.as_fd(), name, FileType::Unknown).unwrap(),
                Some((kind, link))
            );
        }
        assert!(
            native_kind(fd.as_fd(), c"absent", FileType::Unknown)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn cancellation_before_read_preserves_offset_and_at_eof_discards_success() {
        let dir = tempfile::tempdir().unwrap();
        let raw = OsStr::from_bytes(b".raw\xff");
        fs::write(dir.path().join(raw), []).unwrap();
        let fd = fs::File::open(dir.path()).unwrap();
        let cancelled = Cell::new(true);
        let check = || if cancelled.get() { Err(()) } else { Ok(()) };

        let before = visit(&fd, check, |_, _, _| panic!("cancelled before reading"));
        assert!(matches!(before, Err(VisitError::Cancelled(()))));
        cancelled.set(false);
        let after = visit(&fd, check, |name, kind, link| {
            assert_eq!((name, kind, link), (raw, FileType::RegularFile, false));
            cancelled.set(true);
        });
        assert!(matches!(after, Err(VisitError::Cancelled(()))));
    }

    #[test]
    fn cancellation_stops_within_a_batch() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..300 {
            fs::write(dir.path().join(i.to_string()), []).unwrap();
        }
        let visited = Cell::new(0);
        let result = visit(
            fs::File::open(dir.path()).unwrap(),
            || if visited.get() == 0 { Ok(()) } else { Err(()) },
            |_, _, _| visited.set(visited.get() + 1),
        );
        assert!(matches!(result, Err(VisitError::Cancelled(()))));
        assert!((1..=256).contains(&visited.get()));
    }
}
