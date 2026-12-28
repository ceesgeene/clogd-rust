//! The Patterns profile: a regular expression tested against the record's template, or its
//! message when the logging library keeps no format string. Not a field filter: no field of the
//! record can stand in for the template.

use regex::Regex;

use crate::condition::Condition;
use crate::diagnostics::{DiagnosticCode, Diagnostics};
use crate::{regex_dialect, scanner, RegexDialect};

/// Characters that end a bare pattern.
const PATTERN_END: &[u8] = b"~/: \t\r\n=;,|[]{}\"";

#[derive(Clone, Debug)]
pub(crate) struct TemplatePattern {
    regex: Regex,
    negate: bool,
}

impl TemplatePattern {
    pub fn matches(&self, template: &str) -> bool {
        self.regex.is_match(template) != self.negate
    }
}

/// Matches when the template matches `pattern`, or, with `negate`, when it does not.
/// `None` after `E_INVALID_REGEX`.
pub(crate) fn condition(
    pattern: &str,
    negate: bool,
    variable: &str,
    d: &Diagnostics,
    dialect: RegexDialect,
) -> Option<Condition> {
    let regex = regex_dialect::load(pattern, dialect, variable, d)?;
    Some(Condition::Template(TemplatePattern { regex, negate }))
}

/// Reads one or more `~P` / `!~P`: (negate, regex); `None` after a reported error.
pub(crate) fn parse(text: &str, variable: &str, d: &Diagnostics) -> Option<Vec<(bool, String)>> {
    let item = text;
    let mut out = Vec::new();
    let mut s = scanner::trim(text);
    while !s.is_empty() {
        let negate = s.starts_with("!~");
        if !negate && !s.starts_with('~') {
            let message = if s.starts_with('=') {
                "Pattern items have no level; quote a pattern that contains \"=\"."
            } else {
                "Expected ~pattern or !~pattern."
            };
            d.add(DiagnosticCode::InvalidItem, variable, item, message);
            return None;
        }
        s = scanner::ltrim(&s[if negate { 2 } else { 1 }..]);

        let regex;
        if s.starts_with('"') {
            let end = scanner::closing_quote(s, 0)?; // unclosed: reported as E_UNBALANCED
            regex = scanner::unquote(&s[..=end]);
            s = scanner::ltrim(&s[end + 1..]);
        } else {
            let b = s.as_bytes();
            let mut length = b
                .iter()
                .position(|c| PATTERN_END.contains(c))
                .unwrap_or(b.len());
            // In "a!~b" the "!" starts the next pattern.
            if length > 0 && b[length - 1] == b'!' && b.get(length) == Some(&b'~') {
                length -= 1;
            }
            regex = s[..length].to_string();
            s = scanner::ltrim(&s[length..]);
        }

        if regex.is_empty() {
            d.add(
                DiagnosticCode::InvalidItem,
                variable,
                item,
                "Empty pattern.",
            );
            return None;
        }
        out.push((negate, regex));
    }
    Some(out)
}
