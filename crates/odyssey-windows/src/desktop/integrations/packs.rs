use super::super::{A, App, Pos, popups};
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Read, process::Stdio};

const PACKS: PCWSTR = w!("ActionPacksV1");
const LIMIT: usize = 64 * 1024;
const CAPACITY: usize = 1024 * 1024;
const FIRST: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Action {
    raw: String,
    id: String,
    names: BTreeMap<String, String>,
    program: String,
    args: Vec<String>,
    folder: bool,
    mime: Option<String>,
    min: usize,
    max: usize,
}

fn broken() -> Error {
    invalid("Invalid action pack. Check version, keys, selection rules and application path.")
}

fn program_allowed(program: &str) -> Result<()> {
    let path = Path::new(program);
    validate(path, true)?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(broken)?
        .to_ascii_lowercase();
    if matches!(
        stem.as_str(),
        "cmd"
            | "powershell"
            | "powershell_ise"
            | "pwsh"
            | "wscript"
            | "cscript"
            | "mshta"
            | "rundll32"
            | "regsvr32"
            | "runas"
            | "wsl"
            | "bash"
            | "sh"
            | "node"
            | "perl"
            | "ruby"
            | "py"
            | "java"
            | "javaw"
            | "msiexec"
            | "explorer"
    ) || stem.starts_with("python")
    {
        return Err(invalid(
            "Choose a desktop application. Shells and script hosts are unsupported.",
        ));
    }
    Ok(())
}

impl Action {
    fn parse(raw: &str) -> Result<Self> {
        if raw.len() > LIMIT
            || raw.replace("\r\n", "\n").chars().any(|c| {
                (c.is_control() && c != '\n')
                    || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err(broken());
        }
        let mut lines = raw.lines();
        if lines.next() != Some("[Action]") {
            return Err(broken());
        }
        let mut args = Vec::new();
        let mut fields = BTreeMap::new();
        let mut names = BTreeMap::new();
        for line in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (key, value) = line.split_once('=').ok_or_else(broken)?;
            if value.trim() != value {
                return Err(broken());
            }
            if key == "Arg" {
                if args.len() >= 64 {
                    return Err(broken());
                }
                args.push(value.to_owned());
            } else if key == "Name" || key.starts_with("Name[") {
                let locale = if key == "Name" {
                    ""
                } else {
                    key.strip_prefix("Name[")
                        .and_then(|k| k.strip_suffix(']'))
                        .filter(|s| {
                            !s.is_empty()
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_-@.".contains(&b))
                        })
                        .ok_or_else(broken)?
                };
                if value.is_empty()
                    || value.len() > 128
                    || names.insert(locale.to_owned(), value.to_owned()).is_some()
                {
                    return Err(broken());
                }
            } else if fields.insert(key, value).is_some() {
                return Err(broken());
            }
        }
        if fields.remove("Version") != Some("1") || !names.contains_key("") {
            return Err(broken());
        }
        let id = fields.remove("Id").ok_or_else(broken)?;
        if id.len() > 128
            || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        {
            return Err(broken());
        }
        let program = fields.remove("Program").ok_or_else(broken)?;
        program_allowed(program)?;
        let folder = match fields.remove("Kind") {
            Some("folder") => true,
            Some("file") => false,
            _ => return Err(broken()),
        };
        let mime = fields.remove("Mime");
        if let Some(m) = mime {
            let token = |t: &str| {
                !t.is_empty()
                    && t.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
            };
            if folder || !m.split_once('/').is_some_and(|(a, b)| token(a) && token(b)) {
                return Err(broken());
            }
        }
        let mut count = |k: &str| {
            fields
                .remove(k)
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(broken)
        };
        let min = count("MinSelection")?;
        let max = count("MaxSelection")?;
        if min == 0 || min > max || max > 64 || !fields.is_empty() {
            return Err(broken());
        }
        Ok(Self {
            raw: raw.to_owned(),
            id: id.into(),
            names,
            program: program.into(),
            args,
            folder,
            mime: mime.map(String::from),
            min,
            max,
        })
    }
    fn name(&self, lang: usize) -> &str {
        let key = ["en", "de", "fr", "es", "ml"]
            .get(lang)
            .copied()
            .unwrap_or("");
        self.names.get(key).unwrap_or(&self.names[""])
    }
    fn details(&self, lang: usize) -> String {
        format!(
            "{} ({})\n{}–{} {} · {}\n{}\nArguments  {:?}",
            self.name(lang),
            self.id,
            self.min,
            self.max,
            if self.folder { "folders" } else { "files" },
            self.mime.as_deref().unwrap_or("any type"),
            self.program,
            self.args
        )
    }
    fn hash(&self) -> String {
        format!("{:x}", Sha256::digest(self.raw.as_bytes()))
    }
    fn accepts(&self, paths: &[PathBuf], folder: bool) -> bool {
        folder == self.folder
            && (self.min..=self.max).contains(&paths.len())
            && self
                .mime
                .as_ref()
                .is_none_or(|mime| paths.iter().all(|p| guessed_type(p) == Some(mime.as_str())))
    }
    fn command(&self, paths: &[PathBuf]) -> Result<Command> {
        let mut command = Command::new(&self.program);
        command
            .current_dir(Path::new(&self.program).parent().ok_or_else(bad_path)?)
            .args(&self.args)
            .args(paths)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok(command)
    }
}

