//! Match displayed filenames using GLib's filename conversion and case folding.
use gtk::glib;
use odyssey_core::FoldedMatcher;

pub(crate) struct FilenameMatcher(FoldedMatcher<glib::GString>);

impl FilenameMatcher {
    pub(crate) fn new(query: &str) -> Self {
        Self(FoldedMatcher::new(glib::casefold(query)))
    }

    // In a UTF-8 locale, ASCII bytes are already the displayed name.
    // Avoid validating UTF-8 and then checking ASCII a second time on a miss.
    pub(crate) fn matches_filename(&self, name: &std::ffi::OsStr) -> bool {
        let bytes = name.as_encoded_bytes();
        if bytes.is_ascii() {
            self.0.matches_ascii(bytes)
        } else if let Some(text) = name.to_str() {
            self.matches(text)
        } else {
            self.matches(&glib::filename_display_name(name))
        }
    }

    pub(crate) fn matches(&self, filename: &str) -> bool {
        self.0
            .direct_match(filename)
            .unwrap_or_else(|| self.0.matches_folded(&glib::casefold(filename)))
    }

    pub(super) fn refines(&self, previous: &Self) -> bool {
        self.0.refines(&previous.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_filenames_match_their_glib_display_name() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let raw = OsStr::from_bytes(b"Image-\xff-\xfe.TxT");
        let displayed = glib::filename_display_name(raw);
        for query in ["", "IMAGE", "txt", "�", "missing", &displayed] {
            let matcher = FilenameMatcher::new(query);
            assert_eq!(
                matcher.matches_filename(raw),
                glib::casefold(&displayed).contains(glib::casefold(query).as_str()),
                "{query:?} in {displayed:?}",
            );
        }
    }

    #[test]
    fn refinement_follows_unicode_expansions() {
        let query = FilenameMatcher::new("Straße.TXT");
        assert!(query.refines(&FilenameMatcher::new("ASS")));
        assert!(!query.refines(&FilenameMatcher::new("ASX")));
    }

    #[test]
    fn literal_matches_agree_with_full_unicode_fold() {
        let names = [
            "",
            "a",
            "aaAaAab",
            "Photo[12].JPG",
            "東京-Photo[12].JPG",
            "½_gRoß_K.jpg",
            "___",
            "A@a",
            "Straße",
            "İstanbul",
            "Kelvin",
            "Σς",
            "résumé",
            "💼",
        ];
        let queries = [
            "", "a", "Aab", "aaAaa", "TO[12].j", "[", "_.", "@", "SS", "STRASSE", "k", "K",
            "i\u{307}", "σσ", "💼", "x", "é",
        ];
        for query in queries {
            let matcher = FilenameMatcher::new(query);
            let folded = glib::casefold(query);
            for name in names {
                assert_eq!(
                    matcher.matches_filename(name.as_ref()),
                    matcher.matches(name)
                );
                assert_eq!(
                    matcher.matches(name),
                    glib::casefold(name).contains(folded.as_str()),
                    "{query:?} in {name:?}"
                );
            }
        }
        let query = "Ab".repeat(180);
        assert!(FilenameMatcher::new(&query).matches(&format!("{}{}", "x".repeat(400), query)));
    }
}
