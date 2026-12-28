//! File actions for the custom Windows view. Call Shell entry points from an
//! OLE-initialized STA, with no outstanding mutable borrow of the window.
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr, slice,
    sync::{Arc, Mutex},
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            Com::*,
            DataExchange::*,
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Memory::*,
            Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE},
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{Error, HRESULT, PCWSTR, Ref, Result, implement, s, w},
};

fn invalid(message: &str) -> Error {
    Error::new(E_INVALIDARG, message)
}

fn wide(value: &OsStr) -> Result<Vec<u16>> {
    let mut value = value.encode_wide().collect::<Vec<_>>();
    if value.contains(&0) {
        return Err(invalid("The path contains a null character."));
    }
    value.push(0);
    Ok(value)
}

fn path(value: &Path) -> Result<Vec<u16>> {
    if !value.is_absolute() {
        return Err(invalid("Choose a folder or file with an absolute path."));
    }
    wide(value.as_os_str())
}

fn invoke(hwnd: HWND, target: PCWSTR, verb: PCWSTR) -> Result<()> {
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI,
        hwnd,
        lpVerb: verb,
        lpFile: target,
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

pub fn open(hwnd: HWND, file: &Path) -> Result<()> {
    let target = path(file)?;
    invoke(hwnd, PCWSTR(target.as_ptr()), PCWSTR::null())
}

pub fn open_with(hwnd: HWND, file: &Path) -> Result<()> {
    let target = path(file)?;
    let options = OPENASINFO {
        pcszFile: PCWSTR(target.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_EXEC,
    };
    unsafe { SHOpenWithDialog(Some(hwnd), &options) }
}

pub fn copy_paths(hwnd: HWND, paths: &[PathBuf]) -> Result<()> {
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let mut lines = Vec::<u16>::new();
    for (n, path) in paths.iter().enumerate() {
        if n > 0 {
            lines.extend_from_slice(&[13, 10])
        }
        lines.extend(path.as_os_str().encode_wide());
    }
    lines.push(0);
    let guard = Clipboard::acquire(hwnd)?;
    unsafe {
        EmptyClipboard()?;
        guard.set(
            CF_UNICODETEXT.0 as u32,
            &[],
            slice::from_raw_parts(lines.as_ptr().cast(), size_of_val(lines.as_slice())),
        )
    }
}

pub fn properties(hwnd: HWND, file: &Path) -> Result<()> {
    let target = path(file)?;
    invoke(hwnd, PCWSTR(target.as_ptr()), w!("properties"))
}

pub fn show_trash(hwnd: HWND) -> Result<()> {
    if let Some(bin) = local_trash() {
        return open(hwnd, &bin);
    }
    invoke(hwnd, w!("shell:RecycleBinFolder"), w!("open"))
}

fn child(folder: &Path, name: &str) -> Result<PathBuf> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if !folder.is_absolute()
        || name.is_empty()
        || name.ends_with([' ', '.'])
        || device
        || name.chars().any(|c| c < ' ' || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(invalid(
            "Choose a valid Windows name without a path or trailing space or dot.",
        ));
    }
    Ok(folder.join(name))
}

pub fn create_folder(folder: &Path, name: &str) -> Result<PathBuf> {
    let dest = child(folder, name)?;
    fs::create_dir(&dest)?;
    Ok(dest)
}

// MoveFileEx without REPLACE_EXISTING or COPY_ALLOWED gives a same-volume
// rename that refuses a destination created between validation and the call.
fn relocate(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (path(from)?, path(to)?);
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
}

pub fn rename(source: &Path, name: &str) -> Result<PathBuf> {
    let parent = source
        .parent()
        .ok_or_else(|| invalid("Cannot rename a drive."))?;
    let dest = child(parent, name)?;
    if source != dest {
        relocate(source, &dest)?;
    }
    Ok(dest)
}

struct Clipboard;
impl Clipboard {
    fn acquire(hwnd: HWND) -> Result<Self> {
        unsafe { OpenClipboard(Some(hwnd))? };
        Ok(Self)
    }

    fn set(&self, format: u32, prefix: &[u8], bytes: &[u8]) -> Result<()> {
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, prefix.len() + bytes.len())?;
            let dest = GlobalLock(mem);
            if dest.is_null() {
                let err = Error::from_thread();
                let _ = GlobalFree(Some(mem));
                return Err(err);
            }
            let dest = dest.cast::<u8>();
            ptr::copy_nonoverlapping(prefix.as_ptr(), dest, prefix.len());
            ptr::copy_nonoverlapping(bytes.as_ptr(), dest.add(prefix.len()), bytes.len());
            let _ = GlobalUnlock(mem);
            // Ownership changes only on success.
            if let Err(err) = SetClipboardData(format, Some(HANDLE(mem.0))) {
                let _ = GlobalFree(Some(mem));
                return Err(err);
            }
        }
        Ok(())
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn effect_format() -> Result<u32> {
    let format = unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) };
    if format == 0 {
        Err(Error::from_thread())
    } else {
        Ok(format)
    }
}

fn multi_string(paths: &[PathBuf]) -> Result<Vec<u16>> {
    if paths.is_empty() {
        return Err(invalid("Select at least one item."));
    }
    let mut data = Vec::new();
    for item in paths {
        let start = data.len();
        data.extend(item.as_os_str().encode_wide());
        // SHFileOperation interprets wildcards. Never accept patterns, device
        // paths, or embedded terminators from another clipboard owner.
        if !item.is_absolute()
            || item.file_name().is_none()
            || data[start..].iter().any(|ch| matches!(*ch, 0 | 42 | 63))
            || matches!(item.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::DeviceNS(_)))
        {
            return Err(invalid("Select absolute file paths without wildcards."));
        }
        data.push(0);
    }
    data.push(0);
    Ok(data)
}

pub fn clipboard(hwnd: HWND, paths: &[PathBuf], cut: bool) -> Result<()> {
    let names = multi_string(paths)?;
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    // DROPFILES has no padding. Copy the header and name list directly
    // into a single clipboard allocation, with no second list buffer.
    let (prefix, text) = unsafe {
        (
            slice::from_raw_parts(ptr::from_ref(&header).cast::<u8>(), size_of::<DROPFILES>()),
            slice::from_raw_parts(names.as_ptr().cast::<u8>(), 2 * names.len()),
        )
    };
    let format = effect_format()?;
    let effect = if cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let guard = Clipboard::acquire(hwnd)?;
    unsafe {
        EmptyClipboard()?;
    }
    guard.set(CF_HDROP.0 as u32, prefix, text)?;
    guard.set(format, &[], &effect.0.to_le_bytes())
}

