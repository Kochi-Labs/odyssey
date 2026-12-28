//! Session filters belong to a specific pane. Only explicit folder layouts
//! persist a filter to disk. Keep the wire identifiers stable across releases.
use super::*;
use model::{Filter, ItemKind, NameMode};
const MODES: [(NameMode, &str); 8] = [
    (NameMode::Contains, "Contains"),
    (NameMode::StartsWith, "Starts with"),
    (NameMode::EndsWith, "Ends with"),
    (NameMode::Exact, "Exact name"),
    (NameMode::Wildcard, "Wildcard pattern"),
    (NameMode::Extension, "Extension"),
    (NameMode::Fuzzy, "Fuzzy"),
    (NameMode::Regex, "Regular expression"),
];
const KINDS: [(ItemKind, &str); 4] = [
    (ItemKind::All, "All items"),
    (ItemKind::Files, "Files"),
    (ItemKind::Folders, "Folders"),
    (ItemKind::Links, "Symbolic links"),
];
pub(super) fn encode(filter: Filter) -> usize {
    let m = MODES.iter().position(|x| x.0 == filter.mode).unwrap();
    let k = KINDS.iter().position(|x| x.0 == filter.kind).unwrap();
    m | k << 3 | usize::from(filter.match_case) << 5
}
pub(super) fn decode(n: usize) -> Option<Filter> {
    (n < 64).then(|| Filter {
        mode: MODES[n & 7].0,
        kind: KINDS[(n >> 3) & 3].0,
        match_case: n & 32 != 0,
    })
}
pub(super) fn summary(lang: usize, filter: Filter, query: &str) -> String {
    let tr = |label: &'static str| locale::translate(lang, label);
    let n = encode(filter);
    let mut s = tr(KINDS[(n >> 3) & 3].1).to_owned();
    if !query.is_empty() || filter.mode != NameMode::Contains {
        s.push_str("  ·  ");
        s.push_str(tr(MODES[n & 7].1));
    }
    if filter.match_case {
        s.push_str("  ·  ");
        s.push_str(tr("Match case"))
    }
    if !query.is_empty() {
        s.push_str("   ");
        s.push_str(query)
    }
    s
}
impl App {
    pub(super) fn filter_menu(&mut self, pos: Pos) -> Result<()> {
        let p = self.pane();
        let opts = p.folder.filter;
        let mut rows = Vec::new();
        for (i, (mode, label)) in MODES.iter().enumerate() {
            rows.push((150 + i, (*label).to_owned(), *mode == opts.mode));
        }
        for (i, (kind, label)) in KINDS.iter().enumerate() {
            rows.push((158 + i, (*label).to_owned(), *kind == opts.kind));
        }
        rows.push((162, "Match case".into(), opts.match_case));
        rows.push((163, "Reset options".into(), false));
        rows.push((164, "Clear filters".into(), false));
        if p.folder.has_filter()
            && p.folder.filter_error().is_none()
            && p.folder.query.len() <= 4096
        {
            rows.push((165, "Save name filter".into(), false));
        }
        if !p.saved_filters.is_empty() {
            rows.push((166, "Clear saved filters".into(), false));
        }
        for (i, (opt, q)) in p.saved_filters.iter().enumerate() {
            let display = summary(self.prefs.language, *opt, q)
                .replace('&', "&&")
                .chars()
                .take(80)
                .collect();
            rows.push((170 + i, display, false));
        }
        let id = popups::show(self, A::FilterOptions, pos, &rows)?;
        let p = self.p();
        let f = &mut p.folder;
        match id {
            150..=157 => f.filter.mode = MODES[id - 150].0,
            158..=161 => f.filter.kind = KINDS[id - 158].0,
            162 => f.filter.match_case = !f.filter.match_case,
            163 => f.filter = Filter::default(),
            164 => {
                self.reset_search();
                return Ok(());
            }
            165 => {
                let item = (f.filter, f.query.clone());
                p.saved_filters.retain(|old| old != &item);
                p.saved_filters.insert(0, item);
                p.saved_filters.truncate(12);
                return Ok(());
            }
            166 => {
                p.saved_filters.clear();
                return Ok(());
            }
            170..=181 => {
                (f.filter, f.query) = p.saved_filters[id - 170].clone();
            }
            _ => return Ok(()),
        }
        let query = f.query.clone();
        self.search(query);
        if self.editing == Some(Edit::Search) || matches!(id, 150..=157 | 162) {
            self.begin_edit(Edit::Search)
        }
        Ok(())
    }
    pub(super) fn reset_search(&mut self) {
        let p = self.p();
        p.folder.clear_filter();
        p.scroll = 0;
        p.preview = None;
        self.load_preview();
        self.redraw();
    }
}
#[test]
fn persisted_filter_options_are_bounded_and_round_trip() {
    for n in 0..64 {
        assert_eq!(encode(decode(n).unwrap()), n);
    }
    assert_eq!(decode(0), Some(Filter::default()));
    assert!(decode(64).is_none());
}
