use super::*;
use std::{env, time::UNIX_EPOCH};
pub(super) fn home() -> PathBuf {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}
fn config() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(home)
        .join("Odyssey")
        .join("desktop-v1.txt")
}
#[derive(Clone)]
pub(super) struct Layout {
    pub path: PathBuf,
    pub zoom: Option<i32>,
    pub view: View,
    pub sort: Sort,
    pub reverse: bool,
    pub grouped: bool,
    pub filter: String,
    pub options: model::Filter,
}
impl Layout {
    pub fn capture(p: &Pane) -> Option<Self> {
        if p.title.is_some()
            || p.folder.filter_error().is_some()
            || p.folder.query.len() > 4096
            || p.folder.query.contains(['\t', '\n', '\r'])
            || p.folder.path.to_str().is_none()
        {
            return None;
        }
        Some(Self {
            path: p.folder.path.clone(),
            zoom: Some(p.zoom),
            view: p.view,
            sort: p.folder.sort,
            reverse: p.folder.reverse,
            grouped: p.grouped,
            filter: p.folder.query.clone(),
            options: p.folder.filter,
        })
    }
    fn parse(v: &str) -> Option<Self> {
        let mut fields = v.splitn(6, '\t');
        let view = match fields.next()? {
            "Grid" => View::Grid,
            "List" => View::List,
            "Gallery" => View::Gallery,
            "Columns" => View::Columns,
            _ => return None,
        };
        let sort = match fields.next()? {
            "Name" => Sort::Name,
            "Size" => Sort::Size,
            "Type" => Sort::Type,
            "Modified" => Sort::Modified,
            _ => return None,
        };
        let reverse = fields.next()? == "1";
        let grouped = fields.next()? == "1";
        let filter = fields.next()?;
        let path = PathBuf::from(fields.next()?);
        (filter.len() <= 4096 && path.is_absolute()).then(|| Self {
            path,
            zoom: None,
            view,
            sort,
            reverse,
            grouped,
            filter: filter.to_owned(),
            options: model::Filter::default(),
        })
    }
}
#[derive(Default)]
pub(super) struct Preferences {
    pub styles: appearance::Styles,
    pub toolbar_hidden: u16,
    pub layouts: Vec<Layout>,
    pub language: usize,
    pub exclusions: String,
    pub view: View,
    pub zoom: i32,
    pub theme: usize,
    pub sidebar: bool,
    pub status: bool,
    pub animations: bool,
    pub hidden: bool,
    pub extensions: bool,
    pub pins: Vec<PathBuf>,
    pub tags: Vec<(PathBuf, usize)>,
    pub recents: Vec<PathBuf>,
    pub sort: Sort,
    pub reverse: bool,
}
impl Preferences {
    pub fn load() -> Self {
        Self::parse(&fs::read_to_string(config()).unwrap_or_default())
    }
    fn parse(data: &str) -> Self {
        let mut s = Self {
            zoom: 76,
            sidebar: true,
            status: true,
            animations: true,
            extensions: true,
            ..Default::default()
        };
        for line in data.lines() {
            let Some((k, v)) = line.split_once('\t') else {
                continue;
            };
            match k {
                "language" => s.language = v.parse::<usize>().ok().filter(|i| *i <= 4).unwrap_or(0),
                "exclusions" if v.len() <= 4096 => s.exclusions = v.into(),
                "style" if s.styles.len() < 4096 => {
                    if let Some((k, style)) = appearance::Style::parse(v) {
                        s.styles.insert(k, style);
                    }
                }
                "toolbar_hidden" => s.toolbar_hidden = v.parse::<u16>().unwrap_or(0) & 63,
                "layout3" if s.layouts.len() < 64 => {
                    if let Some((bits, rest)) = v.split_once('\t')
                        && let Some(options) = bits.parse().ok().and_then(filters::decode)
                        && let Some((zoom, rest)) = rest.split_once('\t')
                        && let Some(mut layout) = Layout::parse(rest)
                    {
                        layout.options = options;
                        layout.zoom = zoom.parse::<i32>().ok().filter(|v| (68..=108).contains(v));
                        s.layouts.push(layout);
                    }
                }
                "layout2" if s.layouts.len() < 64 => {
                    if let Some((zoom, rest)) = v.split_once('\t')
                        && let Some(mut layout) = Layout::parse(rest)
                    {
                        layout.zoom = zoom.parse::<i32>().ok().filter(|v| (68..=108).contains(v));
                        s.layouts.push(layout);
                    }
                }
                "layout" if s.layouts.len() < 64 => {
                    if let Some(layout) = Layout::parse(v) {
                        s.layouts.push(layout)
                    }
                }
                "status" => s.status = v == "1",
                "sidebar" => s.sidebar = v == "1",
                "animations" => s.animations = v == "1",
                "hidden" => s.hidden = v == "1",
                "extensions" => s.extensions = v == "1",
                "reverse" => s.reverse = v == "1",
                "sort" => {
                    s.sort = match v {
                        "Size" => Sort::Size,
                        "Modified" => Sort::Modified,
                        "Type" => Sort::Type,
                        _ => Sort::Name,
                    }
                }
                "theme" => s.theme = v.parse::<usize>().unwrap_or(0).min(3),
                "zoom" => s.zoom = v.parse::<i32>().unwrap_or(76).clamp(44, 128),
                "view" => {
                    s.view = match v {
                        "List" => View::List,
                        "Columns" => View::Columns,
                        "Gallery" => View::Gallery,
                        _ => View::Grid,
                    }
                }
                "pin" if Path::new(v).is_absolute() => s.pins.push(v.into()),
                "recent" if Path::new(v).is_absolute() => s.recents.push(v.into()),
                "tag" => {
                    if let Some((tag, path)) = v.split_once('\t')
                        && let Ok(i) = tag.parse::<usize>()
                        && i <= TAGS.len()
                        && Path::new(path).is_absolute()
                    {
                        s.tags.push((path.into(), i))
                    }
                }
                _ => {}
            }
        }
        s
    }
    pub fn save(&self) -> io::Result<()> {
        let mut data = format!(
            "theme\t{}\nzoom\t{}\nview\t{:?}\nsort\t{:?}\n",
            self.theme, self.zoom, self.view, self.sort
        );
        for (k, v) in [
            ("sidebar", self.sidebar),
            ("animations", self.animations),
            ("status", self.status),
            ("extensions", self.extensions),
            ("hidden", self.hidden),
            ("reverse", self.reverse),
        ] {
            data.push_str(&format!("{k}\t{}\n", v as u8))
        }
        data.push_str(&format!("language\t{}\n", self.language));
        data.push_str(&format!("exclusions\t{}\n", self.exclusions));
        data.push_str(&format!("toolbar_hidden\t{}\n", self.toolbar_hidden));
        for (&k, &style) in &self.styles {
            data.push_str(&style.save(k));
        }
        for l in &self.layouts {
            data.push_str(&format!(
                "layout3\t{}\t{}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\n",
                filters::encode(l.options),
                l.zoom.unwrap_or(0),
                l.view,
                l.sort,
                l.reverse as u8,
                l.grouped as u8,
                l.filter,
                l.path.display()
            ));
        }
        for p in &self.pins {
            data.push_str(&format!("pin\t{}\n", p.display()))
        }
        for p in &self.recents {
            data.push_str(&format!("recent\t{}\n", p.display()))
        }
        for (p, i) in &self.tags {
            data.push_str(&format!("tag\t{i}\t{}\n", p.display()))
        }
        let path = config();
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }
    pub fn apply(&self, p: &mut Pane) {
        // Accept older previews' wider continuous range, snap at display time.
        p.zoom = 68 + 8 * Pane::zoom_index(self.zoom) as i32;
        if let Some(l) = self.layouts.iter().find(|l| l.path == p.folder.path) {
            if let Some(zoom) = l.zoom {
                p.zoom = 68 + 8 * Pane::zoom_index(zoom) as i32;
            }
            p.view = l.view;
            p.grouped = l.grouped;
            p.folder.query = l.filter.clone();
            p.folder.filter = l.options;
            p.folder.sort = l.sort;
            p.folder.reverse = l.reverse;
            p.folder.rebuild();
        } else {
            p.view = self.view;
            p.grouped = false;
            self.configure(&mut p.folder);
        }
        if p.view != View::Columns {
            p.ancestors.clear();
        }
    }
    pub fn configure(&self, f: &mut Folder) {
        f.extensions = self.extensions;
        if f.hidden != self.hidden || f.sort != self.sort || f.reverse != self.reverse {
            f.hidden = self.hidden;
            f.sort = self.sort;
            f.reverse = self.reverse;
            f.rebuild()
        }
    }
    pub fn entries(paths: impl Iterator<Item = PathBuf>) -> Vec<model::Entry> {
        paths
            .filter_map(|p| {
                let m = p.metadata().ok()?;
                let modified = m
                    .modified()
                    .ok()?
                    .duration_since(UNIX_EPOCH)
                    .ok()?
                    .as_secs();
                Some(model::Entry::new(
                    p.into_os_string(),
                    m.is_dir(),
                    m.len(),
                    modified,
                ))
            })
            .collect()
    }
}
#[test]
fn named_layout_is_scoped_and_rejects_a_relative_path() {
    let prefs = Preferences::parse(
        "layout\tList\tSize\t1\t1\tphoto\tC:\\Ω\nlayout\tGrid\tName\t0\t0\t\trelative",
    );
    assert_eq!(prefs.layouts.len(), 1);
    let item = &prefs.layouts[0];
    assert!(item.grouped && item.reverse);
    assert_eq!(item.filter, "photo");
    assert_eq!(item.zoom, None);
    let prefs =
        Preferences::parse("toolbar_hidden\t65535\nlayout2\t92\tList\tSize\t1\t1\tphoto\tC:\\Ω\n");
    assert_eq!(prefs.toolbar_hidden, 63);
    assert_eq!(prefs.layouts[0].zoom, Some(92));
    let v3 = Preferences::parse(
        "layout3\t37\t100\tGrid\tType\t0\t0\tPDF\tC:\\Projects\nlayout3\t100\t68\tGrid\tName\t0\t0\t\tC:\\Other",
    );
    assert_eq!(v3.layouts.len(), 1);
    assert_eq!(v3.layouts[0].options.mode, model::NameMode::Extension);
    assert!(v3.layouts[0].options.match_case);
    assert_eq!(v3.layouts[0].zoom, Some(100));
}
#[test]
fn new_profiles_use_grid_and_keep_explicit_choices() {
    assert_eq!(Preferences::parse("").view, View::Grid);
    assert_eq!(Preferences::parse("view\tList\n").view, View::List);
}
#[test]
fn settings_preserve_unicode_and_bounds() {
    let s = Preferences::parse(
        "sidebar\t0\nanimations\t0\nzoom\t10000\npin\tC:\\Ω\nview\tGallery\nsort\tModified\n",
    );
    assert!(!s.sidebar && !s.animations);
    assert_eq!(s.zoom, 128);
    assert_eq!(s.pins.len(), 1);
    assert_eq!(s.sort, Sort::Modified);
    assert_eq!(s.view, View::Gallery);
}
