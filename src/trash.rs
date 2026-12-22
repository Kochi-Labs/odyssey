mod disposal;
pub(crate) mod review;

use std::{
    ffi::{CStr, CString, OsStr},
    fmt, fs, io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use gtk::{gio, glib::translate::ToGlibPtr, prelude::*};

pub(crate) fn move_to_trash(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    gio::File::for_path(path)
        .trash(gio::Cancellable::NONE)
        .map_err(io::Error::other)
}

#[derive(Debug)]
pub(crate) enum RestoreError {
    Conflict(Conflict),
    Other(io::Error),
}

impl From<io::Error> for RestoreError {
    fn from(value: io::Error) -> Self {
        Self::Other(value)
    }
}

impl fmt::Display for RestoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(clash) => write!(
                formatter,
                "A file already exists at {}",
                clash.occupied.display()
            ),
            Self::Other(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for RestoreError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Generation {
    device: u64,
    inode: u64,
    record: RecordIdentity,
}

// The sidecar describes this Trash record. Its ctime is independent of writes
// to the payload and of renames of other hard links to the same inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecordIdentity {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl From<&fs::Metadata> for RecordIdentity {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

impl Generation {
    pub(crate) fn from_info(info: &gio::FileInfo) -> Option<Self> {
        // The generated &str accessors allocate a NUL-terminated copy on
        // each call. Use static GIO keys for the ordinary per-row path.
        const DEVICE: &CStr = c"unix::device";
        const INODE: &CStr = c"unix::inode";
        let raw = info.to_glib_none().0;
        // SAFETY: the borrowed GFileInfo and static attribute names stay live.
        let (device, inode) = unsafe {
            let has = |name: &CStr| gio::ffi::g_file_info_has_attribute(raw, name.as_ptr()) != 0;
            if !has(DEVICE) || !has(INODE) {
                return None;
            }
            let device = u64::from(gio::ffi::g_file_info_get_attribute_uint32(
                raw,
                DEVICE.as_ptr(),
            ));
            let inode = gio::ffi::g_file_info_get_attribute_uint64(raw, INODE.as_ptr());
            (device, inode)
        };
        let record = record_path(&payload_path(info).ok()?).ok()?;
        Some(Self {
            device,
            inode,
            record: record_identity(&record).ok()?,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Conflict {
    pub occupied: PathBuf,
    folder: Option<Arc<fs::File>>,
    key: PathBuf,
    identity: Generation,
}

impl Conflict {
    pub(crate) fn retry_as(&self, name: &OsStr) -> Result<(), RestoreError> {
        if !is_basename(Path::new(name)) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "Choose a single filename").into(),
            );
        }
        let item = TrashItem::resolve(&self.key)?;
        if item.identity != self.identity {
            return Err(io::Error::other("The item in Trash has changed; select it again").into());
        }
        let destination = self.occupied.with_file_name(name);
        item.publish_to(Some(&self.key), &destination, self.folder.as_ref(), || {})
    }
}

#[derive(Debug)]
pub(crate) struct TrashItem {
    original: PathBuf,
    pub(crate) payload: PathBuf,
    record: PathBuf,
    identity: Generation,
}

fn is_basename(path: &Path) -> bool {
    path.file_name() == Some(path.as_os_str()) && !path.as_os_str().as_bytes().contains(&0)
}

/// GIO's trash::orig-path is a Unix byte string. The generated GString
/// accessor expects UTF-8, which is not required for an original filename.
pub(crate) fn original_path(info: &gio::FileInfo) -> Option<PathBuf> {
    // SAFETY: GIO owns this NUL-terminated attribute while info is alive.
    unsafe {
        let raw = gio::ffi::g_file_info_get_attribute_byte_string(
            info.to_glib_none().0,
            c"trash::orig-path".as_ptr(),
        );
        (!raw.is_null()).then(|| OsStr::from_bytes(CStr::from_ptr(raw).to_bytes()).into())
    }
}

fn payload_path(info: &gio::FileInfo) -> io::Result<PathBuf> {
    info.attribute_string("standard::target-uri")
        .map(|uri| gio::File::for_uri(&uri))
        .filter(|file| file.is_native())
        .and_then(|file| file.path())
        .ok_or_else(|| io::Error::other("Trash did not provide a local payload"))
}

fn record_path(payload: &Path) -> io::Result<PathBuf> {
    // The root backend supplies the actual per-volume payload. Its name
    // can differ from both the display name and the opaque trash:/// key.
    let files = payload
        .parent()
        .filter(|dir| dir.ends_with("files"))
        .ok_or_else(|| io::Error::other("Unsupported Trash storage layout"))?;
    let mut record_name = payload
        .file_name()
        .ok_or(io::ErrorKind::InvalidData)?
        .to_owned();
    record_name.push(".trashinfo");
    Ok(files.with_file_name("info").join(record_name))
}

fn record_identity(record: &Path) -> io::Result<RecordIdentity> {
    let meta = fs::symlink_metadata(record)?;
    if !meta.is_file() {
        return Err(io::Error::other("Trash metadata is not a regular file"));
    }
    Ok(RecordIdentity::from(&meta))
}

impl TrashItem {
    fn resolve(key: &Path) -> io::Result<Self> {
        if !is_basename(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Select a top-level Trash item",
            ));
        }
        let item = gio::File::for_uri("trash:///").child(key);
        let info = item
            .query_info(
                "standard::target-uri,trash::orig-path",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                gio::Cancellable::NONE,
            )
            .map_err(io::Error::other)?;
        let original = original_path(&info)
            .ok_or_else(|| io::Error::other("Trash has no original location for this item"))?;
        if !original.is_absolute()
            || original.file_name().is_none()
            || original
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(io::Error::other(
                "Trash returned an invalid original location",
            ));
        }
        Self::from_payload(original, payload_path(&info)?)
    }

    pub(crate) fn from_payload(original: PathBuf, payload: PathBuf) -> io::Result<Self> {
        let record = record_path(&payload)?;
        let meta = fs::symlink_metadata(&payload)?;
        let identity = Generation {
            device: meta.dev(),
            inode: meta.ino(),
            record: record_identity(&record)?,
        };
        Ok(Self {
            original,
            payload,
            record,
            identity,
        })
    }

    pub(crate) fn undo(&self, destination: &Path, committed: impl FnOnce()) -> io::Result<()> {
        // The payload can be the same inode after an external restore and
        // second move to Trash. The sidecar must still be the original one.
        if record_identity(&self.record)? != self.identity.record {
            return Err(io::Error::other("The Trash record has changed"));
        }
        self.publish_to(None, destination, None, committed)
            .map_err(|error| match error {
                RestoreError::Other(error) => error,
                RestoreError::Conflict(_) => io::ErrorKind::AlreadyExists.into(),
            })
    }

    fn publish(&self, key: &Path, destination: &Path) -> Result<(), RestoreError> {
        self.publish_to(Some(key), destination, None, || {})
    }

    fn publish_to(
        &self,
        key: Option<&Path>,
        destination: &Path,
        folder: Option<&Arc<fs::File>>,
        committed: impl FnOnce(),
    ) -> Result<(), RestoreError> {
        // If the sidecar cannot be removed, keep a recoverable pair in Trash.
        // Recheck the real removal result below in case permissions change.
        let info_dir = self
            .record
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        let info_dir = CString::new(info_dir.as_os_str().as_bytes()).map_err(io::Error::from)?;
        // SAFETY: the NUL-terminated directory path is live for the entire call.
        if unsafe {
            libc::faccessat(
                libc::AT_FDCWD,
                info_dir.as_ptr(),
                libc::W_OK | libc::X_OK,
                libc::AT_EACCESS,
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let source = CString::new(self.payload.as_os_str().as_bytes()).map_err(io::Error::from)?;
        // GVfs restores via GLocalFile's separate existence check and rename.
        // Combine both into one kernel operation, including for symlinks and
        // directories. A filesystem without no-replace rename must fail closed.
        let rename = || -> io::Result<()> {
            let (dirfd, target) = if let Some(folder) = folder {
                let path = destination
                    .parent()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
                let held = folder.metadata()?;
                let current = fs::metadata(path)?;
                if (held.dev(), held.ino()) != (current.dev(), current.ino()) {
                    return Err(io::Error::other(
                        "The destination folder changed. Choose it again.",
                    ));
                }
                let trash_root = self
                    .record
                    .parent()
                    .and_then(Path::parent)
                    .ok_or_else(|| io::Error::other("Unsupported Trash storage layout"))?;
                let actual = fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd()))?;
                if actual.starts_with(fs::canonicalize(trash_root)?) {
                    return Err(io::Error::other(
                        "Choose a destination outside the Trash storage folder",
                    ));
                }
                let name = destination
                    .file_name()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
                (folder.as_raw_fd(), name)
            } else {
                (libc::AT_FDCWD, destination.as_os_str())
            };
            let dest = CString::new(target.as_bytes()).map_err(io::Error::from)?;
            // Recheck after any annotation scan. A second Trash operation
            // may have reused the same name, even for the same inode.
            let current = fs::symlink_metadata(&self.payload)?;
            if (current.dev(), current.ino()) != (self.identity.device, self.identity.inode)
                || record_identity(&self.record)? != self.identity.record
            {
                return Err(io::Error::other(
                    "The item in Trash has changed; select it again",
                ));
            }
            // SAFETY: both C strings and the optional pinned folder stay live.
            if unsafe {
                libc::renameat2(
                    libc::AT_FDCWD,
                    source.as_ptr(),
                    dirfd,
                    dest.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        // Undo and ordinary Restore return to the URI already in the note.
        let result = if key.is_some() && destination != self.original {
            crate::places::library::track_restore(
                &self.original,
                &self.payload,
                destination,
                rename,
            )
        } else {
            rename()
        };
        if let Err(error) = result {
            if error.kind() == io::ErrorKind::AlreadyExists
                && let Some(key) = key
            {
                return Err(RestoreError::Conflict(Conflict {
                    occupied: destination.into(),
                    folder: folder.cloned(),
                    key: key.into(),
                    identity: self.identity,
                }));
            }
            return Err(error.into());
        }
        // The .trashinfo entry reserves the payload name while restoring.
        // Remove only the record we read. Publication is the commit point;
        // a stale sidecar must never trigger a retry of the completed move.
        committed();
        let cleanup = match fs::symlink_metadata(&self.record) {
            Ok(meta) if RecordIdentity::from(&meta) == self.identity.record => {
                fs::remove_file(&self.record)
            }
            Ok(_) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = cleanup
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(io::Error::other(format!(
                "Restored to {}, but the old Trash record could not be cleaned up: {error}",
                destination.display(),
            ))
            .into());
        }
        Ok(())
    }
}

fn selected_item(key: &Path, expected: Generation) -> Result<TrashItem, RestoreError> {
    let item = TrashItem::resolve(key)?;
    if item.identity != expected {
        return Err(
            io::Error::other("The selected Trash item has changed; select it again").into(),
        );
    }
    Ok(item)
}

pub(crate) fn restore_selected(key: &Path, expected: Generation) -> Result<(), RestoreError> {
    let item = selected_item(key, expected)?;
    item.publish(key, &item.original)
}

pub(crate) fn restore_to(
    key: &Path,
    expected: Generation,
    folder: &Path,
) -> Result<(), RestoreError> {
    let item = selected_item(key, expected)?;
    let pinned = fs::File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(folder)?;
    let name = item
        .original
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    item.publish_to(
        Some(key),
        &folder.join(name),
        Some(&Arc::new(pinned)),
        || {},
    )
}

/// Capture precisely the top-level records covered by the upcoming confirmation,
/// including items hidden by the current view. A later arrival needs a new confirmation.
pub(crate) fn disposal_snapshot() -> io::Result<Vec<(PathBuf, Option<Generation>)>> {
    let entries = gio::File::for_uri("trash:///")
        .enumerate_children(
            "standard::name,standard::target-uri,unix::device,unix::inode",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .map_err(io::Error::other)?;
    let mut items = Vec::new();
    while let Some(info) = entries
        .next_file(gio::Cancellable::NONE)
        .map_err(io::Error::other)?
    {
        items.push((info.name(), Generation::from_info(&info)));
    }
    Ok(items)
}

pub(crate) fn discard(key: &Path, expected: Option<Generation>) -> io::Result<()> {
    let expected =
        expected.ok_or_else(|| io::Error::other("Could not verify the selected Trash record"))?;
    let item = TrashItem::resolve(key)?;
    if item.identity != expected {
        return Err(io::Error::other(
            "The Trash record changed. Select it again.",
        ));
    }
    disposal::Confirmed::pin(item)?.discard()
}

#[cfg(test)]
mod tests;
