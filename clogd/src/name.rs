//! Sink, group, context and level names: ASCII, compared case-insensitively, "-" and "_" alike.

use crate::scanner::trim;

/// Canonical form: trimmed, lowercase, "-" as "_". "My-Sink" and "my_sink" give "my_sink".
pub(crate) fn key(name: &str) -> String {
    trim(name).replace('-', "_").to_ascii_lowercase()
}

/// A canonical key that is a valid name: a letter, then letters and digits, single "_" between them.
pub(crate) fn is_valid(key: &str) -> bool {
    let b = key.as_bytes();
    if b.is_empty() || !b[0].is_ascii_lowercase() {
        return false;
    }
    let mut previous_underscore = false;
    for &c in &b[1..] {
        match c {
            b'_' if previous_underscore => return false,
            b'_' => previous_underscore = true,
            b'a'..=b'z' | b'0'..=b'9' => previous_underscore = false,
            _ => return false,
        }
    }
    !previous_underscore
}

/// The name as part of a variable name: uppercase, "-" as "_".
pub(crate) fn env_name(name: &str) -> String {
    name.replace('-', "_").to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key(" My-Sink "), "my_sink");
        assert!(is_valid("my_sink2"));
        assert!(!is_valid("my__sink"));
        assert!(!is_valid("_sink"));
        assert!(!is_valid("sink_"));
        assert!(!is_valid("2sink"));
        assert_eq!(env_name("my-sink"), "MY_SINK");
    }
}
