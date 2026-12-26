//! Out-of-process Linux diagnostic. Never print command lines, filenames or
//! mapping addresses. Read only on demand, outside timed launch comparisons.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::Path,
};

type Result<T> = io::Result<T>;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "incomplete process sample")
}

fn bucket(path: &str, exe: &str) -> &'static str {
    if path == exe {
        return "executable";
    }
    let name = path.rsplit('/').next().unwrap_or_default();
    if path == "[heap]" {
        "heap"
    } else if path.is_empty() || path.starts_with('[') {
        "anonymous_or_special"
    } else if path.starts_with("/SYSV")
        || path.starts_with("/memfd:")
        || path.starts_with("/dev/shm/")
    {
        "shared_buffers"
    } else if ["libLLVM", "libgallium", "libGL", "libEGL", "libvulkan"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        "graphics"
    } else if [
        "libgtk",
        "libgio",
        "libglib",
        "libgobject",
        "libpango",
        "libcairo",
        "libgdk",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        "gtk_stack"
    } else if name.ends_with(".ttf") || name.ends_with(".otf") {
        "fonts"
    } else if name.contains(".so") {
        "other_libraries"
    } else {
        "other_files"
    }
}

fn kib(value: &str) -> Result<u64> {
    value
        .trim()
        .strip_suffix(" kB")
        .and_then(|n| n.parse().ok())
        .ok_or_else(invalid)
}

fn mappings(text: &str, exe: &str) -> Result<BTreeMap<&'static str, u64>> {
    let mut totals = BTreeMap::new();
    let mut current = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Rss:") {
            *totals
                .entry(current.take().ok_or_else(invalid)?)
                .or_default() += kib(value)?;
        } else if line
            .split_ascii_whitespace()
            .next()
            .is_some_and(|s| s.contains('-'))
        {
            if current.is_some() {
                return Err(invalid());
            }
            let mut rest = line;
            for _ in 0..5 {
                let field = rest.split_ascii_whitespace().next().ok_or_else(invalid)?;
                rest = rest[field.len()..].trim_start();
            }
            current = Some(bucket(rest, exe));
        }
    }
    if totals.is_empty() || current.is_some() {
        return Err(invalid());
    }
    Ok(totals)
}

fn field(text: &str, name: &str) -> Result<u64> {
    kib(text
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .ok_or_else(invalid)?)
}

fn identity(dir: &Path) -> Result<u64> {
    let stat = fs::read(dir.join("stat"))?;
    // comm can contain spaces, parentheses or invalid UTF-8.
    String::from_utf8_lossy(&stat)
        .rsplit_once(')')
        .and_then(|(_, tail)| tail.split_ascii_whitespace().nth(19)?.parse().ok())
        .ok_or_else(invalid)
}

fn children(dir: &Path) -> Result<BTreeSet<u32>> {
    let mut set = BTreeSet::new();
    for task in fs::read_dir(dir.join("task"))? {
        let text = fs::read_to_string(task?.path().join("children"))?;
        for pid in text.split_ascii_whitespace() {
            set.insert(pid.parse().map_err(|_| invalid())?);
        }
    }
    Ok(set)
}

fn collect(pid: u32, rows: &mut Vec<Value>, seen: &mut BTreeSet<u32>) -> Result<u64> {
    if !seen.insert(pid) || seen.len() > 256 {
        return Err(invalid());
    }
    let dir = Path::new("/proc").join(pid.to_string());
    let start = identity(&dir)?;
    let before = children(&dir)?;
    let exe = fs::read_link(dir.join("exe"))?;
    let maps = fs::read(dir.join("smaps"))?;
    let groups = mappings(&String::from_utf8_lossy(&maps), &exe.to_string_lossy())?;
    let rollup = fs::read_to_string(dir.join("smaps_rollup"))?;
    let status = fs::read(dir.join("status"))?;
    let pss = field(&rollup, "Pss:")?;
    rows.push(json!({
        "role": if rows.is_empty() { "main" } else { "helper" },
        "rss_kib": field(&rollup,"Rss:")?,
        "peak_rss_kib": field(&String::from_utf8_lossy(&status),"VmHWM:")?,
        "private_dirty_kib": field(&rollup,"Private_Dirty:")?,
        "anonymous_kib": field(&rollup,"Anonymous:")?,
        "pss_kib": pss,
        "mapping_rss_kib": groups
    }));
    let mut total = pss;
    for child in &before {
        total += collect(*child, rows, seen)?;
    }
    if identity(&dir)? != start
        || children(&dir)? != before
        || exe != fs::read_link(dir.join("exe"))?
    {
        return Err(invalid());
    }
    Ok(total)
}

fn main() -> Result<()> {
    let pid = env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| io::Error::other("usage: memory-profile PID"))?;
    let mut rows = Vec::new();
    let total = collect(pid, &mut rows, &mut BTreeSet::new())?;
    println!("{}", json!({"processes":rows, "tree_pss_kib":total}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_do_not_disclose_paths() {
        let exe = "/home/private test/odyssey";
        let text = format!(
            "10-20 r-xp 00 00:02 3 {exe}\nRss:  8 kB\n20-30 rw-p 00 00:00 0\nRss: 4 kB\n30-40 r--p 00 00:03 3 /lib/libLLVM.so.2\nRss: 12 kB\n"
        );
        let result = mappings(&text, exe).unwrap();
        assert_eq!(result["graphics"], 12);
        assert_eq!(result["executable"], 8);
        assert_eq!(result["anonymous_or_special"], 4);
        assert!(!json!(result).to_string().contains("private"));
    }
    #[test]
    fn rejects_partial_data() {
        for text in [
            "",
            "Rss: 5 kB",
            "10-20 rw-p 00 00:00 0",
            "10-20 rw-p 00 00:00 0\nRss: -1 kB",
        ] {
            assert!(mappings(text, "app").is_err());
        }
    }
}