pub(crate) fn read_drop(hwnd: HWND) -> Result<(Vec<PathBuf>, bool, u32)> {
    let _guard = Clipboard::acquire(hwnd)?;
    let mut files = Vec::new();
    let format = effect_format()?;
    unsafe {
        let h = GetClipboardData(CF_HDROP.0 as u32)
            .map_err(|_| invalid("Copy or cut files before pasting."))?;
        let drop = HDROP(h.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let mut buf = Vec::new();
        for index in 0..count {
            let len = DragQueryFileW(drop, index, None);
            if !(1..=32767).contains(&len) {
                return Err(invalid("Invalid file list on clipboard."));
            }
            buf.resize(len as usize + 1, 0);
            if DragQueryFileW(drop, index, Some(&mut buf)) != len {
                return Err(invalid("Could not read all clipboard paths."));
            }
            files.push(PathBuf::from(OsString::from_wide(&buf[..len as usize])));
        }
        let mut cut = false;
        if let Ok(h) = GetClipboardData(format) {
            let mem = HGLOBAL(h.0);
            if GlobalSize(mem) >= 4 {
                let data = GlobalLock(mem);
                if !data.is_null() {
                    cut = ptr::read_unaligned(data.cast::<u32>()) == DROPEFFECT_MOVE.0;
                    let _ = GlobalUnlock(mem);
                }
            }
        }
        Ok((files, cut, GetClipboardSequenceNumber()))
    }
}

#[cfg(test)]
pub fn paste(hwnd: HWND, folder: &Path) -> Result<()> {
    paste_drop(hwnd, folder, read_drop(hwnd)?)
}

pub fn paste_drop(
    hwnd: HWND,
    folder: &Path,
    (files, cut, sequence): (Vec<PathBuf>, bool, u32),
) -> Result<()> {
    let label = if cut {
        "Move from clipboard"
    } else {
        "Copy from clipboard"
    };
    let job = crate::desktop::journal::Journal::begin(label, &files, Some(folder))?;
    transfer(hwnd, &files, folder, cut)?;
    job.finish()?;
    if cut
        && sequence != 0
        && let Ok(_guard) = Clipboard::acquire(hwnd)
    {
        unsafe {
            if GetClipboardSequenceNumber() == sequence {
                let _ = EmptyClipboard();
            }
        }
    }
    Ok(())
}

pub fn transfer(hwnd: HWND, paths: &[PathBuf], folder: &Path, cut: bool) -> Result<()> {
    if !folder.is_dir() {
        return Err(invalid("The destination folder is unavailable."));
    }
    let from = multi_string(paths)?;
    let mut to = path(folder)?;
    to.push(0);
    let duplicate = paths.iter().all(|p| p.parent() == Some(folder));
    if cut && duplicate {
        return Ok(());
    }
    if paths.iter().any(|p| folder.starts_with(p)) {
        return Err(invalid("Cannot put a folder inside itself."));
    }
    let mut flags = FOF_ALLOWUNDO | FOF_NO_CONNECTED_ELEMENTS;
    if duplicate {
        flags |= FOF_RENAMEONCOLLISION;
    }
    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: if cut { FO_MOVE } else { FO_COPY },
        pFrom: PCWSTR(from.as_ptr()),
        pTo: PCWSTR(to.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    transfer_result(code, op.fAnyOperationsAborted.as_bool())
}

fn transfer_result(code: i32, aborted: bool) -> Result<()> {
    if aborted {
        return Err(Error::new(
            E_FAIL,
            "Transfer interrupted. Some items may already have moved or copied. Check both locations before retrying.",
        ));
    }
    if code != 0 {
        return Err(Error::new(
            E_FAIL,
            format!("Windows could not complete the transfer ({code}). Check both locations."),
        ));
    }
    Ok(())
}

// Keep only native identifiers and paths, never COM interfaces, between
// separate worker apartments. The Shell's opaque PIDL identifies one recycle
// entry even if the same path was recycled several times.
#[derive(Clone, Debug)]
pub struct Undo {
    items: Vec<PathBuf>,
    parents: Vec<Identity>,
    _pins: Arc<Vec<File>>,
    originals: Vec<Identity>,
    entries: Vec<Recycled>,
    warning: Option<String>,
}

struct Receipts {
    entries: Vec<Option<Recycled>>,
    interrupted: bool,
}

impl Undo {
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    // An interrupted operation can still supply exact Undo receipts. Never
    // guess the identity of a missing entry or apply another item's receipt.
    fn from_receipts(
        paths: &[PathBuf],
        pins: Arc<Vec<File>>,
        mut originals: Vec<Identity>,
        mut parents: Vec<Identity>,
        receipts: Receipts,
    ) -> Result<Self> {
        let mut items = Vec::new();
        let mut entries = Vec::new();
        for (i, entry) in receipts.entries.into_iter().enumerate() {
            if let Some(entry) = entry {
                parents.swap(i, items.len());
                originals.swap(i, items.len());
                items.push(paths[i].clone());
                entries.push(entry);
            }
        }
        if items.is_empty() {
            return Err(Error::new(
                E_FAIL,
                "No Undo receipts were returned. Check Trash and the original locations.",
            ));
        }
        parents.truncate(items.len());
        originals.truncate(items.len());
        let warning = (receipts.interrupted || items.len() != paths.len()).then(||
            format!("Trash needs review. Undo covers {} of {} requested items. Check Trash and the original locations.", items.len(),paths.len()));
        Ok(Self {
            items,
            originals,
            parents,
            entries,
            _pins: pins,
            warning,
        })
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.items
    }
}

#[derive(Clone, Debug)]
enum Recycled {
    Windows(Vec<u8>),
    Local { saved: PathBuf, receipt: Identity },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity(u32, u64, u64);

pub(crate) fn identity(path: &Path, follow: bool) -> Result<Identity> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS.0
        | if follow {
            0
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT.0
        };
    let file = File::options()
        .access_mode(0)
        .custom_flags(flags)
        .open(path)?;
    let mut id = handle_identity(&file)?;
    // Wine derives some directory "creation times" from modification
    // times. Keeping the directory open pins its inode across Undo.
    if follow && wine() {
        id.2 = 0;
    }
    Ok(id)
}

fn pin_parents(paths: &[PathBuf]) -> Result<Arc<Vec<File>>> {
    let mut handles = Vec::new();
    if wine() {
        let mut seen = std::collections::HashSet::new();
        for source in paths {
            let folder = parent(source)?;
            if seen.insert(folder) {
                handles.push(
                    File::options()
                        .access_mode(0)
                        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                        .open(folder)?,
                );
            }
        }
    }
    Ok(Arc::new(handles))
}

pub(crate) fn handle_identity(file: &File) -> Result<Identity> {
    raw_identity(HANDLE(file.as_raw_handle()))
}

fn raw_identity(handle: HANDLE) -> Result<Identity> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(handle, &mut info)?;
    }
    Ok(Identity(
        info.dwVolumeSerialNumber,
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        u64::from(info.ftCreationTime.dwHighDateTime) << 32
            | u64::from(info.ftCreationTime.dwLowDateTime),
    ))
}

