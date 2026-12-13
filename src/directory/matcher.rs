//! Literal case-insensitive substring search over displayed filenames.
use gtk::glib;

pub(crate) struct FilenameMatcher {
    folded: glib::GString,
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
        Self { folded, shift }
    }

    pub(crate) fn matches(&self, filename: &str) -> bool {
        if !filename.is_ascii() {
            return glib::casefold(filename).contains(self.folded.as_str());
        }
        let bytes = filename.as_bytes();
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
    fn literal_matches_agree_with_full_unicode_fold() {
        let names = [
            "",
            "a",
            "aaAaAab",
            "Photo[12].JPG",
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
