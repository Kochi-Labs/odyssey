//! Explicit, per-user application and action pack approvals.
//! Only these menu commands touch disk, the registry or the selected program.
mod packs;

pub(super) fn manage_packs(app: &super::App, pos: super::Pos) -> Result<()> {
    packs::manage(app, pos)
}

pub(super) fn run_pack(app: &super::App, pos: super::Pos, paths: &[PathBuf]) -> Result<()> {
    packs::run(app, pos, paths)
}
use std::{
    fs::File,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{Com::*, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

fn invalid(message: &str) -> Error {
    Error::new(E_INVALIDARG, message)
}

// Hash only on approval or explicit launch. Stream the pinned handle.
fn digest(mut file: &File) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn bad_path() -> Error {
    invalid("Choose a local file on a fixed drive, without shortcuts or junctions.")
}
fn device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "AUX" | "PRN" | "NUL" | "CON" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn validate(path: &Path, app: bool) -> Result<&str> {
    let text = path.to_str().ok_or_else(bad_path)?;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(bad_path());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_))
        || !path.is_absolute()
        || !text[2..].starts_with('\\')
        || text.len() > 1024
        || text
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || text[3..].split('\\').any(|s| {
            s.is_empty()
                || device(s)
                || s.ends_with(['.', ' '])
                || s.contains([':', '/', '"', '?', '*', '<', '>', '|'])
        })
    {
        return Err(bad_path());
    }
    if app
        && !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("Choose an installed Windows application (.exe)."));
    }
    Ok(text)
}

// Hold each directory against renames and prohibit replacing or writing the
// executable until CreateProcess has opened it. Reject redirects and recalls.
struct Pinned {
    _dirs: Vec<File>,
    file: File,
}
fn pin(path: &Path, app: bool) -> Result<Pinned> {
    pin_kind(
        path,
        if app {
            Purpose::Executable
        } else {
            Purpose::Document
        },
    )
}
enum Purpose {
    Executable,
    Document,
    Manifest,
    Selection,
}
fn pin_kind(path: &Path, purpose: Purpose) -> Result<Pinned> {
    let text = validate(path, matches!(purpose, Purpose::Executable))?;
    let read = matches!(purpose, Purpose::Executable | Purpose::Manifest);
    if unsafe { GetDriveTypeW(&HSTRING::from(&text[..3])) } != 3 {
        return Err(bad_path());
    }
    let mut dirs = Vec::new();
    let mut next = PathBuf::from(&text[..3]);
    for name in text[3..].split('\\') {
        next.push(name);
        let last = next == path;
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
        let held = File::options()
            .access_mode(if last && read { FILE_GENERIC_READ.0 } else { 0 })
            .share_mode(if last && read {
                FILE_SHARE_READ.0
            } else {
                FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0
            })
            .custom_flags(flags.0)
            .open(&next)?;
        let meta = held.metadata()?;
        let reject = FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        if meta.file_attributes() & reject.0 != 0 {
            return Err(bad_path());
        }
        if last && (meta.is_file() || (matches!(purpose, Purpose::Selection) && meta.is_dir())) {
            return Ok(Pinned {
                _dirs: dirs,
                file: held,
            });
        }
        if !meta.is_dir() {
            return Err(bad_path());
        }
        dirs.push(held);
    }
    Err(bad_path())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Approval {
    path: String,
    id: String,
}
impl Approval {
    fn inspect(path: &Path) -> Result<(Self, Pinned)> {
        let held = pin(path, true)?;
        // GetBinaryTypeW does not load the program. Accept only Windows PE
        // applications (SCS_32BIT_BINARY or SCS_64BIT_BINARY).
        let mut kind = 0;
        if unsafe { GetBinaryTypeW(&HSTRING::from(path), &mut kind) }.is_err()
            || !matches!(kind, 0 | 6)
        {
            return Err(invalid("The selected file is not a Windows application."));
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(held.file.as_raw_handle()), &mut info)? }
        let id = format!(
            "{:08x}{:08x}{:08x}{:08x}{:08x}{}",
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
            digest(&held.file)?
        );
        Ok((
            Self {
                path: validate(path, true)?.to_owned(),
                id,
            },
            held,
        ))
    }
    fn verify(&self) -> Result<Pinned> {
        let (now, pin) = Self::inspect(Path::new(&self.path))?;
        if &now != self {
            return Err(invalid(
                "This program has changed. Choose and approve it again.",
            ));
        }
        Ok(pin)
    }
    fn describe(&self) -> String {
        format!("{}\nSHA-256  {}", self.path, &self.id[40..])
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone)]
struct Registry {
    active: Option<Approval>,
    previous: Option<Approval>,
}
const KEY: PCWSTR = w!("Software\\Odyssey");
const VALUE: PCWSTR = w!("CustomApplicationV1");
impl Registry {
    fn set(&mut self, next: Option<Approval>) {
        if self.active == next {
            return;
        }
        if self.active.is_some() {
            self.previous = self.active.take();
        }
        self.active = next;
    }
    fn encode(&self) -> String {
        let row = |app: &Option<Approval>| {
            app.as_ref()
                .map_or_else(String::new, |a| format!("{}\t{}", a.id, a.path))
        };
        format!("{}\n{}", row(&self.active), row(&self.previous))
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let broken = || invalid("The custom app setting is damaged. Choose the application again.");
        let (a, b) = std::str::from_utf8(bytes)
            .map_err(|_| broken())?
            .split_once('\n')
            .ok_or_else(broken)?;
        let parse = |row: &str| -> Result<Option<Approval>> {
            if row.is_empty() {
                return Ok(None);
            }
            let (id, path) = row.split_once('\t').ok_or_else(broken)?;
            if id.len() != 104 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(broken());
            }
            validate(Path::new(path), true)?;
            Ok(Some(Approval {
                path: path.into(),
                id: id.into(),
            }))
        };
        Ok(Self {
            active: parse(a)?,
            previous: parse(b)?,
        })
    }
    fn load() -> Result<Self> {
        Self::load_at(KEY)
    }
    fn load_at(key: PCWSTR) -> Result<Self> {
        let mut bytes = [0u8; 4096];
        let mut size = bytes.len() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                VALUE,
                RRF_RT_REG_BINARY,
                None,
                Some(bytes.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(Self::default());
        }
        status.ok()?;
        Self::decode(&bytes[..size as usize])
    }
    fn save(&self) -> Result<()> {
        self.save_at(KEY)
    }
    fn save_at(&self, key: PCWSTR) -> Result<()> {
        let bytes = self.encode();
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                VALUE,
                REG_BINARY.0,
                Some(bytes.as_ptr().cast()),
                bytes.len() as u32,
            )
            .ok()
        }
    }
}