// The output handle comes from the synchronous Windows copy itself. Capture
// its file number while live and verify the destination volume separately.
// Some providers omit progress calls,
// in which case the copy remains valid but must not be advertised as undoable.
pub(crate) fn copy_new(source: &Path, dest: &Path) -> Result<Option<Identity>> {
    unsafe extern "system" fn receipt(
        _: i64,
        _: i64,
        _: i64,
        _: i64,
        _: u32,
        _: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _: HANDLE,
        out: HANDLE,
        data: *const core::ffi::c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        if let Ok(id) = raw_identity(out) {
            // The pointer is a reference to the AtomicU64 in this stack frame.
            // CopyFileExW completes callbacks before returning.
            unsafe { &*data.cast::<std::sync::atomic::AtomicU64>() }
                .store(id.1, std::sync::atomic::Ordering::Relaxed);
        }
        PROGRESS_QUIET
    }
    let file_id = std::sync::atomic::AtomicU64::new(0);
    let parent_folder = parent(dest)?;
    let folder = identity(parent_folder, true)?;
    let from = path(source)?;
    let to = path(dest)?;
    unsafe {
        CopyFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            Some(receipt),
            Some(ptr::from_ref(&file_id).cast()),
            None,
            COPY_FILE_FAIL_IF_EXISTS,
        )?;
    }
    let index = file_id.load(std::sync::atomic::Ordering::Relaxed);
    Ok(identity(dest, false).ok().filter(|id| {
        index != 0
            && id.1 == index
            && id.0 == folder.0
            && identity(parent_folder, true).ok() == Some(folder)
    }))
}

fn parent(file: &Path) -> Result<&Path> {
    file.parent()
        .filter(|_| file.is_absolute() && file.file_name().is_some())
        .ok_or_else(|| invalid("Cannot move a drive to Trash."))
}

pub(crate) fn wine() -> bool {
    unsafe {
        GetModuleHandleW(w!("ntdll.dll"))
            .is_ok_and(|ntdll| GetProcAddress(ntdll, s!("wine_get_version")).is_some())
    }
}

fn wine_bin() -> Result<PathBuf> {
    let folder = unsafe {
        let name = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        path
    };
    let bin = folder.join("Odyssey").join("Trash");
    fs::create_dir_all(&bin)?;
    Ok(bin)
}

pub fn local_trash() -> Option<PathBuf> {
    if wine() { wine_bin().ok() } else { None }
}

// Wine need not implement the Shell's recycle progress callbacks. Give each
// item a private recovery directory and flush its original path BEFORE the
// move. No copy/delete fallback across volumes. Manual recovery works even
// when Odyssey exits between the move and delivery of the Undo token.
fn save_local(bin: &Path, file: &Path, expected: Identity) -> Result<Recycled> {
    let name = file
        .file_name()
        .ok_or_else(|| invalid("Cannot recycle a drive."))?;
    if identity(file, false)? != expected {
        return Err(invalid("The item changed. Review both locations."));
    }
    let real_bin = fs::canonicalize(bin)?;
    let real_file = fs::canonicalize(parent(file)?)?.join(name);
    if real_file.starts_with(&real_bin) || real_bin.starts_with(&real_file) {
        return Err(invalid(
            "Items in Trash and its parent folders cannot be recycled again.",
        ));
    }
    let display = name.to_string_lossy().chars().take(45).collect::<String>();
    let guid = unsafe { CoCreateGuid()? };
    let dir = bin.join(format!("{display} {guid:?}"));
    let content = dir.join("Items");
    fs::create_dir(&dir)?;
    fs::create_dir(&content)?;
    let saved = content.join(name);
    let mut receipt = File::create_new(dir.join("Original path.txt"))?;
    let write = receipt
        .write_all(&receipt_text(file, &dir, expected)?)
        .and_then(|()| receipt.sync_all());
    let record = handle_identity(&receipt)?;
    drop(receipt);
    let result = write.map_err(Error::from).and_then(|()| {
        if identity(file, false)? != expected {
            return Err(invalid("The item changed. Review both locations."));
        }
        relocate(file, &saved)
    });
    if let Err(e) = result {
        let _ = retire_note(&saved, file, record);
        return Err(e);
    }
    Ok(Recycled::Local {
        saved,
        receipt: record,
    })
}

// Keep the first line readable for manual recovery. Match every byte against
// the current payload, original folder and receipt directory before offering
// recovery. Neither the note nor a pending job ever authorizes a move.
fn receipt_text(file: &Path, dir: &Path, item: Identity) -> Result<Vec<u8>> {
    let Identity(a, b, c) = item;
    let Identity(d, e, f) = identity(parent(file)?, true)?;
    let Identity(g, h, i) = identity(dir, true)?;
    let ids = format!("\r\nOdyssey Trash v2 {a}:{b}:{c} {d}:{e}:{f} {g}:{h}:{i} ");
    Ok(std::iter::once(0xfeff_u16)
        .chain(file.as_os_str().encode_wide())
        .chain(ids.encode_utf16())
        .chain(dir.as_os_str().encode_wide())
        .flat_map(u16::to_le_bytes)
        .collect())
}

