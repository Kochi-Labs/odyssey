//! Read the user configuration only on demand. Use descriptor-relative opens
//! so a replaced odyssey directory cannot redirect the configuration read.
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, mkdirat, openat, openat2};

pub(super) const MAX_BYTES: u64 = 64 * 1024;
pub(super) const MAX_ACTIONS: usize = 64;
pub(super) const MAX_ARGS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Action {
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn trusted(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
        return Err(io::Error::other(
            "You must own the configuration file and directories. Remove group and other write permissions.",
        ));
    }
    Ok(())
}

pub(super) fn folder(root: &Path, packs: bool, create: bool) -> io::Result<File> {
    #[cfg(test)]
    crate::tests::scroll::ACTIONS.hit();
    if !root.is_absolute() {
        return Err(io::Error::other("Use an absolute configuration folder."));
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let mut dir = File::from(openat2(
        CWD,
        root,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    trusted(&dir)?;
    for name in ["odyssey", "actions.d"]
        .into_iter()
        .take(if packs { 2 } else { 1 })
    {
        if create
            && let Err(e) = mkdirat(&dir, name, Mode::RWXU)
            && e != rustix::io::Errno::EXIST
        {
            return Err(e.into());
        }
        dir = File::from(openat(dir, name, flags, Mode::empty())?);
        trusted(&dir)?;
    }
    Ok(dir)
}

pub(super) fn read(dir: &File, name: &str) -> io::Result<String> {
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(openat(dir, name, flags, Mode::empty())?);
    trusted(&file)?;
    let info = file.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(io::Error::other(
            "Use a regular configuration file without links.",
        ));
    }
    let mut data = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(
            "Keep each action settings file within 64 KiB.",
        ));
    }
    Ok(data)
}

pub(super) fn load(root: &Path) -> Result<Vec<Action>, String> {
    match folder(root, false, false).and_then(|dir| read(&dir, "actions.conf")) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not load actions.conf. {e}")),
    }
}

// One literal argument per line. No shell, variable expansion or placeholders.
fn parse(text: &str) -> Result<Vec<Action>, String> {
    let mut items = Vec::<Action>::new();
    for (index, line) in text.lines().enumerate() {
        let error = |msg: &str| format!("Line {} in actions.conf. {msg}", index + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.chars().any(char::is_control) {
            return Err(error("Remove control characters."));
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let name = name.trim();
            if items.len() == MAX_ACTIONS {
                return Err(error("Choose up to 64 actions."));
            }
            if name.is_empty() || name.len() > 128 || items.iter().any(|a| a.label == name) {
                return Err(error("Give every action a distinct name up to 128 bytes."));
            }
            items.push(Action {
                label: name.into(),
                program: PathBuf::new(),
                args: vec![],
            });
            continue;
        }
        let Some(item) = items.last_mut() else {
            return Err(error("Start an action with [Name]."));
        };
        if let Some(program) = line.strip_prefix("Program=") {
            if !item.program.as_os_str().is_empty() || !Path::new(program).is_absolute() {
                return Err(error("Use one absolute program path per action."));
            }
            item.program = program.into();
        } else if let Some(arg) = line.strip_prefix("Arg=") {
            if item.args.len() == MAX_ARGS {
                return Err(error("Choose up to 64 fixed arguments."));
            }
            item.args.push(arg.into());
        } else {
            return Err(error("Expected [Name], Program= or Arg=."));
        }
    }
    if let Some(missing) = items.iter().find(|a| a.program.as_os_str().is_empty()) {
        return Err(format!("Missing Program= for {:?}.", missing.label));
    }
    Ok(items)
}