fn confirm(hwnd: HWND, message: String) -> Result<()> {
    if unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(message),
            w!("Odyssey · Custom app"),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
        )
    } != IDYES
    {
        return Err(E_ABORT.into());
    }
    Ok(())
}

fn pick(hwnd: HWND, pack: bool) -> Result<PathBuf> {
    // Let COM load the picker only when the user asks for it.
    let path = unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_FILEMUSTEXIST
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT
                | FOS_NODEREFERENCELINKS
                | FOS_FORCEFILESYSTEM,
        )?;
        if pack {
            dialog.SetTitle(w!("Import an action pack"))?;
            dialog.SetFileTypes(&[Common::COMDLG_FILTERSPEC {
                pszName: w!("Odyssey action packs"),
                pszSpec: w!("*.action"),
            }])?;
        } else {
            dialog.SetTitle(w!("Choose an installed application"))?;
            dialog.SetFileTypes(&[Common::COMDLG_FILTERSPEC {
                pszName: w!("Windows applications"),
                pszSpec: w!("*.exe"),
            }])?;
        }
        if let Err(e) = dialog.Show(Some(hwnd)) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Err(E_ABORT.into());
            }
            return Err(e);
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        path.map_err(|_| bad_path())?
    };
    Ok(path.into())
}
pub(super) fn choose(hwnd: HWND) -> Result<()> {
    let (app, _pin) = Approval::inspect(&pick(hwnd, false)?)?;
    confirm(
        hwnd,
        format!(
            "Approve this installed application?\n\n{}\n\nChoose only software you trust. Odyssey will ask again before each launch.",
            app.describe()
        ),
    )?;
    let mut state = Registry::load().or_else(|e| {
        if e.code() == E_INVALIDARG {
            Ok(Registry::default())
        } else {
            Err(e)
        }
    })?;
    state.set(Some(app));
    state.save()
}

fn command(app: &Approval, selected: &Path) -> Result<Command> {
    let path = Path::new(&app.path);
    let mut cmd = Command::new(path);
    cmd.current_dir(path.parent().ok_or_else(bad_path)?)
        .arg(selected);
    Ok(cmd)
}

pub(super) fn invoke(hwnd: HWND, selected: &Path) -> Result<()> {
    let app = Registry::load()?
        .active
        .ok_or_else(|| invalid("Choose a custom app first."))?;
    let _input = pin(selected, false)?;
    let _exe = app.verify()?;
    confirm(
        hwnd,
        format!(
            "Open this file?\n\n{}\n\nApplication\n{}\n\nThe program will run with your permissions and can change files.",
            selected.display(),
            app.describe()
        ),
    )?;
    if Registry::load()?.active.as_ref() != Some(&app) {
        return Err(invalid("Approval changed. Try again."));
    }
    command(&app, selected)?.spawn()?;
    Ok(())
}

