//! The Fields profile: one filter inside a field block `{…}`: `f`, `!f`, `f=a|b*`, `f=500..599`,
//! `f!=a`, `f=~"re"`, `f!~"re"`, `f<n`, each comparison optionally prefixed with `?` (a missing
//! field counts as a match). With the Spans profile, a span filter tests the spans around the
//! record instead.

use std::borrow::Cow;

use regex::Regex;

use crate::condition::Lookup;
use crate::diagnostics::{DiagnosticCode, Diagnostics};
use crate::{glob, regex_dialect, scanner, RegexDialect};

#[derive(Clone, Debug)]
enum Value {
    Text(String),
    Range(f64, f64),
}

#[derive(Clone, Copy, Debug)]
enum Compare {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
enum Op {
    Present,
    Equals(Vec<Value>),
    Regex(Regex),
    Compare(Compare, f64),
    #[cfg(feature = "spans")]
    Span {
        name: String,
        inner: Vec<FieldFilter>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct FieldFilter {
    field: String,
    op: Op,
    negate: bool,
    optional: bool,
}

impl FieldFilter {
    /// Inside a span named `name` (glob allowed, `*` = any) whose fields match all of `inner`.
    #[cfg(feature = "spans")]
    pub fn span(name: String, inner: Vec<FieldFilter>) -> Self {
        Self {
            field: String::new(),
            op: Op::Span { name, inner },
            negate: false,
            optional: false,
        }
    }

    /// One, plus one per filter inside a span block.
    pub fn weight(&self) -> usize {
        match &self.op {
            #[cfg(feature = "spans")]
            Op::Span { inner, .. } => 1 + inner.len(),
            _ => 1,
        }
    }

    pub fn parse(
        text: &str,
        variable: &str,
        d: &Diagnostics,
        dialect: RegexDialect,
    ) -> Option<Self> {
        let Some((prefix, field, op, value)) = split_filter(text) else {
            d.add(
                DiagnosticCode::InvalidFieldFilter,
                variable,
                text,
                "Malformed field filter.",
            );
            return None;
        };
        let value = scanner::trim(value);
        let field = field.to_string();

        if op.is_empty() {
            if prefix == Some('?') {
                d.add(
                    DiagnosticCode::InvalidFieldFilter,
                    variable,
                    text,
                    "\"?\" needs a comparison.",
                );
                return None;
            }
            return Some(Self {
                field,
                op: Op::Present,
                negate: prefix == Some('!'),
                optional: false,
            });
        }
        if prefix == Some('!') {
            d.add(
                DiagnosticCode::InvalidFieldFilter,
                variable,
                text,
                "Use != or !~ instead of a leading \"!\".",
            );
            return None;
        }
        let optional = prefix == Some('?');
        if op == "=~" || op == "!~" {
            return Self::pattern(
                field,
                &scanner::unquote(value),
                op == "!~",
                optional,
                variable,
                d,
                dialect,
            );
        }
        if matches!(op, "<" | "<=" | ">" | ">=") {
            let Some(limit) = plain_number(value) else {
                d.add(
                    DiagnosticCode::InvalidFieldFilter,
                    variable,
                    text,
                    "Compare with a number, such as 500 or 0.25.",
                );
                return None;
            };
            let compare = match op {
                "<" => Compare::Lt,
                "<=" => Compare::Le,
                ">" => Compare::Gt,
                _ => Compare::Ge,
            };
            return Some(Self {
                field,
                op: Op::Compare(compare, limit),
                negate: false,
                optional,
            });
        }

        let mut values = Vec::new();
        for part in scanner::split(value, b'|') {
            // A bare "min..max" of two numbers is a numeric range, both ends included; quoted, it is text.
            if let Some((min, max)) = part
                .split_once("..")
                .and_then(|(a, b)| Some((plain_number(a)?, plain_number(b)?)))
            {
                if min > max {
                    d.add(
                        DiagnosticCode::InvalidFieldFilter,
                        variable,
                        text,
                        "A range is min..max with min at most max.",
                    );
                    return None;
                }
                values.push(Value::Range(min, max));
                continue;
            }
            values.push(Value::Text(scanner::unquote(part)));
        }
        Some(Self {
            field,
            op: Op::Equals(values),
            negate: op == "!=",
            optional,
        })
    }

    fn pattern(
        field: String,
        pattern: &str,
        negate: bool,
        optional: bool,
        variable: &str,
        d: &Diagnostics,
        dialect: RegexDialect,
    ) -> Option<Self> {
        let regex = regex_dialect::load(pattern, dialect, variable, d)?;
        Some(Self {
            field,
            op: Op::Regex(regex),
            negate,
            optional,
        })
    }

    pub fn matches(&self, lookup: &Lookup<'_>) -> bool {
        #[cfg(feature = "spans")]
        if let Op::Span { name, inner } = &self.op {
            let spans = lookup.record.spans();
            return spans.names().iter().enumerate().any(|(depth, span)| {
                (*span == name || (glob::is_glob(name) && glob::matches(name, span)))
                    && inner
                        .iter()
                        .all(|f| f.matches_value(spans.field(depth, &f.field)))
            });
        }
        self.matches_value(lookup.record.field(&self.field))
    }

    /// The test on one field value; `None` = missing. An empty value counts as missing.
    fn matches_value(&self, value: Option<Cow<'_, str>>) -> bool {
        let value = value.filter(|v| !v.is_empty());
        let Some(value) = value else {
            return match self.op {
                Op::Present => self.negate,
                _ => self.optional,
            };
        };
        let hit = match &self.op {
            Op::Present => true,
            Op::Compare(compare, limit) => {
                let Some(n) = numeric(&value) else {
                    return false; // not a number: never matches
                };
                return match compare {
                    Compare::Lt => n < *limit,
                    Compare::Le => n <= *limit,
                    Compare::Gt => n > *limit,
                    Compare::Ge => n >= *limit,
                };
            }
            Op::Regex(regex) => regex.is_match(&value),
            Op::Equals(values) => values.iter().any(|v| match v {
                Value::Range(min, max) => numeric(&value).is_some_and(|n| n >= *min && n <= *max),
                Value::Text(t) => *t == *value || (glob::is_glob(t) && glob::matches(t, &value)),
            }),
            #[cfg(feature = "spans")]
            Op::Span { .. } => false,
        };
        hit != self.negate
    }
}

/// `-?\d+(\.\d+)?`: the numbers a directive can hold.
fn plain_number(s: &str) -> Option<f64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = digits
        .split_once('.')
        .map_or((digits, None), |(a, b)| (a, Some(b)));
    let all_digits = |p: &str| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit());
    if all_digits(int) && frac.map_or(true, all_digits) {
        s.parse().ok()
    } else {
        None
    }
}

/// A field value as a number, as PHP's `is_numeric` accepts it: surrounding whitespace, a sign,
/// digits with an optional fraction, an optional exponent. Not "inf" or "nan".
fn numeric(s: &str) -> Option<f64> {
    let t = s.trim_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    if t.is_empty()
        || t.bytes()
            .any(|c| c.is_ascii_alphabetic() && c != b'e' && c != b'E')
    {
        return None;
    }
    t.parse().ok()
}

/// `^\s*([!?]?)\s*([^=!~?<>\s][^=!~<>]*?)\s*(?:(=~|!~|!=|<=|>=|=|<|>)(.*))?$`:
/// prefix, field, operator ("" = none), value.
fn split_filter(text: &str) -> Option<(Option<char>, &str, &'static str, &str)> {
    let s = ltrim_space(text);
    let (prefix, s) = match s.as_bytes().first() {
        Some(b'!') => (Some('!'), ltrim_space(&s[1..])),
        Some(b'?') => (Some('?'), ltrim_space(&s[1..])),
        _ => (None, s),
    };
    let first = *s.as_bytes().first()?;
    if b"=!~?<>".contains(&first) || scanner::is_space(first) {
        return None;
    }
    let end = s.find(['=', '!', '~', '<', '>']).unwrap_or(s.len());
    let field = s[..end].trim_end_matches(|c: char| c.is_ascii() && scanner::is_space(c as u8));
    let rest = &s[end..];
    if rest.is_empty() {
        return Some((prefix, field, "", ""));
    }
    for op in ["=~", "!~", "!=", "<=", ">=", "=", "<", ">"] {
        if let Some(value) = rest.strip_prefix(op) {
            return Some((prefix, field, op, value));
        }
    }
    None
}

fn ltrim_space(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_ascii() && scanner::is_space(c as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_filters() {
        assert_eq!(
            split_filter(" ?ip !~ \"^10\""),
            Some((Some('?'), "ip", "!~", " \"^10\""))
        );
        assert_eq!(split_filter("!uid"), Some((Some('!'), "uid", "", "")));
        assert_eq!(
            split_filter("http.status>=500"),
            Some((None, "http.status", ">=", "500"))
        );
        assert_eq!(split_filter("a!b"), None);
        assert_eq!(split_filter("=a"), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(plain_number("-1.5"), Some(-1.5));
        assert_eq!(plain_number("1."), None);
        assert_eq!(plain_number("1e3"), None);
        assert_eq!(numeric(" 1e3 "), Some(1000.0));
        assert_eq!(numeric("inf"), None);
        assert_eq!(numeric("12abc"), None);
    }

    #[test]
    fn values() {
        let d = Diagnostics::default();
        let f =
            FieldFilter::parse("status=500..599|ok*", "LOG", &d, RegexDialect::Portable).unwrap();
        assert!(f.matches_value(Some("503".into())));
        assert!(f.matches_value(Some("okay".into())));
        assert!(!f.matches_value(Some("404".into())));
        assert!(!f.matches_value(None));
        let f = FieldFilter::parse("?ip!=1", "LOG", &d, RegexDialect::Portable).unwrap();
        assert!(f.matches_value(None));
        assert!(!f.matches_value(Some("1".into())));
        let f = FieldFilter::parse("!uid", "LOG", &d, RegexDialect::Portable).unwrap();
        assert!(f.matches_value(Some("".into())));
        assert!(FieldFilter::parse("x=2..1", "LOG", &d, RegexDialect::Portable).is_none());
        assert!(FieldFilter::parse("x>abc", "LOG", &d, RegexDialect::Portable).is_none());
        assert_eq!(d.count(), 2);
    }
}
