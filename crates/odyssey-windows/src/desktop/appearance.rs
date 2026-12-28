//! Optional local folder decorations. Never write sidecars in the user's files.
use super::*;
use sha2::{Digest, Sha256};

const EMBLEMS: [(&str, &str); 10] = [
    ("No symbol", "dir-"),
    ("Star", "dir-star"),
    ("Heart", "dir-heart"),
    ("Music", "dir-music"),
    ("Photos", "dir-photo"),
    ("Video", "dir-video"),
    ("Cloud", "dir-cloud"),
    ("Home", "dir-home"),
    ("Downloads", "dir-download"),
    ("Documents", "dir-document"),
];
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Style {
    color: usize,
    emblem: usize,
    tint: bool,
}
pub(super) type Styles = std::collections::BTreeMap<u128, Style>;
fn key(path: &Path) -> u128 {
    let hash = Sha256::digest(path.as_os_str().as_encoded_bytes());
    u128::from_le_bytes(hash[..16].try_into().unwrap())
}
impl Style {
    pub fn parse(line: &str) -> Option<(u128, Self)> {
        let (hash, rest) = line.split_once('\t')?;
        let mut fields = rest.split('\t');
        let color = fields.next()?.parse().ok()?;
        let emblem = fields.next()?.parse().ok()?;
        let tint = match fields.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        if color > TAGS.len() || emblem >= EMBLEMS.len() || fields.next().is_some() {
            return None;
        }
        Some((
            u128::from_str_radix(hash, 16).ok()?,
            Self {
                color,
                emblem,
                tint,
            },
        ))
    }
    pub fn save(self, id: u128) -> String {
        format!(
            "style\t{id:032x}\t{}\t{}\t{}\n",
            self.color,
            self.emblem,
            u8::from(self.tint)
        )
    }
    fn color(self, accent: u32) -> u32 {
        if self.color == 0 {
            crate::draw::folder_tint(accent)
        } else {
            TAGS[self.color - 1].1
        }
    }
    pub fn paint(self, g: &Canvas, area: Area, accent: u32) {
        g.icon(
            area.0,
            area.1,
            area.2,
            EMBLEMS[self.emblem].1,
            self.color(accent),
        )
    }
    pub fn background(self, bg: u32, accent: u32) -> u32 {
        if !self.tint {
            return bg;
        }
        let tint = self.color(accent);
        let channel =
            |shift: u32| ((((bg >> shift) & 255) * 9 + ((tint >> shift) & 255)) / 10) << shift;
        channel(16) | channel(8) | channel(0)
    }
}
impl Preferences {
    pub fn style(&self, path: &Path) -> Option<Style> {
        if self.styles.is_empty() {
            return None;
        }
        self.styles.get(&key(path)).copied()
    }
    pub fn decoration(&self, folder: &Folder, i: usize, dir: bool) -> Option<Style> {
        if dir && !self.styles.is_empty() {
            self.style(&folder.item(i))
        } else {
            None
        }
    }
}
impl App {
    pub(super) fn decorate(&mut self, paths: &[PathBuf], pos: Pos) -> Result<()> {
        if paths.is_empty() || paths.len() > 1024 {
            return Err(Error::new(E_INVALIDARG, "Select up to 1,024 folders."));
        }
        let mut keys = Vec::with_capacity(paths.len());
        for p in paths {
            if !preview::local(p)
                || !fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !model::is_link(&m))
            {
                return Err(Error::new(
                    E_INVALIDARG,
                    "Choose local folders without links.",
                ));
            }
            keys.push(key(p));
        }
        let styles = &self.prefs.styles;
        let current: Vec<_> = keys
            .iter()
            .map(|k| styles.get(k).copied().unwrap_or_default())
            .collect();
        let mut rows = vec![(
            1,
            "Default color".into(),
            current.iter().all(|s| s.color == 0),
        )];
        for (i, (label, _)) in TAGS.iter().enumerate() {
            rows.push((
                2 + i,
                (*label).into(),
                current.iter().all(|s| s.color == i + 1),
            ))
        }
        for (i, (label, _)) in EMBLEMS.iter().enumerate() {
            rows.push((
                10 + i,
                (*label).into(),
                current.iter().all(|s| s.emblem == i),
            ))
        }
        let tinted = current.iter().all(|s| s.tint);
        rows.push((20, "Tint folder background".into(), tinted));
        rows.push((21, "Restore defaults".into(), false));
        let id = popups::show(self, A::Decorate, pos, &rows)?;
        if id == 0 {
            return Ok(());
        }
        let mut next = styles.clone();
        for (k, mut s) in keys.into_iter().zip(current) {
            match id {
                1..=8 => s.color = id - 1,
                10..=19 => s.emblem = id - 10,
                20 => s.tint = !tinted,
                21 => s = Style::default(),
                _ => return Ok(()),
            }
            if s == Style::default() {
                next.remove(&k);
            } else {
                next.insert(k, s);
            }
        }
        if next.len() > 4096 {
            return Err(Error::new(E_FAIL, "Folder appearance limit reached."));
        }
        self.prefs.styles = next;
        self.persist();
        Ok(())
    }
}
#[test]
fn decorations_round_trip_without_path_and_reject_unknown_indices() {
    let path = Path::new(r"C:\Studio\Ω");
    let style = Style {
        color: 4,
        emblem: 3,
        tint: true,
    };
    let line = style.save(key(path));
    assert!(!line.contains("Studio"));
    assert_eq!(
        Style::parse(line.trim().strip_prefix("style\t").unwrap()),
        Some((key(path), style))
    );
    assert_eq!(Style::parse("4\t9\t0\t0"), None);
    assert_eq!(Style::parse("4\t0\t12\t0"), None);
    assert_ne!(style.background(0x222222, 0), 0x222222);
}
