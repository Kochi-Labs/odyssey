//! Install, upgrade, remove or stage the desktop integration from this checkout.
use gtk::glib;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, Permissions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Manifest = BTreeMap<PathBuf, String>;
const APP: &str = "io.github.kochi_labs.Odyssey";
const USAGE: &str =
    "desktop-install install|uninstall|verify|stage [--binary PATH] [--destdir DIR [--flatpak]]";

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next().ok_or(USAGE)?;
    if command == "verify" {
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let count = Layout::user()?.verify()?;
        println!("Verified {count} installed files.");
        return Ok(());
    }
    if command == "uri" {
        // Used by the private desktop activation test, including paths with spaces and '#'.
        println!(
            "{}",
            glib::filename_to_uri(PathBuf::from(args.next().ok_or("missing path")?), None)?
        );
        return Ok(());
    }
    let mut binary = env::var_os("CARGO_TARGET_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("target"),
            PathBuf::from,
        )
        .join("release/odyssey");
    let mut dest = None;
    let mut flatpak = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--binary") => binary = PathBuf::from(args.next().ok_or(USAGE)?),
            Some("--destdir") => {
                dest = Some(PathBuf::from(
                    args.next().filter(|s| !s.is_empty()).ok_or(USAGE)?,
                ))
            }
            Some("--flatpak") => flatpak = true,
            _ => return Err(USAGE.into()),
        }
    }
    let layout = match (command.to_str(), dest) {
        (Some("stage"), Some(dest)) => Layout::stage(dest, flatpak),
        (Some("install" | "uninstall"), None) if !flatpak => Layout::user()?,
        _ => return Err(USAGE.into()),
    };
    layout.apply(&binary, command == "uninstall")
}

struct Layout {
    root: PathBuf,
    data: PathBuf,
    prefix: PathBuf,
    flatpak: bool,
    local: bool,
}

impl Layout {
    fn user() -> Result<Self> {
        let root = PathBuf::from(env::var_os("HOME").ok_or("missing HOME")?).join(".local");
        let data = env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(|| root.join("share"), PathBuf::from);
        if !root.is_absolute() || !data.is_absolute() {
            return Err("HOME and XDG_DATA_HOME must be absolute".into());
        }
        Ok(Self {
            prefix: root.clone(),
            root,
            data,
            flatpak: false,
            local: true,
        })
    }

    fn stage(dest: PathBuf, flatpak: bool) -> Self {
        let root = if flatpak { dest } else { dest.join("usr") };
        Self {
            prefix: PathBuf::from(if flatpak { "/app" } else { "/usr" }),
            data: root.join("share"),
            root,
            flatpak,
            local: false,
        }
    }