fn uncertain() -> Error {
    invalid("This Trash entry cannot be verified. Inspect Items and Original path.txt manually.")
}

// Accept only plain drive paths. Reject device paths, streams, junctions,
// traversal, hidden bidi controls and aliases before displaying a target.
fn guard_folder(folder: &Path) -> Result<Vec<File>> {
    use std::path::{Component, Prefix};
    let mut parts = folder.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(uncertain());
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return Err(uncertain());
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(uncertain());
    }
    let mut cursor = PathBuf::from(format!("{}:\\", drive as char));
    let mut pins = Vec::new();
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(uncertain());
        };
        cursor = child(&cursor, name.to_str().ok_or_else(uncertain)?)?;
        let held = File::options()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(&cursor)?;
        let meta = held.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(uncertain());
        }
        pins.push(held);
    }
    if cursor.as_os_str() != folder.as_os_str() {
        return Err(uncertain());
    }
    Ok(pins)
}

fn recover_selected(
    bin: &Path,
    selected: &Path,
    confirm: impl FnOnce(&Path, &Path) -> bool,
) -> Result<PathBuf> {
    if parent(selected)? != bin {
        return Err(uncertain());
    }
    let content = selected.join("Items");
    let source_guards = guard_folder(&content)?;
    let receipt = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(selected.join("Original path.txt"))?;
    let meta = receipt.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(uncertain());
    }
    let mut bytes = Vec::new();
    (&receipt).take(131073).read_to_end(&mut bytes)?;
    let units = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect::<Vec<_>>();
    let text = String::from_utf16(&units).map_err(|_| uncertain())?;
    let raw = text
        .strip_prefix('\u{feff}')
        .and_then(|s| s.split_once("\r\n"))
        .ok_or_else(uncertain)?
        .0;
    let dest = PathBuf::from(raw);
    let folder = parent(&dest)?;
    let name = dest
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(uncertain)?;
    if child(folder, name)?.as_os_str() != dest.as_os_str()
        || dest.starts_with(bin)
        || text
            .chars()
            .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(uncertain());
    }
    let dest_guards = guard_folder(folder)?;
    let folder_id = identity(folder, true)?;
    let mut items = fs::read_dir(&content)?;
    let saved = items.next().ok_or_else(uncertain)??.path();
    if items.next().is_some() || saved.file_name() != dest.file_name() {
        return Err(uncertain());
    }
    drop(items);
    let held = File::options()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(&saved)?;
    let item = handle_identity(&held)?;
    let record = handle_identity(&receipt)?;
    let verify = || -> Result<()> {
        if held.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || identity(&saved, false)? != item
            || identity(folder, true)? != folder_id
            || receipt_text(&dest, selected, item)? != bytes
        {
            return Err(uncertain());
        }
        if !matches!(fs::symlink_metadata(&dest),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            return Err(invalid(
                "The original path is occupied or inaccessible. Nothing was replaced.",
            ));
        }
        Ok(())
    };
    verify()?;
    if !confirm(&saved, &dest) {
        return Err(E_ABORT.into());
    }
    verify()?;
    crate::desktop::journal::rename_open(&held, &dest)?;
    if !at_original_location(&dest, folder_id, item) {
        return Err(invalid(
            "The restored item could not be verified. Check both locations.",
        ));
    }
    drop((held, receipt, source_guards, dest_guards));
    let _ = retire_note(&saved, &dest, record);
    Ok(dest)
}

pub fn restore_trashed(hwnd: HWND, selected: &Path) -> Result<PathBuf> {
    if !wine() {
        return Err(uncertain());
    }
    recover_selected(&wine_bin()?, selected, |from, to| {
        let msg = windows::core::HSTRING::from(format!(
            "Restore this item from Trash?\n\nFrom\n{}\n\nTo\n{}\n\nOnly continue if you recognize both locations.",
            from.display(),
            to.display()
        ));
        unsafe {
            MessageBoxW(
                Some(hwnd),
                &msg,
                w!("Odyssey"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            ) == IDYES
        }
    })
}

// Retire only our unchanged receipt. Its handle must still refer to the
// original note, held exclusively while checking bytes and marking it deleted.
fn retire_note(saved: &Path, dest: &Path, receipt: Identity) -> Result<()> {
    let content = parent(saved)?;
    let dir = parent(content)?;
    fs::remove_dir(content)?;
    let note = File::options()
        .access_mode(DELETE.0 | FILE_READ_DATA.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir.join("Original path.txt"))?;
    if handle_identity(&note)? != receipt {
        return Ok(());
    }
    let expected = receipt_text(dest, dir, identity(dest, false)?)?;
    let mut bytes = Vec::new();
    (&note)
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != expected {
        return Ok(());
    }
    let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(note.as_raw_handle()),
            FileDispositionInfo,
            ptr::from_ref(&delete).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )?;
    }
    drop(note);
    fs::remove_dir(dir)?;
    Ok(())
}

fn at_original_location(dest: &Path, folder: Identity, item: Identity) -> bool {
    dest.parent().and_then(|p| identity(p, true).ok()) == Some(folder)
        && identity(dest, false).ok() == Some(item)
}

fn restore_local(
    saved: &Path,
    dest: &Path,
    folder: Identity,
    expected: Identity,
    receipt: Identity,
) -> Result<()> {
    if identity(parent(dest)?, true)? != folder {
        return Err(invalid("The original folder changed. Check Trash."));
    }
    if identity(saved, false)? != expected {
        return Err(invalid("The item in Trash changed. Nothing was replaced."));
    }
    relocate(saved, dest)?;
    if !at_original_location(dest, folder, expected) {
        return Err(invalid(
            "The restored item could not be verified. Check both locations.",
        ));
    }
    let _ = retire_note(saved, dest, receipt);
    Ok(())
}

