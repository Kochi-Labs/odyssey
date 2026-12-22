//! Validate runtime substitutions in the same GNU MO files produced by msgfmt.
//! Keep this standalone so catalog checks need only rustc and GNU gettext.
use std::{env, fs, process::ExitCode};

fn placeholders(mut text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    while let Some(start) = text.find(['{', '}']) {
        text = &text[start..];
        let tail = &text[1..];
        let rest = tail.trim_start_matches(|c: char| c.is_ascii_lowercase() || c == '_');
        // Preserve lone braces too, including escaped or malformed tokens.
        let len = if text.starts_with('{') && tail.len() != rest.len() && rest.starts_with('}') {
            text.len() - rest.len() + 1
        } else {
            1
        };
        tokens.push(&text[..len]);
        text = &text[len..];
    }
    tokens.sort_unstable();
    tokens
}

fn check(data: &[u8]) -> Result<(), String> {
    const INVALID: &str = "invalid or truncated GNU MO catalog";
    let header = data.get(..28).ok_or(INVALID)?.as_chunks::<4>().0;
    let decode = match u32::from_le_bytes(header[0]) {
        0x9504_12de => u32::from_le_bytes,
        0xde12_0495 => u32::from_be_bytes,
        _ => return Err(INVALID.into()),
    };
    let word = |bytes| decode(bytes) as usize;
    let count = word(header[2]);
    if word(header[1]) != 0 || count == 0 {
        return Err(INVALID.into());
    }

    // Revision 0 has parallel tables of (length, offset) pairs. Each
    // length excludes the final NUL but includes any plural separators.
    let table = |offset| {
        data.get(word(offset)..)?
            .get(..count.checked_mul(8)?)
            .map(|bytes| bytes.as_chunks::<8>().0)
    };
    let string = |entry: &[u8; 8]| {
        let [length, offset] = entry.as_chunks::<4>().0 else {
            return None;
        };
        let bytes = data.get(word(*offset)..)?;
        let end = word(*length);
        if *bytes.get(end)? != 0 {
            return None;
        }
        std::str::from_utf8(&bytes[..end]).ok()
    };
    let originals = table(header[3]).ok_or(INVALID)?;
    let translations = table(header[4]).ok_or(INVALID)?;
    for (key, value) in originals.iter().zip(translations) {
        let source = string(key).ok_or(INVALID)?;
        let translation = string(value).ok_or(INVALID)?;
        if source.is_empty() {
            continue; // Catalog metadata.
        }
        let singular = source.split('\0').next().unwrap();
        let expected = placeholders(singular);
        for form in translation.split('\0') {
            if placeholders(form) != expected {
                return Err(format!("placeholder mismatch for {singular:?}: {form:?}"));
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut paths = env::args_os().skip(1).peekable();
    if paths.peek().is_none() {
        eprintln!("expected at least one MO file");
        return ExitCode::FAILURE;
    }
    for path in paths {
        if let Err(error) = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|data| check(&data))
        {
            eprintln!("{path:?}: {error}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(source: &str, message: &str, encode: fn(u32) -> [u8; 4]) -> Vec<u8> {
        let len = source.len() as u32;
        let mut data: Vec<_> = [
            0x9504_12de,
            0,
            1,
            28,
            36,
            0,
            0,
            len,
            44,
            message.len() as u32,
            45 + len,
        ]
        .into_iter()
        .flat_map(encode)
        .collect();
        data.extend_from_slice(source.as_bytes());
        data.push(0);
        data.extend_from_slice(message.as_bytes());
        data.push(0);
        data
    }

    #[test]
    fn exact_tokens_include_duplicates_and_unmatched_braces() {
        let expected = placeholders("{count} {free_space} {count}");
        assert_eq!(
            expected,
            placeholders("Frei {free_space} · {count} {count}")
        );
        for wrong in [
            "{free_space} {count}",
            "{count} {free_space} {count:03}",
            "{count} {free_space} {count}}",
        ] {
            assert_ne!(expected, placeholders(wrong));
        }
    }

    #[test]
    fn every_plural_form_must_preserve_tokens() {
        let source = "status\x04{count} item\0{count} items";
        for encode in [u32::to_le_bytes, u32::to_be_bytes] {
            let valid = catalog(source, "{count} Eintrag\0{count} Einträge", encode);
            check(&valid).unwrap();
            for end in 0..valid.len() {
                assert!(check(&valid[..end]).is_err());
            }
            let wrong = catalog(source, "{count} Eintrag\0{n} Einträge", encode);
            assert!(check(&wrong).unwrap_err().contains("placeholder mismatch"));
        }
    }
}
