//! Searches human-readable commands and shortcuts. Only a fixed set of
//! non-destructive actions is available. Text is never interpreted as code.
use super::*;

type Command = (usize, &'static str, &'static str);
const CATALOG: &[Command] = &[
    (30, "Icons", "Ctrl+1"),
    (31, "List", "Ctrl+2"),
    (32, "Columns", "F4"),
    (33, "Gallery", "Ctrl+4"),
    (29, "Split view", "F3"),
    (34, "Show sidebar", "F9"),
    (35, "Show status bar", ""),
    (6, "Preview", "Space"),
    (37, "Sort and filter…", ""),
    (118, "Search options", "Alt+Down"),
    (39, "Search subfolders", "Ctrl+Shift+F"),
    (25, "Show hidden files", "Ctrl+H"),
    (26, "Show file extensions", ""),
    (36, "Trash animations", ""),
    (28, "New tab", "Ctrl+T"),
    (19, "New folder", "Ctrl+Shift+N"),
    (120, "Home", "Alt+Home"),
    (121, "Recents", ""),
    (122, "Trash", ""),
    (123, "Connect to Server", ""),
    (130, "Edit folder path", "Ctrl+L"),
    (131, "Search", "Ctrl+F"),
    (132, "Refresh", "Ctrl+R"),
    (133, "Parent folder", "Alt+Up"),
    (134, "Zoom in", "Ctrl++"),
    (135, "Zoom out", "Ctrl+-"),
    (136, "Reset zoom", "Ctrl+0"),
    (137, "Group", ""),
    (1, "Select all", "Ctrl+A"),
    (2, "Clear selection", "Esc"),
    (3, "Invert selection", ""),
    (5, "Open in new tab", ""),
    (10, "Rename", "F2"),
    (11, "Properties", "Alt+Enter"),
    (12, "Tags", ""),
    (38, "File Operations", "Ctrl+J"),
    (45, "Review interrupted operations…", ""),
    (47, "Compare folders…", ""),
    (48, "Copy paths", ""),
    (85, "Search index…", ""),
    (86, "Search indexed names…", "Ctrl+I"),
    (87, "Build or rebuild this folder’s index", "Ctrl+Shift+I"),
    (40, "Search file contents", "Ctrl+Shift+Enter"),
    (41, "Find duplicates", ""),
    (109, "Save view and filter for this folder", ""),
    (112, "Terminal panel", "Ctrl+\u{60}"),
    (42, "Open terminal here", "Ctrl+Shift+O"),
    (91, "Language…", ""),
    (70, "Dark", ""),
    (71, "Light", ""),
    (72, "Ice Blue", ""),
    (73, "Burgundy", ""),
    (106, "Manage custom app…", ""),
    (114, "Manage action packs…", ""),
    (115, "Customize toolbar…", ""),
    (183, "Customize this folder…", ""),
];