fn save_batch(
    bin: &Path,
    paths: &[PathBuf],
    originals: &[Identity],
    parents: &[Identity],
) -> Result<Receipts> {
    let mut entries = Vec::with_capacity(paths.len());
    for (file, &expected) in paths.iter().zip(originals) {
        match save_local(bin, file, expected) {
            Ok(entry) => entries.push(Some(entry)),
            Err(e) => {
                let mut partial = false;
                for (i, slot) in entries.iter_mut().enumerate().rev() {
                    let Some(Recycled::Local { saved, receipt }) = slot else {
                        unreachable!()
                    };
                    if restore_local(saved, &paths[i], parents[i], originals[i], *receipt).is_ok() {
                        *slot = None;
                    } else {
                        partial = true;
                        if identity(saved, false).ok() != Some(originals[i]) {
                            *slot = None;
                        }
                    }
                }
                if partial {
                    return Ok(Receipts {
                        entries,
                        interrupted: true,
                    });
                }
                return Err(e);
            }
        }
    }
    Ok(Receipts {
        entries,
        interrupted: false,
    })
}

fn shell_item(pathname: &Path) -> Result<IShellItem> {
    let name = path(pathname)?;
    unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None) }
}

fn operation(hwnd: HWND, flags: FILEOPERATION_FLAGS) -> Result<IFileOperation> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOwnerWindow(hwnd)?;
        op.SetOperationFlags(flags | FOF_NO_CONNECTED_ELEMENTS)?;
        Ok(op)
    }
}

fn perform(op: &IFileOperation) -> Result<()> {
    unsafe {
        if let Err(e) = op.PerformOperations() {
            return Err(Error::new(
                E_FAIL,
                format!(
                    "Windows stopped the operation. Check the source and Recycle Bin for partial changes. {}",
                    e.message()
                ),
            ));
        }
        if op.GetAnyOperationsAborted()?.as_bool() {
            return Err(Error::new(
                E_FAIL,
                "Operation interrupted. Check the source and Trash for partial changes.",
            ));
        }
    }
    Ok(())
}

type Received = Arc<Mutex<Vec<Option<Recycled>>>>;