pub(super) fn manage(hwnd: HWND) -> Result<()> {
    let mut state = Registry::load()?;
    let label = |a: &Option<Approval>| a.as_ref().map_or_else(|| "None".into(), Approval::describe);
    let msg = format!(
        "Current\n{}\n\nPrevious\n{}",
        label(&state.active),
        label(&state.previous)
    );
    if state.active.is_none() && state.previous.is_none() {
        return Err(invalid("Choose a custom app first."));
    }
    if state.active.is_some() {
        let action = if state.previous.is_some() {
            "No — review previous approval\nCancel — keep settings"
        } else {
            "No or Cancel — keep settings"
        };
        let text = HSTRING::from(format!("{msg}\n\nYes — remove current approval\n{action}"));
        match unsafe {
            MessageBoxW(
                Some(hwnd),
                &text,
                w!("Odyssey · Manage custom app"),
                MB_ICONQUESTION | MB_YESNOCANCEL | MB_DEFBUTTON3,
            )
        } {
            IDYES => {
                state.set(None);
                return state.save();
            }
            IDNO if state.previous.is_some() => {}
            _ => return Ok(()),
        }
    }
    if let Some(old) = state.previous.as_ref() {
        let _held = old.verify()?;
        confirm(
            hwnd,
            format!(
                "Restore this previous approval?\n\n{}\n\nThis will not launch the app.",
                old.describe()
            ),
        )?;
        std::mem::swap(&mut state.active, &mut state.previous);
        state.save()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::Win32::System::Com::CoCreateGuid;

    #[test]
    fn approvals_reject_redirected_and_non_executable_names() {
        for p in [
            r"..\app.exe",
            r"\\server\share\file.exe",
            r"\\?\C:\app.exe",
            r"C:\..\bin\app.exe",
            r"C:\app.exe:ads.exe",
            r"C:\CON.exe",
            r"C:\app.exe ",
            r"C:\launch.cmd",
            r"C:\app.bat",
            r"C:\app.exe.lnk",
            "C:\\a\u{202e}pp.exe",
        ] {
            assert!(validate(Path::new(p), true).is_err(), "{p}");
        }
        assert!(Registry::decode(b"arbitrary\ntext").is_err());
    }

    #[test]
    fn approvals_pin_content_and_identity_and_use_only_one_literal_argument() -> Result<()> {
        let root = std::env::temp_dir().join(format!("App Ω {:?}", unsafe { CoCreateGuid()? }));
        fs::create_dir(&root)?;
        let path = root.join("sample.exe");
        fs::write(&path, b"abc")?;
        assert!(Approval::inspect(&path).is_err());
        assert_eq!(
            digest(&File::open(&path)?)?,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let selected = root.join("file & other (%TEMP%).txt");
        let current = std::env::current_exe()?;
        fs::copy(&current, &path)?;
        let (app, pin) = Approval::inspect(&path).expect("inspect local test program");
        // A literal absolute path filters the Rust test harness to zero tests.
        let mut cmd = command(&app, &selected)?;
        assert_eq!(cmd.get_program(), path.as_os_str());
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [selected.as_os_str()]);
        assert!(cmd.status()?.success());

        assert!(fs::write(&path, b"def").is_err());
        drop(pin);
        app.verify()?;
        use std::io::Write;
        File::options()
            .append(true)
            .open(&path)?
            .write_all(b"def")?;
        assert!(app.verify().is_err());
        fs::rename(&path, root.join("previous.exe"))?;
        fs::copy(&current, &path)?;
        assert!(app.verify().is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn settings_keep_previous_approval_and_undo_removal() -> Result<()> {
        let key = HSTRING::from(format!(r"Software\OdysseyTest{:?}", unsafe {
            CoCreateGuid()?
        }));
        let a = Approval {
            path: r"C:\Tools\Édit.exe".into(),
            id: "0".repeat(104),
        };
        let b = Approval {
            path: r"C:\Apps\Read.exe".into(),
            id: "1".repeat(104),
        };
        let k = PCWSTR(key.as_ptr());
        let mut state = Registry::load_at(k)?;
        assert_eq!(state, Registry::default());
        state.set(Some(a.clone()));
        state.set(Some(b.clone()));
        state.save_at(k)?;
        let mut stored = Registry::load_at(k)?;
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, k).ok()? };
        assert_eq!(stored, state);
        assert_eq!(stored.previous, Some(a));
        stored.set(None);
        assert_eq!(stored.active, None);
        assert_eq!(stored.previous, Some(b.clone()));
        std::mem::swap(&mut stored.active, &mut stored.previous);
        assert_eq!(stored.active, Some(b));
        Ok(())
    }
}
