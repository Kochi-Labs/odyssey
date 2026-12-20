//! Literal substring search with an ASCII fast path and caller-supplied Unicode folding.

/// A reusable search plan for an already case-folded query. Keep the query in
/// its original storage, which may be a borrowed string or an owned buffer.
pub struct FoldedMatcher<S> {
    folded: S,
    ascii: bool,
    // Horspool shifts for every possible byte, shared by all names in this query.
    // Capping the shift only examines extra positions for unusually long queries.
    shift: [u8; 256],
}

impl<S: AsRef<str>> FoldedMatcher<S> {
    /// The query must already be case-folded, including lowercase ASCII.
    pub fn new(folded: S) -> Self {
        let bytes = folded.as_ref().as_bytes();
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
            ascii: bytes.is_ascii(),
            folded,
            shift,
        }
    }

    /// Match a known ASCII name without checking its encoding again.
    pub fn matches_ascii(&self, bytes: &[u8]) -> bool {
        self.ascii && self.contains_ascii(bytes)
    }

    /// Return a definite result when possible without folding the text.
    /// An ASCII hit survives folding surrounding Unicode. A miss may still
    /// match after folding (e.g. "ss" in "Straße"), indicated by `None`.
    pub fn direct_match(&self, filename: &str) -> Option<bool> {
        if self.ascii && self.contains_ascii(filename.as_bytes()) {
            Some(true)
        } else {
            filename.is_ascii().then_some(false)
        }
    }

    #[inline]
    fn contains_ascii(&self, bytes: &[u8]) -> bool {
        let Some((&last, prefix)) = self.folded.as_ref().as_bytes().split_last() else {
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

    /// Match text case-folded using the same rules as the query.
    pub fn matches_folded(&self, text: &str) -> bool {
        text.contains(self.folded.as_ref())
    }

    /// Every match of this query must also match the previous query.
    pub fn refines(&self, previous: &Self) -> bool {
        previous.matches_folded(self.folded.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_search_agrees_with_lowercase_substrings() {
        let names = [
            "",
            "A",
            "aAaAaAb",
            "ABAbaBa",
            "a@A",
            "AbC[112].JPG",
            "_B_A_b_",
            "012AAaaabAAA",
            "Hello-World!",
        ];
        for sample in names {
            let lower = sample.to_ascii_lowercase();
            for start in 0..=lower.len() {
                for end in start..=lower.len() {
                    let query = &lower[start..end];
                    let matcher = FoldedMatcher::new(query);
                    for name in names {
                        let expected = name.to_ascii_lowercase().contains(query);
                        assert_eq!(
                            matcher.matches_ascii(name.as_bytes()),
                            expected,
                            "{query:?} in {name:?}"
                        );
                        assert_eq!(matcher.direct_match(name), Some(expected));
                    }
                }
            }
        }
    }

    #[test]
    fn capped_shifts_keep_long_and_overlapping_matches() {
        for len in [254, 255, 256, 600] {
            let query = format!("{}b", "a".repeat(len - 1));
            let matcher = FoldedMatcher::new(query.as_str());
            for offset in [0, 1, 254, 255, 256, 511] {
                let name = format!("{}{}B", "x".repeat(offset), "A".repeat(len));
                assert_eq!(matcher.direct_match(&name), Some(true));
                assert_eq!(matcher.direct_match(&name[..name.len() - 1]), Some(false));
            }
        }
    }

    #[test]
    fn mixed_names_defer_only_inconclusive_matches() {
        let query = FoldedMatcher::new("file-");
        assert_eq!(query.direct_match("File-東京"), Some(true));
        assert_eq!(query.direct_match("東京-FILE-123"), Some(true));
        assert_eq!(query.direct_match("résumé"), None);
        assert_eq!(FoldedMatcher::new("ss").direct_match("Straße"), None);
        assert_eq!(FoldedMatcher::new("é").direct_match("ASCII"), Some(false));
        assert_eq!(FoldedMatcher::new("").direct_match("東京"), Some(true));
    }

    #[test]
    fn refinement_uses_the_whole_folded_substring() {
        let query = FoldedMatcher::new("strasse.東京");
        assert!(query.refines(&FoldedMatcher::new("sse.東")));
        assert!(query.refines(&FoldedMatcher::new("")));
        assert!(!query.refines(&FoldedMatcher::new("assx")));
    }
}