    fn templates(&self) -> Result<Vec<(PathBuf, String)>> {
        let bindir = self.prefix.join("bin");
        let bindir = bindir.to_str().ok_or("non-UTF-8 install path")?;
        if bindir.contains(['"', '\\', '$', '`', '%', '\n', '\r', '\t', ';']) {
            return Err("unsupported character in install path".into());
        }
        let mut items = Vec::new();
        let mut add = |target: String, source: &str| -> Result<()> {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("data")
                .join(source);
            let mut text = fs::read_to_string(path)?.replace("@BINDIR@", bindir);
            if self.flatpak && source.ends_with(".service.in") {
                text = text.replace(r#"Exec="/app/bin/odyssey""#, "Exec=odyssey");
            } else if !self.flatpak && source.ends_with(".desktop") {
                text = text.replace("Exec=odyssey ", &format!(r#"Exec="{bindir}/odyssey" "#));
            }
            items.push((self.data.join(target), text));
            Ok(())
        };
        add(
            format!("applications/{APP}.desktop"),
            &format!("{APP}.desktop"),
        )?;
        add(
            format!("icons/hicolor/scalable/apps/{APP}.svg"),
            &format!("{APP}.svg"),
        )?;
        add(
            format!("metainfo/{APP}.metainfo.xml"),
            &format!("{APP}.metainfo.xml"),
        )?;
        add(
            format!("dbus-1/services/{APP}.service"),
            &format!("{APP}.service.in"),
        )?;
        if !self.flatpak {
            add("xfce4/helpers/odyssey.desktop".into(), "odyssey.xfce.in")?;
        }
        Ok(items)
    }

    fn catalogs(&self) -> Vec<(&'static str, PathBuf)> {
        // Bind catalogs relative to the executable prefix, also when XDG_DATA_HOME
        // overrides the location of desktop entry files.
        include_str!("../po/LINGUAS")
            .split_whitespace()
            .map(|lang| {
                (
                    lang,
                    self.root
                        .join("share/locale")
                        .join(lang)
                        .join("LC_MESSAGES/odyssey.mo"),
                )
            })
            .collect()
    }

    // Verification must not create directories, stage files or run the
    // installed binary. Only read paths independently derived from Layout.
    fn verify(&self) -> Result<usize> {
        let manifest = self.root.join("share/odyssey/desktop-install.json");
        let installed = read_manifest(&manifest)?;
        let binary = self.root.join("bin/odyssey");
        let expected = std::iter::once(binary.clone())
            .chain(self.templates()?.into_iter().map(|(path, _)| path))
            .chain(self.catalogs().into_iter().map(|(_, path)| path));
        let mut count = 0;
        for path in expected {
            let hash = installed
                .get(&path)
                .ok_or_else(|| format!("No installation record for {}", path.display()))?;
            let file = open_regular(&path)
                .map_err(|e| format!("Cannot verify {}: {e}", path.display()))?;
            let before = file.metadata()?;
            if path == binary && before.mode() & 0o100 == 0 {
                return Err("Installed Odyssey is not executable".into());
            }
            if copy_hash(file, io::sink())? != *hash || identity(&path)? != Some(stamp(before)) {
                return Err(format!("Installed file changed at {}", path.display()).into());
            }
            count += 1;
        }
        if installed.len() != count {
            return Err("Unexpected entries in installation manifest".into());
        }
        Ok(count)
    }

    fn apply(&self, source: &Path, remove: bool) -> Result<()> {
        let binary = self.root.join("bin/odyssey");
        let templates = self.templates()?;
        let catalogs = self.catalogs();
        let manifest = self.root.join("share/odyssey/desktop-install.json");
        let mut record = self.local.then(|| Change::new(&manifest)).transpose()?;
        let installed: Manifest = if record.as_ref().is_some_and(|m| m.before.is_some()) {
            let hashes = read_manifest(&manifest)?;
            // Only accept the exact expected set. No command or removal target
            // is ever taken from the manifest.
            // Pre-localization installations have no catalog entries.
            let locales = catalogs
                .iter()
                .filter(|(_, path)| hashes.contains_key(path))
                .count();
            if hashes.len() != templates.len() + 1 + locales
                || !hashes.contains_key(&binary)
                || templates.iter().any(|(path, _)| !hashes.contains_key(path))
            {
                return Err("installation location changed; use the original XDG_DATA_HOME".into());
            }
            hashes
        } else if remove {
            return Ok(());
        } else {
            Manifest::new()
        };
        let mut pending = Vec::new();
        let mut hashes = Manifest::new();
        let mut restore = None;
        let mut prepare = |target: &Path, input: &mut dyn Read, mode| -> Result<()> {
            let mut item = Change::new(target)?;
            // Staging has no managed files and must never replace existing targets.
            if item.before.is_some() {
                let expected = installed
                    .get(target)
                    .ok_or_else(|| format!("unmanaged file at {}", target.display()))?;
                let mut original = open_regular(target)?;
                if copy_hash(&mut original, io::sink())? != *expected {
                    return Err(format!("modified file at {}", target.display()).into());
                }
                if remove && target == binary {
                    restore = Some(original);
                }
            }
            if remove {
                if item.before.is_none() {
                    return Ok(());
                }
            } else {
                let hash = item.write(input, mode)?;
                hashes.insert(target.to_owned(), hash);
            }
            pending.push(item);
            Ok(())
        };
        if remove {
            prepare(&binary, &mut io::empty(), 0)?;
        } else {
            prepare(&binary, &mut File::open(source)?, 0o755)?;
        }
        for (path, content) in &templates {
            prepare(path, &mut content.as_bytes(), 0o644)?;
        }
        for (lang, path) in &catalogs {
            if remove {
                if installed.contains_key(path) {
                    prepare(path, &mut io::empty(), 0)?;
                }
            } else {
                let po = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("po")
                    .join(format!("{lang}.po"));
                let compiled = Command::new("msgfmt")
                    .args(["--check", "-o", "-"])
                    .arg(po)
                    .output()
                    .map_err(|e| format!("Cannot run msgfmt. Install gettext: {e}"))?;
                if !compiled.status.success() {
                    return Err(format!(
                        "Invalid {lang} catalog: {}",
                        String::from_utf8_lossy(&compiled.stderr)
                    )
                    .into());
                }
                prepare(path, &mut compiled.stdout.as_slice(), 0o644)?;
            }
        }
        if let Some(mut record) = record.take() {
            if remove && restore.is_none() {
                return Err("reinstall Odyssey before restoring preferences".into());
            }
            if !remove {
                record.write(serde_json::to_vec(&hashes)?.as_slice(), 0o600)?;
            }
            pending.push(record);
        }
        publish(&mut pending)?;
        // Keep displaced originals until the desktop has accepted the new
        // launchers. A failed helper can have already replaced its cache.
        let finish = || -> Result<()> {
            self.refresh()?;
            // Restore opt-ins last. The open descriptor still refers to the
            // verified executable even after moving it out of the way.
            if let Some(verified) = restore
                && !Command::new(format!("/proc/self/fd/{}", verified.as_raw_fd()))
                    .arg("--restore-desktop")
                    .status()?
                    .success()
            {
                return Err("could not restore desktop preferences during uninstall".into());
            }
            Ok(())
        };
        if let Err(error) = finish() {
            rollback(&mut pending);
            if let Err(retry) = self.refresh() {
                eprintln!("could not rebuild desktop cache after rollback: {retry}");
            }
            return Err(error);
        }
        Ok(())
    }

    fn refresh(&self) -> Result<()> {
        let apps = self.data.join("applications");
        if self.local && apps.is_dir() {
            match Command::new("update-desktop-database").arg(apps).status() {
                Ok(status) if !status.success() => {
                    return Err("desktop database refresh failed".into());
                }
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

fn read_manifest(path: &Path) -> Result<Manifest> {
    let record = open_regular(path)?;
    if record.metadata()?.len() > 128 * 1024 {
        return Err("oversized installation manifest".into());
    }
    Ok(serde_json::from_reader(record.take(128 * 1024 + 1))?)
}

fn open_regular(path: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("expected a regular file".into());
    }
    Ok(file)
}

fn copy_hash(mut input: impl Read, mut output: impl Write) -> Result<String> {
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).expect("GLib supports SHA-256");
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
    Ok(hash.string().expect("SHA-256 string"))
}

// A rename changes ctime. Preserve checks for permission and link changes
// that would otherwise leave the data length and mtime untouched.
type Identity = (u64, u64, u64, i64, i64, u32, u64);

fn stamp(m: fs::Metadata) -> Identity {
    (
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.mode(),
        m.nlink(),
    )
}

fn identity(path: &Path) -> Result<Option<Identity>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some(stamp(m))),
        Ok(_) => Err(format!("modified or non-regular file at {}", path.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// Every change is reversible until the last swap, even across filesystems.
struct Change {
    path: PathBuf,
    staged: NamedTempFile,
    before: Option<Identity>,
    after: Option<Identity>,
    applied: bool,
}

impl Drop for Change {
    fn drop(&mut self) {
        // NamedTempFile normally unlinks by name even if that name was replaced.
        if (self.applied && self.after.is_none()) || !self.stage_intact().unwrap_or(false) {
            self.staged.disable_cleanup(true);
        }
    }
}

impl Change {
    fn new(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or("missing parent")?;
        fs::create_dir_all(parent)?;
        let before = identity(path)?;
        Ok(Self {
            path: path.to_owned(),
            staged: NamedTempFile::new_in(parent)?,
            before,
            after: None,
            applied: false,
        })
    }

    fn write(&mut self, input: impl Read, mode: u32) -> Result<String> {
        let file = self.staged.as_file_mut();
        let hash = copy_hash(input, &mut *file)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        // Surface delayed write errors before replacing an installed file.
        file.sync_all()?;
        self.after = Some(stamp(file.metadata()?));
        Ok(hash)
    }

    fn stage_intact(&self) -> Result<bool> {
        let current = identity(self.staged.path())?;
        if self.applied {
            // After publication the temporary name holds the displaced original.
            return Ok(current == self.after);
        }
        let held = stamp(self.staged.as_file().metadata()?);
        Ok(current == Some(held) && self.after.is_none_or(|expected| held == expected))
    }

    fn swap(&mut self) -> Result<()> {
        if identity(&self.path)? != self.before {
            return Err(format!("destination changed at {}", self.path.display()).into());
        }
        if !self.stage_intact()? {
            return Err(format!("staging file changed at {}", self.staged.path().display()).into());
        }
        let staged = self.staged.path();
        match (self.before, self.after) {
            (Some(_), Some(_)) => {
                renameat_with(CWD, staged, CWD, &self.path, RenameFlags::EXCHANGE)?
            }
            (None, Some(_)) => renameat_with(CWD, staged, CWD, &self.path, RenameFlags::NOREPLACE)?,
            (Some(_), None) if self.applied => {
                renameat_with(CWD, &self.path, CWD, staged, RenameFlags::NOREPLACE)?
            }
            (Some(_), None) => fs::rename(&self.path, staged)?,
            (None, None) => return Err("nothing to publish".into()),
        }
        std::mem::swap(&mut self.before, &mut self.after);
        self.applied = !self.applied;
        // A last-moment replacement must never be discarded with the temporary files.
        if self.after.is_some() && !identity(staged).is_ok_and(|actual| actual == self.after) {
            self.staged.disable_cleanup(true);
            return Err(format!(
                "destination changed during update; displaced file preserved at {}",
                self.staged.path().display()
            )
            .into());
        }
        Ok(())
    }
}

fn sync_directories(changes: &[Change]) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for change in changes {
        let parent = change.path.parent().ok_or("missing install directory")?;
        if seen.insert(parent) {
            File::open(parent)?.sync_all()?;
        }
    }
    Ok(())
}

fn publish(changes: &mut [Change]) -> Result<()> {
    publish_checked(changes, sync_directories)
}

fn publish_checked(
    changes: &mut [Change],
    checkpoint: impl FnOnce(&[Change]) -> Result<()>,
) -> Result<()> {
    for i in 0..changes.len() {
        if let Err(error) = changes[i].swap() {
            rollback(&mut changes[..i]);
            return Err(error);
        }
    }
    // File data was synced at staging. Catch late directory write errors
    // while the displaced originals are still available for rollback.
    if let Err(error) = checkpoint(changes) {
        rollback(changes);
        return Err(error);
    }
    Ok(())
}

fn rollback(changes: &mut [Change]) {
    for previous in changes.iter_mut().rev() {
        if let Err(reason) = previous.swap() {
            previous.staged.disable_cleanup(true);
            eprintln!(
                "rollback failed ({reason}), check {}",
                previous.staged.path().display()
            );
        }
    }
    if let Err(error) = sync_directories(changes) {
        eprintln!("could not sync desktop files after rollback: {error}");
    }
}

#[cfg(test)]
#[path = "desktop-install/tests.rs"]
mod tests;
