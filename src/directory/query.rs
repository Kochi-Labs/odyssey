//! Compile once per edit. Both scopes use the same name and type tests.
//! The directory model owns a single boxed query, never one per entry.
use super::{Entry, FilenameMatcher};
use gtk::{gio, glib};
use std::ffi::OsStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NameMode {
    #[default]
    Contains,
    StartsWith,
    EndsWith,
    Exact,
    Pattern,
    Extension,
    Fuzzy,
    Regex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ItemKind {
    #[default]
    Any,
    Files,
    Folders,
    Links,
}

impl ItemKind {
    pub fn accepts(self, kind: gio::FileType, link: bool) -> bool {
        let link = link || kind == gio::FileType::SymbolicLink;
        match self {
            Self::Any => true,
            Self::Files => !link && kind == gio::FileType::Regular,
            Self::Folders => !link && kind == gio::FileType::Directory,
            Self::Links => link,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchOptions {
    pub mode: NameMode,
    pub kind: ItemKind,
    pub case_sensitive: bool,
}

impl SearchOptions {
    pub fn active(self, text: &str) -> bool {
        self.kind != ItemKind::Any || !text.is_empty()
    }
}

// The larger variant already lives on the heap in the model, and on the
// worker stack during a walk. Avoid an extra indirection for ordinary search.
#[allow(clippy::large_enum_variant)]
enum NameTest {
    All,
    Literal(FilenameMatcher),
    Sensitive(String),
    Pattern(String),
    Anchored(NameMode, String),
    Extensions(Vec<String>),
    Fuzzy(String),
    Regex(regex::Regex),
    Invalid,
}

pub(crate) struct SearchQuery {
    pub options: SearchOptions,
    name: NameTest,
}

impl SearchQuery {
    pub fn new(text: &str, options: SearchOptions) -> Self {
        let prepare = |value: &str| {
            if options.case_sensitive {
                value.to_owned()
            } else {
                glib::casefold(value).into()
            }
        };
        let name = match options.mode {
            _ if text.is_empty() => NameTest::All,
            NameMode::Contains if !options.case_sensitive => {
                NameTest::Literal(FilenameMatcher::new(text))
            }
            NameMode::Contains => NameTest::Sensitive(text.into()),
            NameMode::Pattern if !text.contains('?') => {
                // Simple globs need only one comparison per name. Keep the
                // scalar-aware wildcard matcher for interior stars and '?'.
                let core = text.trim_matches('*');
                if core.is_empty() {
                    NameTest::All
                } else if core.contains('*') {
                    NameTest::Pattern(text.into())
                } else {
                    match (text.starts_with('*'), text.ends_with('*')) {
                        (true, true) if options.case_sensitive => NameTest::Sensitive(core.into()),
                        (true, true) => NameTest::Literal(FilenameMatcher::new(core)),
                        (true, false) => NameTest::Anchored(NameMode::EndsWith, prepare(core)),
                        (false, true) => NameTest::Anchored(NameMode::StartsWith, prepare(core)),
                        (false, false) => NameTest::Anchored(NameMode::Exact, prepare(core)),
                    }
                }
            }
            NameMode::Pattern => NameTest::Pattern(text.into()),
            NameMode::Fuzzy => NameTest::Fuzzy(prepare(text)),
            NameMode::Regex => {
                // Limit the parser input, compiled program and lazy DFA cache
                // independently. Never treat a failed compile as a wildcard.
                if text.len() > 1024 {
                    NameTest::Invalid
                } else {
                    regex::RegexBuilder::new(text)
                        .case_insensitive(!options.case_sensitive)
                        .nest_limit(32)
                        .size_limit(256 * 1024)
                        .dfa_size_limit(128 * 1024)
                        .build()
                        .map_or(NameTest::Invalid, NameTest::Regex)
                }
            }
            NameMode::Extension => NameTest::Extensions(
                text.split(',')
                    .map(str::trim)
                    .map(|s| s.strip_prefix('.').unwrap_or(s))
                    .filter(|s| !s.is_empty())
                    .map(|s| prepare(&format!(".{s}")))
                    .collect(),
            ),
            _ => NameTest::Anchored(options.mode, prepare(text)),
        };
        Self { options, name }
    }

    pub fn invalid(&self) -> bool {
        matches!(self.name, NameTest::Invalid)
    }

    pub fn literal(&self) -> Option<&FilenameMatcher> {
        match &self.name {
            NameTest::Literal(query) if self.options.kind == ItemKind::Any => Some(query),
            _ => None,
        }
    }

    pub fn refines(&self, previous: &Self) -> bool {
        if self.options != previous.options {
            return false;
        }
        match (&self.name, &previous.name) {
            (NameTest::Literal(new), NameTest::Literal(old)) => new.refines(old),
            (NameTest::Sensitive(new), NameTest::Sensitive(old))
            | (NameTest::Fuzzy(new), NameTest::Fuzzy(old)) => new.contains(old),
            // Adding '*' or another extension may broaden a query.
            _ => false,
        }
    }

    #[inline]
    pub fn matches_entry(&self, entry: &Entry) -> bool {
        if self.options.kind != ItemKind::Any
            && !self
                .options
                .kind
                .accepts(entry.file_type(), entry.is_symlink())
        {
            return false;
        }
        // GIO may add a localized invalid-encoding warning after the name.
        // Keep it out of anchored matches, using the Trash display alias
        // rather than a provider's internal Trash key.
        if self.options.mode != NameMode::Contains && entry.grouping_name().to_str().is_none() {
            return self.matches(&glib::filename_display_name(entry.grouping_name()));
        }
        self.matches(entry.display_name())
    }

    #[inline]
    pub fn matches_filename(&self, name: &OsStr) -> bool {
        match &self.name {
            NameTest::Literal(q) => q.matches_filename(name),
            NameTest::All => true,
            _ => match name.to_str() {
                Some(name) => self.matches(name),
                None => self.matches(&glib::filename_display_name(name)),
            },
        }
    }

    pub fn matches(&self, name: &str) -> bool {
        let sensitive = self.options.case_sensitive;
        match &self.name {
            NameTest::All => true,
            NameTest::Literal(q) => q.matches(name),
            NameTest::Sensitive(q) => name.contains(q),
            NameTest::Pattern(q) => crate::pattern::matches(q, name, sensitive),
            NameTest::Regex(pattern) => pattern.is_match(name),
            NameTest::Invalid => false,
            test => {
                // Fold at most once, and never allocate for ASCII candidates.
                let folded;
                let name = if sensitive || name.is_ascii() {
                    name
                } else {
                    folded = glib::casefold(name);
                    folded.as_str()
                };
                let equal = |value: &str, needle: &str| {
                    if sensitive {
                        value == needle
                    } else {
                        value.eq_ignore_ascii_case(needle)
                    }
                };
                let ends = |suffix: &str| {
                    name.len()
                        .checked_sub(suffix.len())
                        .and_then(|i| name.get(i..))
                        .is_some_and(|s| equal(s, suffix))
                };
                match test {
                    NameTest::Fuzzy(needle) => {
                        // Match Unicode scalars, never individual bytes of a
                        // multibyte character. Both strings are already folded
                        // except for the allocation-free ASCII name path.
                        let mut remaining = name.chars();
                        needle.chars().all(|expected| {
                            remaining.any(|ch| {
                                ch == expected || (!sensitive && ch.eq_ignore_ascii_case(&expected))
                            })
                        })
                    }
                    NameTest::Anchored(mode, needle) => match mode {
                        NameMode::StartsWith => {
                            name.get(..needle.len()).is_some_and(|s| equal(s, needle))
                        }
                        NameMode::EndsWith => ends(needle),
                        NameMode::Exact => equal(name, needle),
                        _ => unreachable!(),
                    },
                    NameTest::Extensions(suffixes) => {
                        suffixes.iter().any(|s| name.len() > s.len() && ends(s))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_regex_does_not_match_or_broaden_the_filter() {
        let options = SearchOptions {
            mode: NameMode::Regex,
            ..Default::default()
        };
        for pattern in [
            "[",
            "(?=foo)",
            "a{10000000}",
            &"a".repeat(1025),
            &"(".repeat(40),
        ] {
            let query = SearchQuery::new(pattern, options);
            assert!(query.invalid(), "{pattern}");
            assert!(!query.matches(pattern));
            assert!(!query.matches_filename(OsStr::new("foo")));
            assert!(query.literal().is_none());
        }
        assert!(SearchQuery::new("", options).matches("any"));
        let previous = SearchQuery::new("foo", options);
        assert!(!SearchQuery::new("foo|bar", options).refines(&previous));
    }

    #[test]
    fn advanced_name_tests_preserve_literals_and_unicode() {
        use NameMode::*;
        for (mode, text, hit, miss) in [
            (Contains, "*.txt", "a*.TXT", "readme.txt"),
            (Fuzzy, "ssπ", "Straße-Π", "Π-Straße"),
            (Fuzzy, "rpt", "Report.PDF", "portrait"),
            (Fuzzy, "字字", "字-字", "文字"),
            (Regex, r"^文[0-9]+\.txt$", "文12.TXT", "文.txt"),
            (Regex, r"^π", "Π.png", "aπ"),
            (StartsWith, "strasse", "Straße-1", "aStraße"),
            (EndsWith, "STRASSE", "Hauptstraße", "Straße.pdf"),
            (Exact, "STRASSE", "Straße", "Straße.txt"),
            (Pattern, "*.PDF", "Note.pdf", "a.pdf.zip"),
            (Pattern, "STRASSE", "Straße", "Straße.md"),
            (Pattern, "[x]*", "[x] file", "x"),
            (Pattern, "?.TXT", "文.txt", "12.txt"),
            (Pattern, "a*[1].??", "ab[1].rs", "ab1.rs"),
            (Extension, ".JPG, tar.GZ, , .π", "IMG.jpg", ".jpg"),
            (Extension, ".JPG, tar.GZ, , .π", "img.Π", "img.π.png"),
            (Extension, ".JPG, tar.GZ, , .π", "x.TAR.gz", "x.gz"),
        ] {
            let query = SearchQuery::new(
                text,
                SearchOptions {
                    mode,
                    ..Default::default()
                },
            );
            assert!(query.matches(hit), "{mode:?} {text:?} {hit:?}");
            assert!(!query.matches(miss), "{mode:?} {text:?} {miss:?}");
            assert!(query.matches_filename(OsStr::new(hit)));
            assert!(!query.matches_filename(OsStr::new(miss)));
        }
        for mode in [
            Contains, StartsWith, EndsWith, Exact, Pattern, Extension, Fuzzy, Regex,
        ] {
            let query = SearchQuery::new(
                "ZIP",
                SearchOptions {
                    mode,
                    case_sensitive: true,
                    ..Default::default()
                },
            );
            let name = if mode == Extension { "x.ZIP" } else { "ZIP" };
            assert!(query.matches(name));
            assert!(!query.matches(&name.to_lowercase()));
        }
    }
}
