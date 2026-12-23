use super::{COLORS, Choice, Decoration, SYMBOLS, Styles};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const NAME: &str = "folder-styles";
const LIMIT: u64 = 2 * 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Unsupported or damaged folder style settings",
    )
}

pub(super) fn read(dir: &Path) -> io::Result<Styles> {
    let mut styles = Styles::new();
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(dir.join(NAME))
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(styles),
        other => other?,
    };
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    if file.take(LIMIT + 1).read_to_string(&mut text)? as u64 > LIMIT {
        return Err(invalid());
    }
    let mut lines = text.lines();
    let version = lines.next().ok_or_else(invalid)?;
    if !matches!(version, "v1" | "v2") {
        return Err(invalid());
    }
    for line in lines {
        let mut parts = line.split_ascii_whitespace();
        let key = parts.next().ok_or_else(invalid)?;
        let color = parts
            .next()
            .and_then(|v| v.parse::<u8>().ok())
            .ok_or_else(invalid)?;
        let symbol = parts
            .next()
            .and_then(|v| v.parse::<u8>().ok())
            .ok_or_else(invalid)?;
        let background = if version == "v2" {
            parts
                .next()
                .and_then(|v| v.parse::<u8>().ok())
                .ok_or_else(invalid)?
        } else {
            0
        };
        if key.len() != 64
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
            || usize::from(color) > COLORS.len()
            || usize::from(symbol) >= SYMBOLS.len()
            || usize::from(background) > crate::style::BACKGROUNDS.len()
            || parts.next().is_some()
            || styles
                .insert(
                    key.to_owned(),
                    Decoration {
                        color,
                        symbol,
                        background,
                    },
                )
                .is_some()
        {
            return Err(invalid());
        }
    }
    Ok(styles)
}

pub(super) fn save(dir: &Path, keys: &[String], choice: Choice) -> io::Result<Styles> {
    super::super::ensure_directory(dir)?;
    // Serialize independent Odyssey processes too. Merge the latest file
    // under a stable lock; the settings file itself is atomically replaced.
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("folder-styles.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    let mut styles = read(dir)?;
    for key in keys {
        let next = choice.apply(styles.get(key).copied().unwrap_or_default());
        if next == Decoration::default() {
            styles.remove(key);
        } else {
            styles.insert(key.clone(), next);
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut out = io::BufWriter::new(&mut temp);
        writeln!(out, "v2")?;
        for (key, value) in &styles {
            writeln!(
                out,
                "{key} {} {} {}",
                value.color, value.symbol, value.background
            )?;
        }
        out.flush()?;
    }
    if temp.as_file().metadata()?.len() > LIMIT {
        return Err(io::Error::other("Too many saved folder styles"));
    }
    temp.persist(dir.join(NAME))?;
    Ok(styles)
}
