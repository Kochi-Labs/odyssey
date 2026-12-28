//! Explicit, top-level split-pane comparison. A review never authorizes a
//! replacement. Each verified regular file gets an independent publication.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const CHUNK: usize = 64 * 1024;
const MAX_ROWS: usize = 50_000;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
type Id = (u64, u64);

#[derive(Debug, PartialEq)]
struct Stamp {
    id: Id,
    len: u64,
    modified: SystemTime,
}

#[derive(Debug)]
pub struct Comparison {
    pub summary: String,
    pub copy_right: Vec<PathBuf>,
    versions: Vec<Stamp>,
    left: PathBuf,
    folders: [Id; 2],
}

fn running(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn changed() -> io::Error {
    io::Error::other("A file or folder changed. Compare the folders again.")
}

#[cfg(windows)]
fn id(file: &File) -> io::Result<Id> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The input file remains live while the OS fills this structure.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if index == 0 {
        return Err(io::Error::other(
            "This volume does not expose stable file IDs.",
        ));
    }
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}
#[cfg(unix)]
fn id(file: &File) -> io::Result<Id> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

fn eligible(meta: &Metadata, dir: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::*;
        let skip = FILE_ATTRIBUTE_OFFLINE.0
            | FILE_ATTRIBUTE_REPARSE_POINT.0
            | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
        if meta.file_attributes() & skip != 0 {
            return false;
        }
    }
    if dir { meta.is_dir() } else { meta.is_file() }
}

fn open(path: &Path, dir: bool) -> io::Result<File> {
    if !eligible(&fs::symlink_metadata(path)?, dir) {
        return Err(changed());
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::*;
        // Keep a directory in place during a job. A file must also be
        // stable against writes while its stream is being compared/copied.
        if dir {
            opts.access_mode(FILE_READ_ATTRIBUTES.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);
        } else {
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
                .share_mode(FILE_SHARE_READ.0);
        }
    }
    let file = opts.open(path)?;
    if !eligible(&file.metadata()?, dir) {
        return Err(changed());
    }
    Ok(file)
}

fn stamp(file: &File) -> io::Result<Stamp> {
    let meta = file.metadata()?;
    Ok(Stamp {
        id: id(file)?,
        len: meta.len(),
        modified: meta.modified()?,
    })
}

fn missing(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "A file or folder already exists at the destination.",
        )),
    }
}

struct Item {
    name: OsString,
    file: bool,
}
type Items = BTreeMap<String, Item>;

fn files(root: &Path, cancel: &AtomicBool) -> io::Result<Items> {
    let mut items = Items::new();
    let mut bytes = 0;
    for row in fs::read_dir(root)? {
        running(cancel)?;
        let row = row?;
        let name = row.file_name();
        bytes += name.len();
        if items.len() >= MAX_ROWS || bytes > MAX_PATH_BYTES {
            return Err(io::Error::other(
                "Compare smaller folders (up to 50,000 items and 4 MiB of names per side).",
            ));
        }
        // Use a conservative Windows key even on case-sensitive volumes.
        // Keep the original spelling for display and file operations.
        let key = name
            .to_str()
            .ok_or_else(|| io::Error::other("Cannot safely compare a non-Unicode filename."))?
            .to_lowercase();
        let file = eligible(&row.metadata()?, false);
        if items.insert(key, Item { name, file }).is_some() {
            return Err(io::Error::other(
                "Two names differ only by case. Resolve the ambiguity before copying.",
            ));
        }
    }
    Ok(items)
}