fn guessed_type(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "txt" | "log" => "text/plain",
            "md" => "text/markdown",
            "csv" => "text/csv",
            "html" | "htm" => "text/html",
            "json" => "application/json",
            "pdf" => "application/pdf",
            "zip" => "application/zip",
            "png" => "image/png",
            "jpeg" | "jpg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "mp3" => "audio/mpeg",
            "mp4" => "video/mp4",
            _ => return None,
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pack {
    current: Action,
    previous: Option<Action>,
    approved: Option<Approval>,
}
impl Pack {
    fn update(&mut self, next: Action) -> Result<()> {
        if next.id != self.current.id {
            return Err(invalid("This update has a different pack ID."));
        }
        if next == self.current {
            return Err(invalid("This version is already installed."));
        }
        self.previous = Some(std::mem::replace(&mut self.current, next));
        self.approved = None;
        Ok(())
    }
    fn restore(&mut self) -> Result<()> {
        let previous = self.previous.take().ok_or_else(broken)?;
        self.update(previous)
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Catalog(Vec<Pack>);
impl Catalog {
    fn add(&mut self, pack: Pack) -> Result<()> {
        if self.0.len() >= 64 {
            return Err(invalid("Up to 64 packs can be installed."));
        }
        if self
            .0
            .iter()
            .any(|p| p.current.id.eq_ignore_ascii_case(&pack.current.id))
        {
            return Err(invalid("This ID is installed. Choose Update instead."));
        }
        self.0.push(pack);
        Ok(())
    }
    // Both separators are forbidden in manifests. One registry write replaces
    // the current version, rollback slot and approval together.
    fn encode(&self) -> String {
        self.0
            .iter()
            .map(|p| {
                let old = p.previous.as_ref().map_or("", |a| a.raw.as_str());
                let token = p
                    .approved
                    .as_ref()
                    .map_or_else(String::new, |a| format!("{}{}", p.current.hash(), a.id));
                format!("{}\x1f{old}\x1f{token}", p.current.raw)
            })
            .collect::<Vec<_>>()
            .join("\x1e")
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut catalog = Self::default();
        if bytes.is_empty() {
            return Ok(catalog);
        }
        for row in std::str::from_utf8(bytes)
            .map_err(|_| broken())?
            .split('\x1e')
        {
            let (raw, rest) = row.split_once('\x1f').ok_or_else(broken)?;
            let (old, token) = rest.split_once('\x1f').ok_or_else(broken)?;
            let current = Action::parse(raw)?;
            let previous = (!old.is_empty()).then(|| Action::parse(old)).transpose()?;
            if previous
                .as_ref()
                .is_some_and(|a| a.id != current.id || a == &current)
            {
                return Err(broken());
            }
            let approved = if token.len() == 168
                && token.bytes().all(|b| b.is_ascii_hexdigit())
                && token.starts_with(&current.hash())
            {
                Some(Approval {
                    path: current.program.clone(),
                    id: token[64..].to_owned(),
                })
            } else {
                None
            };
            catalog.add(Pack {
                current,
                previous,
                approved,
            })?;
        }
        Ok(catalog)
    }
    fn load() -> Result<Self> {
        let mut bytes = vec![0u8; CAPACITY];
        let mut size = CAPACITY as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                PACKS,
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
    fn check(&self) -> Result<()> {
        if Self::load()? != *self {
            return Err(invalid("The action packs have changed. Try again."));
        }
        Ok(())
    }
    fn save(&self, original: &Self) -> Result<()> {
        let bytes = self.encode();
        if bytes.len() > CAPACITY {
            return Err(invalid("Installed action packs exceed the 1 MiB limit."));
        }
        original.check()?;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                PACKS,
                REG_BINARY.0,
                Some(bytes.as_ptr().cast()),
                bytes.len() as u32,
            )
            .ok()
        }
    }
}

fn read_pack(hwnd: HWND) -> Result<Action> {
    let path = pick(hwnd, true)?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("action"))
    {
        return Err(broken());
    }
    let held = pin_kind(&path, Purpose::Manifest)?;
    let mut raw = String::new();
    held.file.take(LIMIT as u64 + 1).read_to_string(&mut raw)?;
    Action::parse(&raw)
}

fn review(hwnd: HWND, msg: String) -> Result<()> {
    if msg.len() > 3000 {
        return Err(invalid(
            "The review is too long. Use fewer files or shorter arguments.",
        ));
    }
    confirm(hwnd, msg)
}

fn caption(pack: &Pack, lang: usize) -> String {
    format!("{} · {}", pack.current.name(lang), pack.current.id).replace('&', "&&")
}
pub(super) fn manage(app: &App, pos: Pos) -> Result<()> {
    let original = Catalog::load()?;
    let mut catalog = original.clone();
    let lang = app.prefs.language;
    let mut rows = vec![(200, "Import action pack…".into(), false)];
    rows.extend(
        catalog
            .0
            .iter()
            .enumerate()
            .map(|(i, p)| (FIRST + i, caption(p, lang), p.approved.is_some())),
    );
    let selected = popups::show(app, A::Empty, pos, &rows)?;
    let hwnd = app.hwnd;
    if selected == 200 {
        let current = read_pack(hwnd)?;
        let desc = current.details(lang);
        catalog.add(Pack {
            current,
            previous: None,
            approved: None,
        })?;
        review(
            hwnd,
            format!("Install disabled?\n\n{desc}\n\nNothing will run."),
        )?;
    } else {
        let Some(i) = selected.checked_sub(FIRST) else {
            return Ok(());
        };
        let pack = catalog.0.get_mut(i).ok_or_else(broken)?;
        let mut options = vec![
            (0, caption(pack, lang), false),
            (
                201,
                if pack.approved.is_some() {
                    "Disable"
                } else {
                    "Enable…"
                }
                .into(),
                false,
            ),
            (202, "Update…".into(), false),
        ];
        if pack.previous.is_some() {
            options.push((203, "Restore previous…".into(), false));
        }
        options.push((204, "Remove…".into(), false));
        let desc = pack.current.details(lang);
        match popups::show(app, A::Empty, pos, &options)? {
            201 if pack.approved.is_some() => pack.approved = None,
            201 => {
                let (approval, _held) = Approval::inspect(Path::new(&pack.current.program))?;
                review(
                    hwnd,
                    format!(
                        "Enable this action?\n\n{desc}\nSHA-256  {}\n\nOnly approve software and arguments you trust. Odyssey will ask before each run.",
                        &approval.id[40..]
                    ),
                )?;
                pack.approved = Some(approval);
                return catalog.save(&original);
            }
            202 => {
                pack.update(read_pack(hwnd)?)?;
                review(
                    hwnd,
                    format!(
                        "Install this update and disable the action?\n\n{}\n\nOne previous version will be kept.",
                        pack.current.details(lang)
                    ),
                )?;
            }
            203 => {
                pack.restore()?;
                review(
                    hwnd,
                    format!(
                        "Restore this version and disable the action?\n\n{}",
                        pack.current.details(lang)
                    ),
                )?;
            }
            204 => {
                confirm(
                    hwnd,
                    format!(
                        "Remove {} and its saved version?\n\nOriginal files and applications are kept.",
                        pack.current.id
                    ),
                )?;
                catalog.0.remove(i);
            }
            _ => return Ok(()),
        }
    }
    catalog.save(&original)
}

pub(super) fn run(app: &App, pos: Pos, paths: &[PathBuf]) -> Result<()> {
    if !(1..=64).contains(&paths.len()) {
        return Err(invalid("Select 1–64 local items."));
    }
    let catalog = Catalog::load()?;
    let mut targets = Vec::with_capacity(paths.len());
    let mut folder = false;
    for path in paths {
        let pin = pin_kind(path, Purpose::Selection)?;
        let meta = pin.file.metadata()?;
        if !targets.is_empty() && folder != meta.is_dir() {
            return Err(invalid(
                "Select only files or only folders for a custom action.",
            ));
        }
        folder = meta.is_dir();
        targets.push((pin, meta.last_write_time(), meta.file_size()));
    }
    let rows: Vec<_> = catalog
        .0
        .iter()
        .enumerate()
        .filter(|(_, p)| p.approved.is_some() && p.current.accepts(paths, folder))
        .map(|(i, p)| (FIRST + i, caption(p, app.prefs.language), false))
        .collect();
    if rows.is_empty() {
        return Err(invalid(
            "No enabled action matches. Use Manage action packs to import or enable one.",
        ));
    }
    let Some(i) = popups::show(app, A::Empty, pos, &rows)?.checked_sub(FIRST) else {
        return Ok(());
    };
    let pack = catalog.0.get(i).ok_or_else(broken)?;
    let approval = pack.approved.as_ref().ok_or_else(broken)?;
    let _held = approval.verify()?;
    let mut msg = format!(
        "Run this action?\n\n{}\nSHA-256  {}\n\nSelected items",
        pack.current.details(app.prefs.language),
        &approval.id[40..]
    );
    for path in paths {
        msg.push('\n');
        msg.push_str(validate(path, false)?);
    }
    msg.push_str("\n\nThis program can read or change your files and access the network. Odyssey cannot undo its changes.");
    review(app.hwnd, msg)?;
    catalog.check()?;
    for (target, modified, size) in &targets {
        let meta = target.file.metadata()?;
        if meta.last_write_time() != *modified || meta.file_size() != *size {
            return Err(invalid("Selection changed. Try again."));
        }
    }
    pack.current.command(paths)?.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW: &str = "[Action]\nVersion=1\nId=org.demo\nName=Open\nName[de]=Öffnen\nProgram=C:\\Apps\\Edit.exe\nArg=--literal=%1 & *\nArg=\nKind=file\nMime=text/plain\nMinSelection=1\nMaxSelection=2\n";
    #[test]
    fn literal_selection_and_rules() -> Result<()> {
        let a = Action::parse(&RAW.replace('\n', "\r\n"))?;
        assert_eq!(a.name(1), "Öffnen");
        let paths = [PathBuf::from(r"C:\test & 1.txt")];
        assert!(a.accepts(&paths, false));
        assert!(!a.accepts(&paths, true));
        assert!(!a.accepts(&[], false));
        assert!(!a.accepts(&[PathBuf::from(r"C:\image.jpg")], false));
        let cmd = a.command(&paths)?;
        assert_eq!(
            cmd.get_args()
                .map(|s| s.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--literal=%1 & *", "", r"C:\test & 1.txt"]
        );
        Ok(())
    }
    #[test]
    fn reject_ambiguous_or_unsupported_actions() {
        for field in [
            "Unknown=bad",
            "Version=1",
            "Name[de]=X",
            "Arg=\x1f",
            "Arg=\u{202e}",
        ] {
            assert!(Action::parse(&format!("{RAW}{field}")).is_err());
        }
        for exe in ["cmd.exe", "x.bat", "PowerShell.exe", "editor.ps1"] {
            assert!(Action::parse(&RAW.replace("Edit.exe", exe)).is_err());
        }
        assert!(Action::parse(&RAW.replace("Selection=2", "Selection=65")).is_err());
        assert!(Action::parse(&RAW.replace("Kind=file", "Kind=folder")).is_err());
    }
    #[test]
    fn multiple_packs_revoke_on_update_edit_and_rollback() -> Result<()> {
        let current = Action::parse(RAW)?;
        let approved = Some(Approval {
            path: current.program.clone(),
            id: "f".repeat(104),
        });
        let mut c = Catalog::default();
        c.add(Pack {
            current,
            approved: approved.clone(),
            previous: None,
        })?;
        let other = Action::parse(&RAW.replace("org.demo", "other"))?;
        assert!(c.0[0].update(other.clone()).is_err());
        c.add(Pack {
            current: other,
            approved: None,
            previous: None,
        })?;
        assert!(c.add(c.0[0].clone()).is_err());
        assert_eq!(Catalog::decode(c.encode().as_bytes())?, c);
        assert!(
            Catalog::decode(c.encode().replace("Open", "Edit").as_bytes())?.0[0]
                .approved
                .is_none()
        );
        c.0[0].update(Action::parse(&RAW.replace("Open", "New"))?)?;
        assert!(c.0[0].approved.is_none());
        c.0[0].approved = approved;
        let mut saved = Catalog::decode(c.encode().as_bytes())?;
        saved.0[0].restore()?;
        assert_eq!(saved.0[0].current.raw, RAW);
        assert!(saved.0[0].approved.is_none());
        Ok(())
    }
}