pub(super) struct Finder {
    pub(super) items: Vec<Command>,
    pub(super) cursor: usize,
    pub(super) shortcuts: bool,
    pub(super) archive: Option<(String, Vec<String>)>,
}
impl Finder {
    pub(super) fn label(&self, i: usize) -> Option<&str> {
        let (id, text, _) = *self.items.get(i)?;
        match &self.archive {
            Some((_, files)) => files.get(id).map(String::as_str),
            None => Some(text),
        }
    }
    pub(super) fn step(&mut self, by: i32) {
        self.cursor = self
            .cursor
            .saturating_add_signed(by as isize)
            .min(self.items.len().saturating_sub(1));
    }
    fn filter(&mut self, query: &str, language: usize, selected: bool, local: bool, split: bool) {
        let query = query.to_lowercase();
        self.items.clear();
        self.cursor = 0;
        if let Some((_, files)) = &self.archive {
            for (index, name) in files.iter().enumerate() {
                if query.is_empty() || name.to_lowercase().contains(&query) {
                    self.items.push((index, "", ""));
                }
            }
            return;
        }
        for &(id, label, key) in CATALOG {
            if (self.shortcuts && key.is_empty())
                || (matches!(id, 5 | 10..=12 | 48) && !selected)
                || (matches!(id, 19 | 40 | 41 | 42 | 85..=87 | 109 | 112 | 183) && !local)
                || (id == 47 && !split)
            {
                continue;
            }
            let translated = locale::translate(language, label);
            let group = match id {
                30..=36 => "view",
                70..=73 => "theme",
                85..=87 => "index",
                _ => "",
            };
            let words = format!("{group} {label} {translated} {key}").to_lowercase();
            if query.split_whitespace().all(|part| words.contains(part)) {
                self.items.push((id, translated, key))
            }
        }
    }
}
impl App {
    pub(super) fn open_commands(&mut self, shortcuts: bool) {
        self.finder = Some(Box::new(Finder {
            items: Vec::new(),
            cursor: 0,
            shortcuts,
            archive: None,
        }));
        self.begin_edit(Edit::Commands);
        self.filter_commands();
    }
    pub(super) fn browse_archive(&mut self, title: String, files: Vec<String>) {
        self.finder = Some(Box::new(Finder {
            items: vec![],
            cursor: 0,
            shortcuts: false,
            archive: Some((title, files)),
        }));
        self.begin_edit(Edit::Commands);
        self.filter_commands();
    }
    pub(super) fn filter_commands(&mut self) {
        let query = self.edit_text();
        let selected = !self.pane().folder.selected.is_empty();
        let local = self.pane().title.is_none();
        let split = self.tab().right.is_some();
        if let Some(f) = self.finder.as_mut() {
            f.filter(&query, self.prefs.language, selected, local, split)
        }
    }
    pub(super) fn command_key(&mut self, k: VIRTUAL_KEY) -> Result<bool> {
        if k == VK_ESCAPE {
            self.finish_edit(false)?;
            return Ok(true);
        }
        let Some(f) = self.finder.as_mut() else {
            return Ok(false);
        };
        match k {
            VK_DOWN => f.step(1),
            VK_UP => f.step(-1),
            VK_PRIOR => f.step(-5),
            VK_NEXT => f.step(5),
            VK_RETURN => {
                let cursor = f.cursor;
                self.run_command(cursor)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub(super) fn run_command(&mut self, i: usize) -> Result<()> {
        let Some(&(id, _, _)) = self.finder.as_ref().and_then(|f| f.items.get(i)) else {
            return Ok(());
        };
        // Archive indices are data. Never dispatch them as action IDs.
        if let Some(f) = self.finder.as_mut()
            && let Some((title, names)) = &f.archive
        {
            f.cursor = i;
            unsafe {
                MessageBoxW(
                    Some(self.hwnd),
                    &HSTRING::from(&names[id]),
                    &HSTRING::from(title),
                    MB_OK,
                );
            }
            return Ok(());
        }
        self.finish_edit(false)?;
        let paths = if matches!(id, 5 | 10..=12 | 48) {
            self.pane().folder.selection()
        } else {
            vec![]
        };
        self.dispatch(
            id,
            (self.edit_left(self.size().0), self.tab_height() + 54),
            paths,
        )
    }
}
#[test]
fn search_catalog_filters_context_and_matches_words_and_bindings() {
    let mut f = Finder {
        items: vec![],
        cursor: 0,
        shortcuts: false,
        archive: None,
    };
    f.filter("gallery view", 0, false, true, false);
    assert_eq!(f.items.len(), 1);
    assert_eq!(f.items[0].0, 33);
    f.filter("CTRL+j", 0, false, true, false);
    assert_eq!(f.items[0].0, 38);
    f.filter("", 0, false, false, false);
    assert!(
        f.items
            .iter()
            .all(|e| !matches!(e.0, 5 | 10 | 11 | 13 | 19 | 47 | 112))
    );
    f.step(500);
    assert_eq!(f.cursor, f.items.len() - 1);
    f.filter("missing-no-command", 1, true, true, true);
    f.step(-1);
    assert_eq!(f.cursor, 0);
    f.shortcuts = true;
    f.filter("", 1, true, true, true);
    assert!(f.items.iter().all(|e| !e.2.is_empty()));
    f.archive = Some((
        "Test.zip".into(),
        (0..300).map(|i| format!("entry-{i}")).collect(),
    ));
    f.filter("ENTRY-233", 0, false, false, false);
    assert_eq!(f.label(0), Some("entry-233"));
    assert_eq!(f.label(1), None);
}
