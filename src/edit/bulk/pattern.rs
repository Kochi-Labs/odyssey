use std::{
    borrow::Cow,
    ffi::{OsStr, OsString},
    io::Write,
    os::unix::ffi::{OsStrExt, OsStringExt},
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scope {
    #[default]
    Whole,
    Stem,
    Extension,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Position {
    Before,
    After,
    Instead,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Number {
    pub start: usize,
    pub step: usize,
    pub width: usize,
    pub position: Position,
    pub separator: String,
}

#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub(super) struct Pattern {
    pub find: String,
    pub replace: String,
    pub scope: Scope,
    pub case: Case,
    pub prefix: String,
    pub suffix: String,
    pub number: Option<Number>,
}

// Keep the dot with the extension. Work on bytes so even an invalid
// proposed name containing '/' reaches validation without losing a prefix.
fn split(name: &[u8], directory: bool) -> (&[u8], &[u8]) {
    if !directory
        && name != b".."
        && let Some(dot) = name.iter().rposition(|&b| b == b'.')
        && dot != 0
    {
        return name.split_at(dot);
    }
    (name, &[])
}

// Keep one byte beyond the planner's 255-byte limit, without retaining an
// arbitrarily expanded replacement in every failed preview row.
fn candidate(mut bytes: Vec<u8>) -> OsString {
    if bytes.len() > 256 {
        bytes.truncate(256);
        bytes.shrink_to_fit();
    }
    OsString::from_vec(bytes)
}

impl Pattern {
    fn transform<'a>(&self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        if self.find.is_empty() && self.case == Case::Keep {
            return Cow::Borrowed(bytes);
        }
        let mut result = Vec::new();
        // Valid UTF-8 literals cannot match across an invalid sequence.
        // Preserve those bytes verbatim even during Unicode case conversion.
        for chunk in bytes.utf8_chunks() {
            let mut text = Cow::Borrowed(chunk.valid());
            if !self.find.is_empty() {
                let mut matches = chunk.valid().match_indices(&self.find).peekable();
                if matches.peek().is_some() {
                    let mut replaced = String::with_capacity(text.len());
                    let mut last = 0;
                    for (at, matched) in matches {
                        replaced.push_str(&text[last..at]);
                        replaced.push_str(&self.replace);
                        last = at + matched.len();
                        // A Unicode scalar takes at most four bytes. Once even
                        // case conversion cannot fit the result, stop expanding.
                        // Replacing the stem can still discard that overflow.
                        if replaced.len() > 255 * 4
                            && !self
                                .number
                                .as_ref()
                                .is_some_and(|n| n.position == Position::Instead)
                        {
                            let mut oversized = replaced.into_bytes();
                            oversized.truncate(256);
                            return Cow::Owned(oversized);
                        }
                    }
                    replaced.push_str(&text[last..]);
                    text = Cow::Owned(replaced);
                }
            }
            let text = match self.case {
                Case::Keep => text,
                Case::Lower => Cow::Owned(text.to_lowercase()),
                Case::Upper => Cow::Owned(text.to_uppercase()),
            };
            if chunk.valid().len() == bytes.len() {
                return match text {
                    Cow::Borrowed(_) => Cow::Borrowed(bytes),
                    Cow::Owned(s) => Cow::Owned(s.into_bytes()),
                };
            }
            result.extend_from_slice(text.as_bytes());
            result.extend_from_slice(chunk.invalid());
        }
        Cow::Owned(result)
    }

    pub fn name(&self, original: &OsStr, directory: bool, index: usize) -> OsString {
        let original = original.as_bytes();
        let whole = if self.scope == Scope::Whole {
            self.transform(original)
        } else {
            Cow::Borrowed(original)
        };
        if self.scope == Scope::Whole
            && self.prefix.is_empty()
            && self.suffix.is_empty()
            && self.number.is_none()
        {
            return candidate(whole.into_owned());
        }
        let (stem, ext) = split(&whole, directory);
        let stem = if self.scope == Scope::Stem {
            self.transform(stem)
        } else {
            Cow::Borrowed(stem)
        };
        let mut out = Vec::with_capacity(
            self.prefix.len()
                + original.len()
                + self.suffix.len()
                + self
                    .number
                    .as_ref()
                    .map_or(0, |n| n.width.min(256) + n.separator.len()),
        );
        out.extend_from_slice(self.prefix.as_bytes());
        if let Some(n) = &self.number {
            if n.position == Position::After {
                out.extend_from_slice(&stem);
                out.extend_from_slice(n.separator.as_bytes());
            }
            let value = n.start.saturating_add(index.saturating_mul(n.step));
            write!(out, "{value:0width$}", width = n.width.min(256)).unwrap();
            if n.position == Position::Before {
                out.extend_from_slice(n.separator.as_bytes());
                out.extend_from_slice(&stem);
            }
        } else {
            out.extend_from_slice(&stem);
        }
        out.extend_from_slice(self.suffix.as_bytes());
        if self.scope == Scope::Extension && ext.len() > 1 {
            let extension = self.transform(&ext[1..]);
            if !extension.is_empty() {
                out.push(b'.');
                out.extend_from_slice(&extension);
            }
        } else {
            out.extend_from_slice(ext);
        }
        candidate(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(position: Position) -> Pattern {
        Pattern {
            number: Some(Number {
                start: 1,
                step: 3,
                width: 3,
                position,
                separator: "-".into(),
            }),
            ..Pattern::default()
        }
    }

    #[test]
    fn composes_replacement_case_number_and_affixes_in_order() {
        let mut rule = Pattern {
            scope: Scope::Stem,
            case: Case::Lower,
            prefix: "Trip-".into(),
            ..numbered(Position::Before)
        };
        assert_eq!(
            rule.name(OsStr::new("IMG_42.JPG"), false, 0),
            "Trip-001-img_42.JPG"
        );
        rule.find = "IMG".into();
        rule.replace = "PHOTO".into();
        rule.suffix = "-Edited".into();
        assert_eq!(
            rule.name(OsStr::new("IMG_42.JPG"), false, 1),
            "Trip-004-photo_42-Edited.JPG"
        );
    }

    #[test]
    fn numbering_respects_dotfiles_trailing_dots_and_directories() {
        let rule = numbered(Position::After);
        for (name, directory, expected) in [
            (".bashrc", false, ".bashrc-004"),
            ("archive.tar.gz", false, "archive.tar-004.gz"),
            ("report.", false, "report-004."),
            ("folder.old", true, "folder.old-004"),
        ] {
            assert_eq!(rule.name(OsStr::new(name), directory, 1), expected);
        }
        let rule = numbered(Position::Instead);
        assert_eq!(rule.name(OsStr::new("a.tar.gz"), false, 333), "1000.gz");
        assert_eq!(rule.name(OsStr::new("a.tar.gz"), true, 0), "001");
    }

    #[test]
    fn extension_only_edits_leave_stems_and_directories_intact() {
        let mut rule = Pattern {
            find: "JPG".into(),
            scope: Scope::Extension,
            ..Pattern::default()
        };
        for (name, directory, expected) in [
            ("JPG.JPG", false, "JPG"),
            ("JPG", false, "JPG"),
            ("JPG.", false, "JPG."),
            (".JPG", false, ".JPG"),
            ("JPG.JPG", true, "JPG.JPG"),
        ] {
            assert_eq!(rule.name(OsStr::new(name), directory, 0), expected);
        }
        rule.replace = "jpeg".into();
        assert_eq!(rule.name(OsStr::new("IMG.JPG"), false, 0), "IMG.jpeg");
    }

    #[test]
    fn whole_name_matches_across_dot_and_preserves_invalid_bytes() {
        let rule = Pattern {
            find: "x.x".into(),
            replace: "ß".into(),
            case: Case::Upper,
            suffix: "-v2".into(),
            ..Pattern::default()
        };
        let name = OsStr::from_bytes(b"a\xffx.x-x.x.dat");
        assert_eq!(rule.name(name, false, 0).as_bytes(), b"A\xffSS-SS-v2.DAT");
    }

    #[test]
    fn invalid_components_survive_until_planner_validation() {
        let rule = Pattern {
            prefix: "../".into(),
            find: "x".into(),
            replace: "nested/x".into(),
            suffix: "\0".into(),
            ..Pattern::default()
        };
        assert_eq!(
            rule.name(OsStr::new("x.dat"), false, 0),
            "../nested/x\0.dat"
        );
    }

    #[test]
    fn plain_literal_replacement_borrows_misses_and_reuses_matches() {
        let rule = Pattern {
            find: "x".into(),
            replace: "y".into(),
            ..Pattern::default()
        };
        assert!(matches!(rule.transform(b"abc"), Cow::Borrowed(_)));
        assert_eq!(rule.name(OsStr::new("x.xx"), false, 0), "y.yy");
    }

    #[test]
    fn oversized_outputs_remain_invalid_without_excessive_expansion() {
        let mut rule = Pattern {
            find: "a".into(),
            replace: "b".repeat(255),
            ..Pattern::default()
        };
        assert!(rule.transform(&[b'a'; 255]).len() <= 1024);
        let name = rule.name(OsStr::new(&"a".repeat(255)), false, 0);
        assert!((256..=2048).contains(&name.len()));
        rule = numbered(Position::Before);
        rule.number.as_mut().unwrap().width = usize::MAX;
        let name = rule.name(OsStr::new("x"), false, usize::MAX);
        assert!((256..=2048).contains(&name.len()));
    }
}
