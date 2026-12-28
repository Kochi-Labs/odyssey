//! Review only. Records are hints about an interrupted job, never instructions
//! to open, replay, restore or remove any of the named paths.
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Com::CoCreateGuid, Threading::*},
};

pub struct Journal(File);

fn directory() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|root| root.join("Odyssey").join("Pending"))
        .ok_or_else(|| io::Error::other("Local app data is unavailable."))
}

fn started(process: HANDLE) -> io::Result<u64> {
    let [mut birth, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    unsafe {
        GetProcessTimes(process, &mut birth, &mut exit, &mut kernel, &mut user)?;
    }
    Ok((u64::from(birth.dwHighDateTime) << 32) | u64::from(birth.dwLowDateTime))
}

// PID alone is insufficient. A later process may already have reused it.
// Access-denied and uncertain liveness do not prove a crash.
fn owner_gone(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".txt") else {
        return false;
    };
    let mut parts = stem.splitn(3, '-');
    let Some(pid) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
        return false;
    };
    let Some(birth) = parts.next().and_then(|p| p.parse::<u64>().ok()) else {
        return false;
    };
    if pid == 0
        || !parts.next().is_some_and(|id| {
            id.len() == 36 && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
        })
    {
        return false;
    }
    unsafe {
        match OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        ) {
            Err(e) => e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
            Ok(owner) => {
                let gone = WaitForSingleObject(owner, 0) == WAIT_OBJECT_0
                    || started(owner).is_ok_and(|actual| actual != birth);
                let _ = CloseHandle(owner);
                gone
            }
        }
    }
}

fn excerpt(text: &str) -> String {
    let mut value: String = text
        .chars()
        .take(180)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if value.len() < text.len() {
        value.push('…')
    }
    value
}

impl Journal {
    pub fn begin(label: &str, paths: &[PathBuf], dest: Option<&Path>) -> io::Result<Self> {
        Self::begin_at(&directory()?, label, paths, dest)
    }

    fn begin_at(
        root: &Path,
        label: &str,
        paths: &[PathBuf],
        dest: Option<&Path>,
    ) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let birth = started(unsafe { GetCurrentProcess() })?;
        let id = unsafe { CoCreateGuid()? };
        let name = format!("{}-{birth}-{id:?}.txt", std::process::id());
        let record = Self(
            File::options()
                .write(true)
                .create_new(true)
                .access_mode(FILE_GENERIC_WRITE.0 | DELETE.0)
                .share_mode(0)
                .open(root.join(name))?,
        );
        if let Err(e) = record.write(label, paths, dest) {
            let _ = record.finish();
            return Err(e);
        }
        Ok(record)
    }

    fn write(&self, label: &str, paths: &[PathBuf], dest: Option<&Path>) -> io::Result<()> {
        let mut out = BufWriter::new(&self.0);
        write!(out, "{}", excerpt(label))?;
        if let Some(first) = paths.first() {
            write!(out, " · {}", excerpt(&first.to_string_lossy()))?;
            if paths.len() > 1 {
                write!(out, " (+{} more)", paths.len() - 1)?;
            }
        }
        if let Some(to) = dest {
            write!(out, " → {}", excerpt(&to.to_string_lossy()))?;
        }
        writeln!(out)?;
        // Preserve full paths (including unusual Windows names) separately
        // from the bounded menu summary. Stream large selections.
        if let Some(to) = dest {
            writeln!(out, "Destination {to:?}")?;
        }
        for path in paths {
            writeln!(out, "Source {path:?}")?;
        }
        out.flush()?;
        self.0.sync_all()
    }

    // Clear only the handle we created, without reopening a path that may
    // have changed. Exiting before this call leaves the durable note behind.
    pub fn finish(self) -> io::Result<()> {
        let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(self.0.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&delete).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )?;
        }
        Ok(())
    }
}

// Rename by the already verified handle. FileRenameInfo is a variable-length
// structure with a UTF-16 name at the end. The replacement flag stays zero.
pub(crate) fn rename_open(file: &File, to: &Path) -> io::Result<()> {
    let name = to.as_os_str().encode_wide().collect::<Vec<_>>();
    if !to.is_absolute() || name.len() > 32767 || name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Windows path",
        ));
    }
    let bytes = size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    unsafe {
        let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast(),
            name.len(),
        );
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileRenameInfo,
            info.cast(),
            bytes as u32,
        )?;
    }
    Ok(())
}

// Retain exclusive write/delete access while the confirmation is visible.
// Resolution only archives this note, never any path written in the note.
pub struct Review {
    note: File,
    path: PathBuf,
    summary: String,
}

