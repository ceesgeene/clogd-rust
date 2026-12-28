//! Scans directive text for separators outside `[ ]`, `{ }` and `" "`, and strips comment lines.
//!
//! Offsets are bytes. Every separator in the grammar is ASCII, so slicing at one never splits a
//! character.

use std::borrow::Cow;

/// The characters PHP's `trim()` removes; the spec trims the same set.
const WS: &[char] = &[' ', '\t', '\n', '\r', '\0', '\x0B'];

pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(WS)
}

pub(crate) fn ltrim(s: &str) -> &str {
    s.trim_start_matches(WS)
}

pub(crate) fn rtrim(s: &str) -> &str {
    s.trim_end_matches(WS)
}

/// Whitespace as in a PCRE `\s` without the Unicode flag.
pub(crate) fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// Per byte: outside brackets and quotes.
fn top_level(s: &str) -> Vec<bool> {
    let b = s.as_bytes();
    let n = b.len();
    let mut mask = vec![false; n];
    let mut depth = 0usize;
    let mut quoted = false;
    let mut i = 0;
    while i < n {
        let c = b[i];
        if quoted && c == b'\\' && i + 1 < n {
            i += 2; // an escape inside quotes: both bytes stay masked
            continue;
        } else if c == b'"' {
            quoted = !quoted;
        } else if !quoted && (c == b'[' || c == b'{') {
            depth += 1;
        } else if !quoted && (c == b']' || c == b'}') && depth > 0 {
            depth -= 1;
        } else {
            mask[i] = !quoted && depth == 0;
        }
        i += 1;
    }
    mask
}

/// Trimmed parts; empty parts kept.
pub(crate) fn split(s: &str, separator: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, top) in top_level(s).into_iter().enumerate() {
        if top && s.as_bytes()[i] == separator {
            parts.push(trim(&s[start..i]));
            start = i + 1;
        }
    }
    parts.push(trim(&s[start..]));
    parts
}

/// Non-empty trimmed parts.
pub(crate) fn list(s: &str, separator: u8) -> Vec<&str> {
    split(s, separator)
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect()
}

pub(crate) fn first(s: &str, c: u8) -> Option<usize> {
    top_level(s)
        .into_iter()
        .enumerate()
        .find(|&(i, top)| top && s.as_bytes()[i] == c)
        .map(|(i, _)| i)
}

pub(crate) fn last(s: &str, c: u8) -> Option<usize> {
    top_level(s)
        .into_iter()
        .enumerate()
        .rev()
        .find(|&(i, top)| top && s.as_bytes()[i] == c)
        .map(|(i, _)| i)
}

/// The text outside brackets and quotes.
pub(crate) fn outside(s: &str) -> String {
    let bytes: Vec<u8> = top_level(s)
        .into_iter()
        .enumerate()
        .filter(|&(_, top)| top)
        .map(|(i, _)| s.as_bytes()[i])
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Offset of the `[` or `{` that matches a final `]` or `}`: the start of a target's last block.
pub(crate) fn block_start(s: &str) -> Option<usize> {
    if !s.ends_with(']') && !s.ends_with('}') {
        return None;
    }
    let b = s.as_bytes();
    let n = b.len();
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut i = 0;
    while i < n {
        let c = b[i];
        if quoted && c == b'\\' {
            i += 1; // skip the escaped character
        } else if c == b'"' {
            quoted = !quoted;
        } else if !quoted && (c == b'[' || c == b'{') {
            stack.push(i);
        } else if !quoted && (c == b']' || c == b'}') && !stack.is_empty() {
            let open = stack.pop().unwrap_or(0);
            if i == n - 1 {
                return if (b[open] == b'[') == (c == b']') {
                    Some(open)
                } else {
                    None
                };
            }
        }
        i += 1;
    }
    None
}

pub(crate) fn balanced(s: &str) -> bool {
    let b = s.as_bytes();
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quoted && c == b'\\' {
            i += 1; // skip the escaped character
        } else if c == b'"' {
            quoted = !quoted;
        } else if quoted {
        } else if c == b'[' || c == b'{' {
            stack.push(c);
        } else if c == b']' || c == b'}' {
            let want = if c == b']' { b'[' } else { b'{' };
            if stack.pop() != Some(want) {
                return false;
            }
        }
        i += 1;
    }
    !quoted && stack.is_empty()
}

/// Offset of the quote that closes the one at `open`, skipping escapes; `None` when unclosed.
pub(crate) fn closing_quote(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = open + 1;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 1;
        } else if b[i] == b'"' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Strips the quotes and turns `\"` into `"` and `\\` into `\`; other backslashes stay.
/// Unquoted text is returned trimmed, as it is.
pub(crate) fn unquote(s: &str) -> String {
    let s = trim(s);
    if s.len() < 2 || !s.starts_with('"') || !s.ends_with('"') {
        return s.to_string();
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.peek(), Some('"') | Some('\\')) {
            out.push(chars.next().unwrap_or('\\'));
        } else {
            out.push(c);
        }
    }
    out
}

/// Drops lines whose first non-whitespace character is `#`.
pub(crate) fn strip_comments(s: &str) -> Cow<'_, str> {
    if !s.contains('#') {
        return Cow::Borrowed(s); // the usual case: no comment lines to drop
    }
    let mut lines = Vec::new();
    let b = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' if b.get(i + 1) == Some(&b'\n') => {
                lines.push(&s[start..i]);
                i += 2;
                start = i;
                continue;
            }
            b'\r' | b'\n' | 0x0B | 0x0C => {
                lines.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    lines.push(&s[start..]);
    Cow::Owned(
        lines
            .into_iter()
            .filter(|l| !ltrim(l).starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The text with every closed quoted string removed: what `#` and other checks look at.
pub(crate) fn without_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('"') {
        match closing_quote(rest, open) {
            Some(close) => {
                out.push_str(&rest[..open]);
                rest = &rest[close + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_outside_brackets_and_quotes() {
        assert_eq!(
            split(r#"a, b{x=1,2}, "c,d", e[s{f=1,2}]"#, b','),
            vec!["a", "b{x=1,2}", r#""c,d""#, "e[s{f=1,2}]"]
        );
        assert_eq!(split("a,,b", b','), vec!["a", "", "b"]);
        assert_eq!(list(" a , , b ", b','), vec!["a", "b"]);
    }

    #[test]
    fn finds_top_level_characters() {
        assert_eq!(first(r#"a{x=1}=b"#, b'='), Some(6));
        assert_eq!(last("a=b=c", b'='), Some(3));
        assert_eq!(first(r#""a=b""#, b'='), None);
        assert_eq!(outside(r#"a"x"{y}b"#), "ab");
    }

    #[test]
    fn blocks_and_balance() {
        assert_eq!(block_start("a[s]{f=1}"), Some(4));
        assert_eq!(block_start("a[s]"), Some(1));
        assert_eq!(block_start("a[s}"), None);
        assert_eq!(block_start("a"), None);
        assert!(balanced(r#"a[{"]"}]"#));
        assert!(!balanced("a[{]}"));
        assert!(!balanced(r#"a""#));
    }

    #[test]
    fn quotes_and_comments() {
        assert_eq!(unquote(r#" "a\"b\\c\d" "#), r#"a"b\c\d"#);
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(closing_quote(r#""a\"b"c"#, 0), Some(5));
        assert_eq!(strip_comments("a,\n  # note\nb"), "a,\nb");
        assert_eq!(without_quoted(r##"a"#b"c"##), "ac");
        assert_eq!(without_quoted(r##"a"#b"##), r##"a"#b"##);
    }
}