#[implement(IFileOperationProgressSink)]
struct TrackRecycle {
    index: usize,
    results: Received,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for TrackRecycle_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        // The Shell clears this bit when it would fall back to permanent
        // deletion (for example, unavailable or full Recycle Bin).
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(Error::new(
                E_ABORT,
                "This location cannot recycle the selected item.",
            ));
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        hr: HRESULT,
        recycled: Ref<IShellItem>,
    ) -> Result<()> {
        if hr == S_OK
            && let Some(item) = recycled.as_ref()
        {
            let record = unsafe {
                let pidl = SHGetIDListFromObject(item)?;
                let n = ILGetSize(Some(pidl)) as usize;
                let bytes = slice::from_raw_parts(pidl.cast::<u8>(), n).to_vec();
                CoTaskMemFree(Some(pidl.cast()));
                bytes
            };
            self.results.lock().map_err(|_| Error::from(E_FAIL))?[self.index] =
                Some(Recycled::Windows(record));
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

fn recycle(hwnd: HWND, paths: &[PathBuf]) -> Result<Receipts> {
    // Never use SHFileOperation(FO_DELETE), whose ALLOWUNDO option still
    // permits a permanent delete. The per-item sink vetoes that fallback.
    let op = operation(
        hwnd,
        FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING,
    )?;
    let results = Arc::new(Mutex::new(vec![None; paths.len()]));
    for (index, file) in paths.iter().enumerate() {
        let item = shell_item(file)?;
        let listener: IFileOperationProgressSink = TrackRecycle {
            index,
            results: results.clone(),
        }
        .into();
        unsafe {
            op.DeleteItem(&item, &listener)?;
        }
    }
    let outcome = perform(&op);
    let entries = std::mem::take(&mut *results.lock().map_err(|_| Error::from(E_FAIL))?);
    if entries.iter().all(Option::is_none) {
        outcome.as_ref().map_err(Clone::clone)?;
    }
    Ok(Receipts {
        entries,
        interrupted: outcome.is_err(),
    })
}

pub fn trash(hwnd: HWND, paths: &[PathBuf]) -> Result<Undo> {
    trash_checked(hwnd, paths, None, || Ok(()))
}

pub fn redo(hwnd: HWND, batch: &Undo) -> Result<Undo> {
    trash_checked(hwnd, batch.paths(), Some(batch), || Ok(()))
}

pub(crate) fn trash_checked(
    hwnd: HWND,
    paths: &[PathBuf],
    redo: Option<&Undo>,
    validate: impl FnOnce() -> Result<()>,
) -> Result<Undo> {
    if paths.is_empty() {
        return Err(invalid("Select an item to move to Trash."));
    }
    let pins = pin_parents(paths)?;
    let mut parents = Vec::with_capacity(paths.len());
    let mut originals = Vec::with_capacity(paths.len());
    for file in paths {
        parents.push(identity(parent(file)?, true)?);
        originals.push(identity(file, false)?);
    }
    if let Some(previous) = redo
        && (previous.parents != parents || previous.originals != originals)
    {
        return Err(invalid(
            "The restored files or their locations changed. Redo was cancelled.",
        ));
    }
    let bin = if wine() { Some(wine_bin()?) } else { None };
    let label = if bin.is_some() {
        "Odyssey Trash"
    } else {
        "Recycle Bin"
    };
    let selection = if paths.len() == 1 {
        format!("“{}”", paths[0].file_name().unwrap().to_string_lossy())
    } else {
        format!("{} items", paths.len())
    };
    let message = wide(OsStr::new(&format!("Move {selection} to {label}?")))?;
    if unsafe {
        MessageBoxW(
            Some(hwnd),
            PCWSTR(message.as_ptr()),
            w!("Odyssey"),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    } != IDOK
    {
        return Err(E_ABORT.into());
    }
    for (index, file) in paths.iter().enumerate() {
        if identity(file, false)? != originals[index]
            || identity(parent(file)?, true)? != parents[index]
        {
            return Err(invalid(
                "A selected file or folder changed. Review the selection and try again.",
            ));
        }
    }
    // Undoing a copy or folder creation also checks content/emptiness after
    // the confirmation, before dispatching anything to the Recycle Bin.
    validate()?;
    let entries = if let Some(bin) = bin {
        save_batch(&bin, paths, &originals, &parents)?
    } else {
        recycle(hwnd, paths)?
    };
    Undo::from_receipts(paths, pins, originals, parents, entries)
}

pub fn undo(hwnd: HWND, batch: &mut Undo) -> Result<()> {
    preflight(batch)?;
    let mut attempted = 0;
    let outcome = restore(hwnd, batch, &mut attempted);
    if attempted == 0 {
        return outcome;
    }
    verify_restored(batch, attempted, outcome)
}

fn preflight(batch: &Undo) -> Result<()> {
    for (index, dest) in batch.items.iter().enumerate() {
        if identity(parent(dest)?, true)? != batch.parents[index] {
            return Err(invalid(
                "The original folder changed. Restore manually from Trash.",
            ));
        }
        if let Recycled::Local { saved, .. } = &batch.entries[index]
            && identity(saved, false)? != batch.originals[index]
        {
            return Err(invalid("An item in Trash changed. Nothing was replaced."));
        }
        match fs::symlink_metadata(dest) {
            Ok(_) => {
                return Err(invalid(
                    "An item already has that name. Nothing was replaced.",
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn restore(hwnd: HWND, batch: &Undo, attempted: &mut usize) -> Result<()> {
    let mut restore = None;
    for (index, (dest, item)) in batch.items.iter().zip(&batch.entries).enumerate() {
        match item {
            Recycled::Local { saved, receipt } => {
                restore_local(
                    saved,
                    dest,
                    batch.parents[index],
                    batch.originals[index],
                    *receipt,
                )?;
                *attempted += 1;
            }
            Recycled::Windows(bytes) => {
                // ITEMIDLIST is byte-packed. This is an unmodified private
                // copy of the exact list returned by the Shell, not input
                // from a file, a path search or the clipboard.
                let recycled: IShellItem =
                    unsafe { SHCreateItemFromIDList(bytes.as_ptr().cast())? };
                let folder = shell_item(parent(dest)?)?;
                let name = wide(dest.file_name().unwrap())?;
                if restore.is_none() {
                    restore = Some(operation(hwnd, FOF_RENAMEONCOLLISION)?);
                }
                unsafe {
                    restore.as_ref().unwrap().MoveItem(
                        &recycled,
                        &folder,
                        PCWSTR(name.as_ptr()),
                        None,
                    )?;
                }
            }
        }
    }
    if let Some(op) = restore {
        *attempted = batch.items.len();
        perform(&op)?;
    }
    Ok(())
}

// FOF_RENAMEONCOLLISION deliberately avoids overwrites, but success from
// the Shell may mean a different filename. Verify each original path and
// file ID before exposing Redo. Keep only outstanding receipts on failure.
fn verify_restored(batch: &mut Undo, attempted: usize, outcome: Result<()>) -> Result<()> {
    let total = batch.items.len();
    let mut outstanding = 0;
    for i in 0..total {
        if i >= attempted
            || !at_original_location(&batch.items[i], batch.parents[i], batch.originals[i])
        {
            batch.items.swap(i, outstanding);
            batch.parents.swap(i, outstanding);
            batch.originals.swap(i, outstanding);
            batch.entries.swap(i, outstanding);
            outstanding += 1;
        }
    }
    if outstanding == 0 {
        return Ok(());
    }
    if outstanding == total
        && let Err(e) = outcome
    {
        return Err(e);
    }
    batch.items.truncate(outstanding);
    batch.parents.truncate(outstanding);
    batch.originals.truncate(outstanding);
    batch.entries.truncate(outstanding);
    Err(Error::new(
        E_FAIL,
        format!(
            "Verified {} of {total} restored items. Check Trash and look for renamed files before retrying.",
            total - outstanding
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("Odyssey Ω {:?}", unsafe {
                CoCreateGuid().unwrap()
            }));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn pair(&self) -> (Vec<PathBuf>, Vec<Identity>, Vec<Identity>) {
            let paths = vec![self.0.join("résumé.txt"), self.0.join("Archive")];
            fs::write(&paths[0], b"first").unwrap();
            fs::create_dir(&paths[1]).unwrap();
            fs::write(paths[1].join("data.txt"), b"nested").unwrap();
            let originals = paths.iter().map(|p| identity(p, false).unwrap()).collect();
            let parents = vec![identity(&self.0, true).unwrap(); paths.len()];
            (paths, originals, parents)
        }

        fn batch(&self) -> (PathBuf, Undo) {
            let bin = create_folder(&self.0, "Trash").unwrap();
            let (items, originals, parents) = self.pair();
            let entries = save_batch(&bin, &items, &originals, &parents).unwrap();
            let pins = pin_parents(&items).unwrap();
            (
                bin,
                Undo::from_receipts(&items, pins, originals, parents, entries).unwrap(),
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recycle_sink_refuses_permanent_delete_and_missing_receipts() {
        let results = Arc::new(Mutex::new(vec![None]));
        let listener: IFileOperationProgressSink = TrackRecycle {
            index: 0,
            results: results.clone(),
        }
        .into();
        unsafe {
            let recycle = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
            assert_eq!(listener.PreDeleteItem(0, None).unwrap_err().code(), E_ABORT);
            assert_eq!(
                listener.PreDeleteItem(!recycle, None).unwrap_err().code(),
                E_ABORT
            );
            listener.PreDeleteItem(recycle, None).unwrap();
            listener.PostDeleteItem(recycle, None, S_OK, None).unwrap();
            assert!(results.lock().unwrap()[0].is_none());
        }
    }

    #[test]
    fn typed_names_and_clipboard_do_not_accept_path_patterns() {
        let root = Path::new(r"C:\Files");
        for name in [
            "",
            "..",
            r"..\a",
            "/other",
            "COM9.txt",
            "nul.txt",
            "trailing.",
            "a:stream",
            "*.txt",
            "a?b",
        ] {
            assert!(child(root, name).is_err(), "{name}");
        }
        for file in ["relative", r"C:\*", r"C:\a?.txt", r"C:\", r"C:\folder\.."] {
            assert!(multi_string(&[PathBuf::from(file)]).is_err(), "{file}");
        }
        let inputs = [root.join("Example Ω"), root.join("Note")];
        let list = multi_string(&inputs).unwrap();
        assert_eq!(
            list,
            String::from("C:\\Files\\Example Ω\0C:\\Files\\Note\0\0")
                .encode_utf16()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn interrupted_transfer_is_a_partial_error_even_when_shell_returns_zero() {
        for code in [0, 1223] {
            assert_eq!(transfer_result(code, true).unwrap_err().code(), E_FAIL);
        }
        assert!(transfer_result(0, false).is_ok());
    }

    #[test]
    fn interrupted_trash_keeps_the_matching_receipt_and_warns() {
        let f = Fixture::new();
        let bin = create_folder(&f.0, "Trash").unwrap();
        let (paths, originals, parents) = f.pair();
        let saved = save_local(&bin, &paths[1], originals[1]).unwrap();
        let receipts = Receipts {
            entries: vec![None, Some(saved)],
            interrupted: true,
        };
        let mut batch = Undo::from_receipts(
            &paths,
            pin_parents(&paths).unwrap(),
            originals,
            parents,
            receipts,
        )
        .unwrap();
        assert!(batch.warning().is_some());
        assert_eq!(batch.paths(), &paths[1..]);
        undo(HWND::default(), &mut batch).unwrap();
        assert_eq!(fs::read(&paths[0]).unwrap(), b"first");
        assert_eq!(fs::read(paths[1].join("data.txt")).unwrap(), b"nested");
    }

    #[test]
    fn shell_success_at_an_alternate_name_does_not_grant_redo() {
        let f = Fixture::new();
        let (_, mut batch) = f.batch();
        preflight(&batch).unwrap();
        // Simulate an occupant arriving after preflight and Windows picking
        // an alternate name. The second item reaches its exact target.
        let alternate = f.0.join("Copy");
        fs::write(&batch.items[0], b"occupant").unwrap();
        for (entry, dest) in batch.entries.iter().zip([&alternate, &batch.items[1]]) {
            let Recycled::Local { saved, .. } = entry else {
                unreachable!()
            };
            relocate(saved, dest).unwrap();
        }
        assert!(verify_restored(&mut batch, 2, Ok(())).is_err());
        assert_eq!(batch.paths(), &[f.0.join("résumé.txt")]);
        assert!(redo(HWND::default(), &batch).is_err());
        assert_eq!(fs::read(&batch.items[0]).unwrap(), b"occupant");
        assert_eq!(fs::read(&alternate).unwrap(), b"first");
        assert_eq!(fs::read(f.0.join("Archive/data.txt")).unwrap(), b"nested");
    }

    #[test]
    fn local_undo_collision_after_preflight_only_retries_the_missing_item() {
        let f = Fixture::new();
        let (bin, mut batch) = f.batch();
        preflight(&batch).unwrap();
        let conflict = batch.items[1].clone();
        fs::write(&conflict, b"new occupant").unwrap();
        let mut attempted = 0;
        let result = restore(HWND::default(), &batch, &mut attempted);
        assert!(result.is_err());
        assert_eq!(attempted, 1);
        assert!(verify_restored(&mut batch, attempted, result).is_err());
        assert_eq!(batch.paths(), std::slice::from_ref(&conflict));
        assert_eq!(fs::read(&conflict).unwrap(), b"new occupant");
        rename(&conflict, "spare").unwrap();
        undo(HWND::default(), &mut batch).unwrap();
        assert_eq!(fs::read(f.0.join("résumé.txt")).unwrap(), b"first");
        assert_eq!(fs::read(conflict.join("data.txt")).unwrap(), b"nested");
        assert_eq!(fs::read_dir(bin).unwrap().count(), 0);
    }

    #[test]
    fn create_and_rename_preserve_existing_paths() {
        let f = Fixture::new();
        let (paths, _, _) = f.pair();
        assert!(create_folder(&f.0, "Archive").is_err());
        assert!(rename(&paths[0], "Archive").is_err());
        assert_eq!(fs::read(&paths[0]).unwrap(), b"first");
        let dest = rename(&paths[0], "New Ω.txt").unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"first");
    }

    #[test]
    fn undo_preflights_whole_batch_and_preserves_replacements() {
        let f = Fixture::new();
        let (bin, mut batch) = f.batch();
        fs::write(&batch.items[1], b"new occupant").unwrap();
        assert!(undo(HWND::default(), &mut batch).is_err());
        assert!(!batch.items[0].exists());
        assert_eq!(fs::read(&batch.items[1]).unwrap(), b"new occupant");
        rename(&batch.items[1], "spare").unwrap();
        undo(HWND::default(), &mut batch).unwrap();
        assert_eq!(fs::read(&batch.items[0]).unwrap(), b"first");
        assert_eq!(
            fs::read(batch.items[1].join("data.txt")).unwrap(),
            b"nested"
        );
        assert_eq!(fs::read_dir(bin).unwrap().count(), 0);
        rename(&batch.items[0], "old").unwrap();
        fs::write(&batch.items[0], b"changed").unwrap();
        assert!(redo(HWND::default(), &batch).is_err());
        assert_eq!(fs::read(&batch.items[0]).unwrap(), b"changed");
    }

    #[test]
    fn failed_second_move_restores_first_item_without_losing_data() {
        let f = Fixture::new();
        let bin = create_folder(&f.0, "Trash").unwrap();
        let (items, mut originals, parents) = f.pair();
        originals[1] = originals[0]; // simulate replacement after confirmation
        assert!(save_batch(&bin, &items, &originals, &parents).is_err());
        assert_eq!(fs::read(&items[0]).unwrap(), b"first");
        assert_eq!(fs::read(items[1].join("data.txt")).unwrap(), b"nested");
        assert_eq!(fs::read_dir(bin).unwrap().count(), 0);
    }

    #[test]
    fn trash_survives_exit_before_undo_delivery() {
        const CHILD: &str = "ODYSSEY_TRASH_EXIT_FIXTURE";
        if let Some(dir) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            let file = dir.join("closed.txt");
            assert_eq!(fs::read(&file).unwrap(), b"durable");
            let _token =
                save_local(&dir.join("Trash"), &file, identity(&file, false).unwrap()).unwrap();
            std::process::exit(0);
        }
        let f = Fixture::new();
        let bin = create_folder(&f.0, "Trash").unwrap();
        let dest = f.0.join("closed.txt");
        fs::write(&dest, b"durable").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("trash_survives_exit_before_undo_delivery")
            .env(CHILD, &f.0)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!dest.exists());
        let selected = fs::read_dir(&bin).unwrap().next().unwrap().unwrap().path();
        assert_eq!(
            recover_selected(&bin, &selected, |_, to| to == dest).unwrap(),
            dest
        );
        assert_eq!(fs::read(&dest).unwrap(), b"durable");
    }

    #[test]
    fn restart_refuses_replacement_of_original_parent() {
        let f = Fixture::new();
        let bin = create_folder(&f.0, "Trash").unwrap();
        let dir = create_folder(&f.0, "Parent").unwrap();
        let dest = dir.join("doc");
        fs::write(&dest, b"held").unwrap();
        let Recycled::Local { saved, .. } =
            save_local(&bin, &dest, identity(&dest, false).unwrap()).unwrap()
        else {
            unreachable!()
        };
        rename(&dir, "retained").unwrap();
        fs::create_dir(&dir).unwrap();
        let selected = saved.parent().unwrap().parent().unwrap();
        assert!(recover_selected(&bin, selected, |_, _| panic!()).is_err());
        assert!(!dest.exists());
        assert_eq!(fs::read(&saved).unwrap(), b"held");
    }

    #[test]
    fn restart_recovers_only_the_confirmed_item_without_replacing_a_collision() {
        let f = Fixture::new();
        let (bin, batch) = f.batch();
        let paths = batch.items.clone();
        let dirs = batch
            .entries
            .iter()
            .map(|entry| {
                let Recycled::Local { saved, .. } = entry else {
                    unreachable!()
                };
                saved.parent().unwrap().parent().unwrap().to_owned()
            })
            .collect::<Vec<_>>();
        drop(batch);
        assert_eq!(
            recover_selected(&bin, &dirs[0], |_, _| false)
                .unwrap_err()
                .code(),
            E_ABORT
        );
        assert!(
            recover_selected(&bin, &dirs[0], |_, to| {
                fs::write(to, b"late arrival").unwrap();
                true
            })
            .is_err()
        );
        assert_eq!(fs::read(&paths[0]).unwrap(), b"late arrival");
        rename(&paths[0], "occupied").unwrap();
        for (dir, dest) in dirs.iter().zip(&paths) {
            let result = recover_selected(&bin, dir, |from, to| {
                assert!(from.starts_with(dir.join("Items")));
                assert_eq!(dest, to);
                true
            })
            .unwrap();
            assert_eq!(result, *dest);
        }
        assert_eq!(fs::read(&paths[0]).unwrap(), b"first");
        assert_eq!(fs::read(paths[1].join("data.txt")).unwrap(), b"nested");
        assert_eq!(fs::read_dir(bin).unwrap().count(), 0);
    }

    #[test]
    fn restart_rejects_replaced_payload_wrong_bin_and_damaged_receipt() {
        let f = Fixture::new();
        let (bin, batch) = f.batch();
        let Recycled::Local { saved, .. } = &batch.entries[0] else {
            unreachable!()
        };
        let saved = saved.clone();
        let dir = saved.parent().unwrap().parent().unwrap();
        drop(batch);
        assert!(recover_selected(&f.0, dir, |_, _| panic!()).is_err());
        let original = dir.join("spare");
        relocate(&saved, &original).unwrap();
        fs::write(&saved, b"replacement").unwrap();
        assert!(recover_selected(&bin, dir, |_, _| panic!()).is_err());
        assert_eq!(fs::read(&saved).unwrap(), b"replacement");
        relocate(&saved, &dir.join("replacement")).unwrap();
        relocate(&original, &saved).unwrap();
        fs::write(dir.join("Original path.txt"), b"damaged").unwrap();
        assert!(recover_selected(&bin, dir, |_, _| panic!()).is_err());
        assert_eq!(fs::read(saved).unwrap(), b"first");
    }

    #[test]
    fn changed_trash_content_and_user_edited_note_are_preserved() {
        let f = Fixture::new();
        let (_, mut batch) = f.batch();
        let Recycled::Local { saved, .. } = &batch.entries[1] else {
            unreachable!()
        };
        let saved = &saved.clone();
        let note = saved
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("Original path.txt");
        fs::write(&note, b"edited").unwrap();
        let old = rename(saved, "Original").unwrap();
        fs::write(saved, b"unrelated").unwrap();
        assert!(undo(HWND::default(), &mut batch).is_err());
        assert!(!batch.items[0].exists());
        rename(saved, "spare").unwrap();
        relocate(&old, saved).unwrap();
        undo(HWND::default(), &mut batch).unwrap();
        assert_eq!(fs::read(&note).unwrap(), b"edited");
    }

    #[test]
    #[ignore = "requires a private Windows clipboard and graphical session"]
    fn clipboard_moves_and_copies_unicode_items_in_a_private_session() {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        assert_eq!(
            std::env::var("ODYSSEY_PRIVATE_CLIPBOARD").as_deref(),
            Ok("1")
        );
        unsafe { OleInitialize(None).unwrap() };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("Odyssey test"),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let f = Fixture::new();
        let (files, _, _) = f.pair();
        let copy = create_folder(&f.0, "Copy").unwrap();
        let moved = create_folder(&f.0, "Moved").unwrap();
        for (target, cut) in [(&copy, false), (&moved, true)] {
            clipboard(hwnd, &files, cut).unwrap();
            let (items, move_flag, _) = read_drop(hwnd).unwrap();
            assert_eq!(items, files);
            assert_eq!(move_flag, cut);
            if cut {
                let captured = read_drop(hwnd).unwrap();
                clipboard(hwnd, std::slice::from_ref(&copy), false).unwrap();
                paste_drop(hwnd, target, captured).unwrap();
                assert_eq!(read_drop(hwnd).unwrap().0, std::slice::from_ref(&copy));
            } else {
                paste(hwnd, target).unwrap();
            }
            assert_eq!(fs::read(target.join("résumé.txt")).unwrap(), b"first");
            assert_eq!(
                fs::read(target.join("Archive/data.txt")).unwrap(),
                b"nested"
            );
            assert_eq!(files[0].exists(), !cut);
        }
        unsafe {
            DestroyWindow(hwnd).unwrap();
            OleUninitialize();
        }
    }
}
