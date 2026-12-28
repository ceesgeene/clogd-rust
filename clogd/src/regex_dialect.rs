//! The regular expressions of field filters (`=~`, `!~`) and patterns, in the dialect the
//! builder sets with `regex()`.
//!
//! The portable subset is what RE2 and PCRE read the same way. Besides what RE2 lacks
//! (lookaround, backreferences, atomic groups, possessive quantifiers, recursion, conditionals),
//! it leaves out syntax that engines accept with different meanings: the class operators `&&`,
//! `--` and `~~`, and the `\<` and `\>` escapes. The `regex` crate refuses some of these and
//! reads others its own way (`a++`, `[a&&b]`, `\<`), so the check runs first in Portable.

use regex::Regex;

use crate::diagnostics::{DiagnosticCode, Diagnostics};
use crate::RegexDialect;

/// Compiles an unanchored pattern; flags only inline, such as `(?i)`. In Portable a pattern
/// outside the subset is refused; in Native the `regex` crate alone decides.
pub(crate) fn compile(pattern: &str, dialect: RegexDialect) -> Result<Regex, String> {
    if dialect == RegexDialect::Portable {
        if let Some(error) = violation(pattern) {
            return Err(error.to_string());
        }
    }
    Regex::new(pattern).map_err(|_| "does not compile".to_string())
}

/// `compile()` for a configuration: `E_INVALID_REGEX` when it fails, and in Native a lint-only
/// `W_NONPORTABLE_REGEX` when the pattern is outside the subset.
pub(crate) fn load(
    pattern: &str,
    dialect: RegexDialect,
    variable: &str,
    d: &Diagnostics,
) -> Option<Regex> {
    match compile(pattern, dialect) {
        Ok(regex) => {
            if dialect == RegexDialect::Native {
                if let Some(why) = violation(pattern) {
                    d.lint(
                        DiagnosticCode::NonportableRegex,
                        variable,
                        pattern,
                        format!("The pattern {why}; other implementations may refuse it or read it differently."),
                    );
                }
            }
            Some(regex)
        }
        Err(error) => {
            d.add(
                DiagnosticCode::InvalidRegex,
                variable,
                pattern,
                format!("The pattern {error}."),
            );
            None
        }
    }
}

