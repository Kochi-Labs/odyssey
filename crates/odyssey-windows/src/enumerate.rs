//! Bulk Windows directory reads. Metadata and names come from the same
//! enumeration. No per-entry handle, path construction or ASCII allocation.
use super::*;
use std::{
    mem::offset_of,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, HANDLE},
    Storage::FileSystem::*,
};

const HEADER: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
const SIZE: usize = 64 * 1024;
fn bad() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Windows directory record",
    )
}

fn consume(words: &[u64], listing: &mut Listing) -> io::Result<()> {
    // The OS returns a linked sequence of records with byte offsets from
    // their starts. Validate each record and filename before slicing.
    let mut words = words;
    let mut ascii = [0u8; 256];
    loop {
        if size_of_val(words) < size_of::<FILE_FULL_DIR_INFO>() {
            return Err(bad());
        }
        // SAFETY: u64 storage is aligned, initialized, and contains a complete
        // fixed prefix, whose fields are all plain integers.
        let info = unsafe { &*words.as_ptr().cast::<FILE_FULL_DIR_INFO>() };
        let next = info.NextEntryOffset as usize;
        let end = if next == 0 { size_of_val(words) } else { next };
        let len = info.FileNameLength as usize;
        if end > size_of_val(words)
            || !next.is_multiple_of(8)
            || len == 0
            || !len.is_multiple_of(2)
            || HEADER + len > end
        {
            return Err(bad());
        }
        // SAFETY: the variable-length tail lies inside the original allocation.
        let name = unsafe {
            std::slice::from_raw_parts(
                words.as_ptr().cast::<u8>().add(HEADER).cast::<u16>(),
                len / 2,
            )
        };
        if name != [46] && name != [46, 46] {
            let flags = info.FileAttributes;
            let link = flags & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
            let hidden = flags & FILE_ATTRIBUTE_HIDDEN.0 != 0 || name[0] == 46;
            let dir = flags & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            let size = info.EndOfFile.max(0) as u64;
            let modified = (info.LastWriteTime / 10_000_000 - 11_644_473_600).max(0) as u64;
            if name.len() <= ascii.len() && name.iter().all(|&c| c < 128) {
                let dst = &mut ascii[..name.len()];
                for (d, &c) in dst.iter_mut().zip(name) {
                    *d = c as u8;
                }
                listing.append(dst, dir, size, modified, hidden, link)?;
            } else {
                let native = OsString::from_wide(name);
                listing.append(native.as_encoded_bytes(), dir, size, modified, hidden, link)?;
            }
        }
        if next == 0 {
            break;
        }
        words = &words[next / 8..];
    }
    Ok(())
}
pub(super) fn read(path: &Path) -> io::Result<Listing> {
    let dir = fs::File::options()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    let mut buffer = vec![0u64; SIZE / 8];
    let mut rows = Listing::default();
    loop {
        // SAFETY: the handle remains open and the writable buffer is SIZE bytes.
        let result = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(dir.as_raw_handle()),
                FileFullDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                SIZE as u32,
            )
        };
        if let Err(e) = result {
            if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                break;
            }
            return Err(io::Error::from_raw_os_error(e.code().0 & 0xffff));
        }
        consume(&buffer, &mut rows)?;
    }
    drop(dir);
    drop(buffer);
    // Finished listings are immutable. Return spare capacity before the
    // first paint allocates its back buffer, as in the fallback reader.
    rows.rows.shrink_to_fit();
    rows.names.shrink_to_fit();
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bad_offsets_and_lengths_are_rejected() {
        for (offset, len) in [(1, 2), (64, 2), (120, 2), (0, 0), (0, 1), (0, 200)] {
            let mut bytes = [0u64; 12];
            bytes[0] = offset;
            bytes[7] = len << 32;
            assert!(consume(&bytes, &mut Listing::default()).is_err());
        }
    }
    #[test]
    fn split_views_keep_independent_sort_and_selection() {
        let mut folder = Folder::from_entries(
            PathBuf::from("C:\\folder"),
            vec![
                Entry::new("a".into(), false, 2, 4),
                Entry::new("b".into(), false, 1, 6),
            ],
        );
        folder.click(0, false, false);
        let mut other = folder.split_snapshot();
        assert!(Arc::ptr_eq(&folder.listing, &other.listing));
        assert!(other.selected.is_empty());
        other.sort = Sort::Size;
        other.rebuild();
        assert_eq!(folder.get(0).unwrap().name, "a");
        assert_eq!(other.get(0).unwrap().name, "b");
    }
    #[test]
    fn compare_real_windows_enumeration() {
        let root = std::env::temp_dir().join(format!("Odyssey enums Ω {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut names = vec![".dot".to_owned(), "Å-猫-🌍".to_owned()];
        names.extend((0..1370).map(|n| format!("sample-{n}.txt")));
        for name in &names {
            fs::write(root.join(name), b"test").unwrap()
        }
        let mut native = read(&root).unwrap();
        let mut reference = portable_read(&root).unwrap();
        native.sort(Sort::Name, false);
        reference.sort(Sort::Name, false);
        assert_eq!(native.len(), reference.len());
        for (a, b) in native.rows.iter().zip(reference.rows.iter()) {
            assert_eq!(a.name(&native.names), b.name(&reference.names));
            assert_eq!(
                (a.hidden(), a.size, a.modified),
                (b.hidden(), b.size, b.modified)
            );
        }
        for name in names {
            fs::remove_file(root.join(name)).unwrap()
        }
        fs::remove_dir(root).unwrap()
    }
}