impl Review {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn resolve(self) -> io::Result<()> {
        rename_open(&self.note, &self.path.with_extension("reviewed"))
    }
}

pub fn reviews() -> io::Result<Vec<Review>> {
    reviews_at(&directory()?)
}

pub fn pending() -> io::Result<Vec<String>> {
    pending_at(&directory()?)
}

fn pending_at(root: &Path) -> io::Result<Vec<String>> {
    Ok(reviews_at(root)?.into_iter().map(|r| r.summary).collect())
}

fn reviews_at(root: &Path) -> io::Result<Vec<Review>> {
    let files = match fs::read_dir(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut rows = Vec::new();
    for entry in files {
        let entry = entry?;
        if !owner_gone(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let meta = entry.metadata()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            continue;
        }
        let file = match File::options()
            .access_mode(FILE_GENERIC_READ.0 | DELETE.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(entry.path())
        {
            Ok(file) => file,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let mut line = Vec::new();
        BufReader::new((&file).take(4096)).read_until(b'\n', &mut line)?;
        let summary = String::from_utf8_lossy(&line).replace(char::is_control, " ");
        rows.push(Review {
            note: file,
            path: entry.path(),
            summary: format!("Outcome unknown. Check both locations · {}", summary.trim()),
        });
        if rows.len() == 64 {
            break;
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        std::env::temp_dir().join(format!("Odyssey Ω {:?}", unsafe {
            CoCreateGuid().unwrap()
        }))
    }

    #[test]
    fn review_is_read_only_and_success_retires_only_its_own_entry() -> io::Result<()> {
        let dir = scratch();
        assert!(pending_at(&dir)?.is_empty());
        assert!(!dir.exists());
        let a = Journal::begin_at(&dir, "Copy", &[], None)?;
        let b = Journal::begin_at(&dir, "Move", &[], None)?;
        assert!(pending_at(&dir)?.is_empty());
        a.finish()?;
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        b.finish()?;
        fs::remove_dir(dir)
    }

    #[test]
    fn abrupt_exit_leaves_review_only() -> io::Result<()> {
        const CHILD: &str = "ODYSSEY_CRASH_FIXTURE";
        if let Some(dir) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            assert_eq!(fs::read(dir.join("first Ω"))?, b"unchanged");
            let _held = Journal::begin_at(
                &dir,
                "Move",
                &[dir.join("first Ω"), dir.join("second")],
                Some(&dir.join("target")),
            )?;
            // Exit without running destructors. The parent verifies the note
            // and original data independently after our handles are closed.
            std::process::exit(0);
        }
        let dir = scratch();
        fs::create_dir(&dir)?;
        fs::write(dir.join("first Ω"), b"unchanged")?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .arg("abrupt_exit_leaves_review_only")
            .env(CHILD, &dir)
            .status()?;
        assert!(status.success());
        let rows = pending_at(&dir)?;
        assert_eq!(rows.len(), 1);
        for fragment in ["Outcome unknown", "Move", "first Ω", "+1 more", "target"] {
            assert!(rows[0].contains(fragment), "{rows:?}");
        }
        assert_eq!(rows, pending_at(&dir)?);
        assert_eq!(fs::read(dir.join("first Ω"))?, b"unchanged");
        assert!(!dir.join("target").exists());
        let log = fs::read_dir(&dir)?
            .flatten()
            .find(|e| e.path().extension().is_some_and(|s| s == "txt"))
            .unwrap();
        assert!(fs::read_to_string(log.path())?.contains("second"));
        let review = reviews_at(&dir)?.pop().unwrap();
        assert_eq!(review.summary(), rows[0]);
        let archive = log.path().with_extension("reviewed");
        fs::write(&archive, b"unrelated")?;
        assert!(review.resolve().is_err());
        assert_eq!(fs::read(&archive)?, b"unrelated");
        fs::remove_file(&archive)?;
        reviews_at(&dir)?.pop().unwrap().resolve()?;
        assert!(pending_at(&dir)?.is_empty());
        assert!(fs::read_to_string(archive)?.contains("second"));
        assert_eq!(fs::read(dir.join("first Ω"))?, b"unchanged");
        fs::remove_dir_all(dir)
    }

    #[test]
    fn unfinished_live_owner_does_not_appear_as_crashed() -> io::Result<()> {
        let dir = scratch();
        drop(Journal::begin_at(&dir, "Extract", &[], None)?);
        assert!(pending_at(&dir)?.is_empty());
        let fake = format!("{}-0-{:?}.txt", std::process::id(), unsafe {
            CoCreateGuid()?
        });
        assert!(
            owner_gone(&fake),
            "Reused PID must not hide an earlier crash"
        );
        fs::remove_dir_all(dir)
    }
}
