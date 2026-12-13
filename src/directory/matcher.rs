//! Literal case-insensitive substring search over displayed filenames.
use gtk::glib;

pub(crate) struct FilenameMatcher {
    folded: glib::GString,
    ascii: bool,
    // Horspool shifts for every possible byte, shared by all names in this query.
    // Capping the shift only examines extra positions for unusually long queries.
    shift: [u8; 256],
}

impl FilenameMatcher {
    pub(crate) fn new(query: &str) -> Self {
        let folded = glib::casefold(query);
        let bytes = folded.as_bytes();
        let capped = |n| u8::try_from(n).unwrap_or(u8::MAX);
        let mut shift = [capped(bytes.len()); 256];
        if let Some((_, prefix)) = bytes.split_last() {
            for (i, &byte) in prefix.iter().enumerate() {
                let distance = capped(prefix.len() - i);
                shift[byte as usize] = distance;
                shift[byte.to_ascii_uppercase() as usize] = distance;
            }
        }
        Self {
            ascii: folded.is_ascii(),
            folded,
            shift,
        }
    }

    // In a UTF-8 locale, ASCII bytes are already the displayed name.
    // Avoid validating UTF-8 and then checking ASCII a second time on a miss.
    pub(crate) fn matches_filename(&self, name: &std::ffi::OsStr) -> bool {
        let bytes = name.as_encoded_bytes();
        if bytes.is_ascii() {
            self.ascii && self.contains_ascii(bytes)
        } else if let Some(text) = name.to_str() {
            self.matches(text)
        } else {
            self.matches(&glib::filename_display_name(name))
        }
    }

    pub(crate) fn matches(&self, filename: &str) -> bool {
        self.direct_match(filename)
            .unwrap_or_else(|| glib::casefold(filename).contains(self.folded.as_str()))
    }

    // An ASCII hit remains a hit after folding any surrounding Unicode.
    // A miss may still match after folding (e.g. "ss" in "Straße").
    fn direct_match(&self, filename: &str) -> Option<bool> {
        if self.ascii && self.contains_ascii(filename.as_bytes()) {
            Some(true)
        } else {
            filename.is_ascii().then_some(false)
        }
    }

    fn contains_ascii(&self, bytes: &[u8]) -> bool {
        let Some((&last, prefix)) = self.folded.as_bytes().split_last() else {
            return true;
        };
        if prefix.is_empty() {
            return bytes.contains(&last)
                || last.is_ascii_alphabetic() && bytes.contains(&last.to_ascii_uppercase());
        }
        let mut end = prefix.len();
        while let Some(&byte) = bytes.get(end) {
            if byte.eq_ignore_ascii_case(&last)
                && bytes[end - prefix.len()..end].eq_ignore_ascii_case(prefix)
            {
                return true;
            }
            end += usize::from(self.shift[usize::from(byte)]);
        }
        false
    }

    pub(super) fn refines(&self, previous: &Self) -> bool {
        self.folded.contains(previous.folded.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_hits_in_mixed_names_do_not_need_full_case_folding() {
        let query = FilenameMatcher::new("fIlE-");
        assert_eq!(query.direct_match("File-東京"), Some(true));
        assert_eq!(query.direct_match("東京-FILE-123"), Some(true));
        assert_eq!(query.direct_match("résumé"), None);
        assert_eq!(FilenameMatcher::new("ss").direct_match("Straße"), None);
        assert!(FilenameMatcher::new("ss").matches("Straße"));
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