/// Why the pattern is outside the portable subset, or `None` when it is inside. A scan of the
/// text, not a parse: it does not check that the pattern compiles.
pub(crate) fn violation(p: &str) -> Option<&'static str> {
    let b = p.as_bytes();
    let n = b.len();
    let mut in_class = false;
    let mut i = 0;
    while i < n {
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        if c == b'\\' {
            if !in_class && (matches!(next, b'1'..=b'9') || next == b'k' || next == b'g') {
                return Some("uses a backreference, which the RE2 subset does not allow");
            }
            if !in_class && (next == b'<' || next == b'>') {
                return Some(
                    "uses \\< or \\>, which engines read differently (word boundary or a literal)",
                );
            }
            if matches!(next, b'p' | b'P' | b'x') && b.get(i + 2) == Some(&b'{') {
                // \p{L}, \x{263A}: their closing brace does not end a quantifier.
                i = b[i + 3..]
                    .iter()
                    .position(|&c| c == b'}')
                    .map_or(n, |close| i + 3 + close + 1);
                continue;
            }
            i += 2;
            continue;
        }
        if in_class {
            if c == b']' {
                in_class = false;
            } else if matches!(c, b'&' | b'-' | b'~') && next == c {
                return Some(match c {
                    b'&' => "uses && in a class, which engines read differently (a set operator or literal characters)",
                    b'-' => "uses -- in a class, which engines read differently (a set operator or literal characters)",
                    _ => "uses ~~ in a class, which engines read differently (a set operator or literal characters)",
                });
            }
            i += 1;
            continue;
        }
        if c == b'[' {
            in_class = true;
            if next == b'^' {
                i += 1;
            }
            if b.get(i + 1) == Some(&b']') {
                i += 1;
            }
            i += 1;
            continue;
        }
        if c == b'(' && next == b'?' {
            let rest = &b[(i + 2).min(n)..(i + 4).min(n)];
            if let Some(&first) = rest.first() {
                if b"=!>(|R&#+0123456789".contains(&first)
                    || rest == b"<="
                    || rest == b"<!"
                    || rest == b"P>"
                {
                    return Some("uses lookaround, an atomic group, recursion, a conditional or a comment, which the RE2 subset does not allow");
                }
            }
            i += 2;
            continue;
        }
        if matches!(c, b'*' | b'+' | b'?' | b'}') && next == b'+' {
            return Some("uses a possessive quantifier, which the RE2 subset does not allow");
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_the_subset() {
        for p in [
            r"(a)\1",
            r"(?P<x>a)\k<x>",
            "a(?=b)",
            "a(?!b)",
            "(?<=a)b",
            "(?<!a)b",
            "(?>a+)b",
            "(a(?R)?b)",
            "(a)?(?(1)b|c)",
            "a++b",
            "[a&&b]",
            "[a--b]",
            "[a~~b]",
            r"\<word",
            r"word\>",
            r"\p{L}++",
        ] {
            assert!(violation(p).is_some(), "{p}");
        }
    }

    #[test]
    fn inside_the_subset() {
        for p in [
            "^health [0-9]+$",
            "(?i)deprecated",
            "(?P<x>a)",
            "(?:a|b)",
            r"\bping\b",
            r"[\1]",
            "[a&b-c~d]",
            "[a-z]",
            r"[a\-\-b]",
            "[<>]",
            "[]&]",
            "[(?=]",
            "(a",
            r"\p{L}+",
            r"\x{263A}+",
            r"\p{Greek}*",
        ] {
            assert_eq!(violation(p), None, "{p}");
        }
    }

    #[test]
    fn portable() {
        assert!(compile("^Deprecated", RegexDialect::Portable).is_ok());
        assert!(compile("a(?=b)", RegexDialect::Portable)
            .unwrap_err()
            .contains("lookaround"));
        assert!(compile("[a&&b]", RegexDialect::Portable)
            .unwrap_err()
            .contains("&&"));
        assert_eq!(
            compile("a(", RegexDialect::Portable).unwrap_err(),
            "does not compile"
        );
    }

    #[test]
    fn native() {
        // The regex crate's own meaning: intersection, a nested repeat, word boundaries.
        assert!(compile("[a-c&&b]", RegexDialect::Native)
            .unwrap()
            .is_match("b"));
        assert!(!compile("[a-c&&b]", RegexDialect::Native)
            .unwrap()
            .is_match("a"));
        assert!(compile("a++", RegexDialect::Native).is_ok());
        assert!(compile(r"\<word\>", RegexDialect::Native)
            .unwrap()
            .is_match("a word here"));
        // What the crate cannot compile stays invalid.
        assert_eq!(
            compile("a(?=b)", RegexDialect::Native).unwrap_err(),
            "does not compile"
        );
        assert_eq!(
            compile("a(", RegexDialect::Native).unwrap_err(),
            "does not compile"
        );
    }

    #[test]
    fn load_lints_only_in_native() {
        let d = Diagnostics::default();
        assert!(load("[a&&b]", RegexDialect::Native, "LOG_STDERR", &d).is_some());
        assert_eq!(d.count(), 0);
        assert_eq!(d.linted()[0].code, DiagnosticCode::NonportableRegex);

        let d = Diagnostics::default();
        assert!(load("plain", RegexDialect::Native, "LOG_STDERR", &d).is_some());
        assert!(d.linted().is_empty());

        let d = Diagnostics::default();
        assert!(load("[a&&b]", RegexDialect::Portable, "LOG_STDERR", &d).is_none());
        assert_eq!(d.all()[0].code, DiagnosticCode::InvalidRegex);
        assert!(d.linted().is_empty());
    }
}