fn identical(
    left: &Path,
    right: &Path,
    cancel: &AtomicBool,
    buffers: &mut [Vec<u8>; 2],
) -> io::Result<bool> {
    let mut a = open(left, false)?;
    let mut b = open(right, false)?;
    let mut remaining = a.metadata()?.len();
    if b.metadata()?.len() != remaining {
        return Ok(false);
    }
    while remaining > 0 {
        running(cancel)?;
        let n = remaining.min(CHUNK as u64) as usize;
        a.read_exact(&mut buffers[0][..n])?;
        b.read_exact(&mut buffers[1][..n])?;
        if buffers[0][..n] != buffers[1][..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(a.read(&mut buffers[0][..1])? == 0 && b.read(&mut buffers[1][..1])? == 0)
}

pub fn compare(left: &Path, right: &Path, cancel: &AtomicBool) -> io::Result<Comparison> {
    running(cancel)?;
    let left = std::path::absolute(left)?;
    let right = std::path::absolute(right)?;
    let a = open(&left, true)?;
    let b = open(&right, true)?;
    let folders = [id(&a)?, id(&b)?];
    let l = left.canonicalize()?;
    let r = right.canonicalize()?;
    if folders[0] == folders[1] || l.starts_with(&r) || r.starts_with(&l) {
        return Err(io::Error::other(
            "Choose two separate folders that do not contain each other.",
        ));
    }
    let mut right_items = files(&right, cancel)?;
    let mut copy_right = Vec::new();
    let mut versions = Vec::new();
    let mut bytes = 0;
    let (mut equal, mut different, mut skipped) = (0, 0, 0);
    let mut buffers = [vec![0; CHUNK], vec![0; CHUNK]];
    let mut differences = Vec::new();
    let mut preview = String::new();
    for (key, item) in files(&left, cancel)? {
        running(cancel)?;
        let other = right_items.remove(&key);
        if !item.file || other.as_ref().is_some_and(|x| !x.file) {
            skipped += 1;
            continue;
        }
        let path = left.join(&item.name);
        if let Some(other) = other {
            match identical(&path, &right.join(other.name), cancel, &mut buffers) {
                Ok(true) => equal += 1,
                Ok(false) => {
                    different += 1;
                    if differences.len() < 3 {
                        differences.push(format!("{:?}", item.name));
                    }
                }
                Err(_) => {
                    running(cancel)?;
                    skipped += 1;
                }
            }
        } else {
            // Short DOS aliases and OS case equivalences may not occur in
            // the enumeration. A direct filesystem lookup must agree.
            if missing(&right.join(&item.name)).is_err() {
                skipped += 1;
                continue;
            }
            let Ok(version) = open(&path, false).and_then(|file| stamp(&file)) else {
                skipped += 1;
                continue;
            };
            bytes += path.as_os_str().len();
            if bytes > MAX_PATH_BYTES {
                return Err(io::Error::other("Too many missing paths for one review."));
            }
            if copy_right.len() < 5 {
                preview.push_str(&format!("\n  {:?}", item.name));
            }
            copy_right.push(path);
            versions.push(version);
        }
    }
    let only_right = right_items.values().filter(|item| item.file).count();
    skipped += right_items.len() - only_right;
    running(cancel)?;
    let count = copy_right.len();
    if count > 5 {
        preview.push_str(&format!("\n  … and {} more", count - 5));
    }
    let mut examples = String::new();
    if !differences.is_empty() {
        examples.push_str(&format!("\nDifferent contents: {}", differences.join(", ")));
    }
    if only_right > 0 {
        let names = right_items
            .values()
            .filter(|item| item.file)
            .take(3)
            .map(|i| format!("{:?}", i.name))
            .collect::<Vec<_>>();
        examples.push_str(&format!("\nRight only: {}", names.join(", ")));
    }
    let summary = format!(
        "Top-level files, including hidden files\nIdentical: {equal}    Different: {different}\nOnly on the left: {count}    Only on the right: {only_right}\nSkipped folders, links or unavailable items: {skipped}{examples}\n\nMissing on the right: {count}{preview}"
    );
    Ok(Comparison {
        summary,
        copy_right,
        versions,
        left,
        folders,
    })
}

// Windows copies retain alternate data streams, including download-zone
// information. Never use a replace-existing flag on either operation.
#[cfg(windows)]
fn stage_copy(path: &Path, _source: &File, stage: &Path, cancel: &AtomicBool) -> io::Result<()> {
    use windows::{
        Win32::{Foundation::HANDLE, Storage::FileSystem::*},
        core::HSTRING,
    };
    unsafe extern "system" fn progress(
        _: i64,
        _: i64,
        _: i64,
        _: i64,
        _: u32,
        _: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _: HANDLE,
        _: HANDLE,
        state: *const core::ffi::c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        // SAFETY: CopyFileExW runs synchronously. The shared cancellation
        // flag provided below remains live throughout this callback.
        if unsafe { &*state.cast::<AtomicBool>() }.load(Ordering::Relaxed) {
            PROGRESS_CANCEL
        } else {
            PROGRESS_CONTINUE
        }
    }
    let result = unsafe {
        CopyFileExW(
            &HSTRING::from(path),
            &HSTRING::from(stage),
            Some(progress),
            Some(std::ptr::from_ref(cancel).cast()),
            None,
            COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_COPY_SYMLINK,
        )
    };
    if result.is_err() {
        running(cancel)?;
    }
    result.map_err(Into::into)
}

#[cfg(windows)]
fn publish(stage: &Path, dest: &Path) -> io::Result<()> {
    use windows::{Win32::Storage::FileSystem::*, core::HSTRING};
    unsafe {
        MoveFileExW(
            &HSTRING::from(stage),
            &HSTRING::from(dest),
            MOVEFILE_WRITE_THROUGH,
        )
    }?;
    Ok(())
}

#[cfg(unix)]
fn stage_copy(
    _path: &Path,
    mut source: &File,
    stage: &Path,
    cancel: &AtomicBool,
) -> io::Result<()> {
    use std::io::Write;
    let mut file = File::create_new(stage)?;
    let mut buf = vec![0; CHUNK];
    loop {
        running(cancel)?;
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
    }
    file.sync_all()
}

#[cfg(unix)]
fn publish(stage: &Path, dest: &Path) -> io::Result<()> {
    fs::hard_link(stage, dest)
}

fn copy_one(path: &Path, version: &Stamp, dest: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let source = open(path, false)?;
    if stamp(&source)? != *version {
        return Err(changed());
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let scratch = dest
        .parent()
        .ok_or_else(changed)?
        .join(format!(".odyssey-copy-{}-{nonce}", std::process::id()));
    fs::create_dir(&scratch)?;
    let stage = scratch.join("payload");
    let result = (|| {
        let _pin = open(&scratch, true)?;
        stage_copy(path, &source, &stage, cancel)?;
        let staged = stamp(&open(&stage, false)?)?;
        let published = (|| {
            if staged.len != version.len || stamp(&source)? != *version {
                return Err(changed());
            }
            running(cancel)?;
            publish(&stage, dest)
        })();
        // A failed exclusive create can mean a stranger owns the name.
        // Clean up only after staging succeeded and its identity still matches.
        if (cfg!(unix) || published.is_err())
            && open(&stage, false)
                .and_then(|f| stamp(&f))
                .is_ok_and(|s| s == staged)
        {
            let _ = fs::remove_file(&stage);
        }
        published
    })();
    let _ = fs::remove_dir(&scratch);
    result
}

pub fn copy_missing(
    plan: &Comparison,
    destination: &Path,
    cancel: &AtomicBool,
) -> io::Result<usize> {
    running(cancel)?;
    let destination = std::path::absolute(destination)?;
    let a = open(&plan.left, true)?;
    let b = open(&destination, true)?;
    if [id(&a)?, id(&b)?] != plan.folders || plan.versions.len() != plan.copy_right.len() {
        return Err(changed());
    }
    // Refuse an outdated review before any write. Publication also handles
    // a later collision without overwriting the file that won the race.
    for (path, version) in plan.copy_right.iter().zip(&plan.versions) {
        running(cancel)?;
        if path.parent() != Some(plan.left.as_path()) || stamp(&open(path, false)?)? != *version {
            return Err(changed());
        }
        missing(&destination.join(path.file_name().ok_or_else(changed)?))?;
    }
    for (done, (path, version)) in plan.copy_right.iter().zip(&plan.versions).enumerate() {
        let dest = destination.join(path.file_name().ok_or_else(changed)?);
        running(cancel)
            .and_then(|()| copy_one(path, version, &dest, cancel))
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("Copied {done} of {} files. {e}", plan.copy_right.len()),
                )
            })?;
    }
    Ok(plan.copy_right.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(test: impl FnOnce(&Path, &Path)) {
        let root = std::env::temp_dir().join(format!(
            "Odyssey diff Ω-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        test(&left, &right);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compares_every_byte_and_only_copies_absent_regular_files() {
        fixture(|l, r| {
            let cancel = AtomicBool::new(false);
            let mut bytes = vec![0x32; CHUNK * 2 + 1];
            for root in [l, r] {
                fs::create_dir(root.join("folder")).unwrap();
                fs::write(root.join("folder/child"), b"nested").unwrap();
                fs::write(root.join("same"), &bytes).unwrap();
                fs::write(root.join("different"), &bytes).unwrap();
            }
            *bytes.last_mut().unwrap() = 0x33;
            fs::write(l.join("different"), &bytes).unwrap();
            let source = l.join("Résumé 1.txt");
            fs::write(&source, &bytes).unwrap();
            fs::write(r.join("sentinel"), b"preserve").unwrap();
            fs::write(l.join("conflict"), b"blocked").unwrap();
            fs::create_dir(r.join("conflict")).unwrap();
            let plan = compare(l, r, &cancel).unwrap();
            assert_eq!(plan.copy_right, std::slice::from_ref(&source));
            assert!(
                plan.summary.contains("Identical: 1    Different: 1"),
                "{}",
                plan.summary
            );
            assert!(plan.summary.contains("Only on the right: 1"));
            assert_eq!(copy_missing(&plan, r, &cancel).unwrap(), 1);
            assert_eq!(fs::read(source).unwrap(), bytes);
            assert_eq!(fs::read(r.join("Résumé 1.txt")).unwrap(), bytes);
            assert_eq!(fs::read(r.join("sentinel")).unwrap(), b"preserve");
            assert_ne!(fs::read(r.join("different")).unwrap(), bytes);
            assert!(r.join("conflict").is_dir());
            assert!(copy_missing(&plan, r, &cancel).is_err());
        });
    }

    #[test]
    fn late_collisions_block_the_entire_preflight() {
        fixture(|l, r| {
            let flag = AtomicBool::new(false);
            fs::write(l.join("a"), b"copy").unwrap();
            fs::write(l.join("b"), b"copy").unwrap();
            let plan = compare(l, r, &flag).unwrap();
            fs::write(r.join("b"), b"preserve").unwrap();
            assert!(copy_missing(&plan, r, &flag).is_err());
            assert!(!r.join("a").try_exists().unwrap());
            assert_eq!(fs::read(r.join("b")).unwrap(), b"preserve");
            assert!(publish(&l.join("b"), &r.join("b")).is_err());
            assert_eq!(fs::read(r.join("b")).unwrap(), b"preserve");
        });
    }

    #[test]
    fn changes_before_approval_invalidate_plan() {
        fixture(|l, r| {
            let flag = AtomicBool::new(false);
            fs::write(l.join("a"), b"copy").unwrap();
            let plan = compare(l, r, &flag).unwrap();
            fs::write(l.join("a"), b"changed").unwrap();
            assert!(copy_missing(&plan, r, &flag).is_err());
            let plan = compare(l, r, &flag).unwrap();
            fs::rename(r, r.with_file_name("old")).unwrap();
            fs::create_dir(r).unwrap();
            assert!(copy_missing(&plan, r, &flag).is_err());
            assert!(!r.join("a").try_exists().unwrap());
        });
    }

    #[test]
    fn rejects_overlap_and_cancelled_jobs() {
        fixture(|l, r| {
            let flag = AtomicBool::new(false);
            fs::write(l.join("a"), b"copy").unwrap();
            assert!(compare(l, l, &flag).is_err());
            assert!(compare(l, l.parent().unwrap(), &flag).is_err());
            let plan = compare(l, r, &flag).unwrap();
            flag.store(true, Ordering::Relaxed);
            assert_eq!(
                compare(l, r, &flag).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert_eq!(
                copy_missing(&plan, r, &flag).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert_eq!(fs::read_dir(r).unwrap().count(), 0);
        });
    }

    #[cfg(unix)]
    #[test]
    fn ignores_source_links_and_never_follows_a_dangling_destination() {
        fixture(|l, r| {
            std::os::unix::fs::symlink("absent", l.join("skip")).unwrap();
            std::os::unix::fs::symlink("absent", r.join("block")).unwrap();
            fs::write(l.join("block"), b"data").unwrap();
            assert!(
                compare(l, r, &AtomicBool::new(false))
                    .unwrap()
                    .copy_right
                    .is_empty()
            );
        });
    }
}
