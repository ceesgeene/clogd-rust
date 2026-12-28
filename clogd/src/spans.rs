//! The spans around a record, innermost first (depth 0).

use std::borrow::Cow;
use std::collections::BTreeMap;

/// The spans around a record, innermost first (depth 0). Fields are looked up one at a time,
/// so an adapter answers from where they already are.
pub trait Spans {
    /// Span names, innermost first; names may repeat.
    fn names(&self) -> Vec<&str>;
    /// A field of the span at `depth`; `None` = missing.
    fn field(&self, depth: usize, path: &str) -> Option<Cow<'_, str>>;
}

/// No spans: what `Record::spans()` returns by default.
pub struct NoSpans;

impl Spans for NoSpans {
    fn names(&self) -> Vec<&str> {
        Vec::new()
    }

    fn field(&self, _depth: usize, _path: &str) -> Option<Cow<'_, str>> {
        None
    }
}

/// Spans held as owned values, for adapters whose spans are not kept elsewhere and for tests.
/// Nested fields go in under their dotted path, such as `http.status`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedSpans {
    spans: Vec<(String, BTreeMap<String, String>)>,
}

impl OwnedSpans {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the next span outwards: the first pushed is the innermost.
    pub fn push<K: Into<String>, V: Into<String>>(
        &mut self,
        name: impl Into<String>,
        fields: impl IntoIterator<Item = (K, V)>,
    ) {
        self.spans.push((
            name.into(),
            fields
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        ));
    }
}

impl Spans for OwnedSpans {
    fn names(&self) -> Vec<&str> {
        self.spans.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn field(&self, depth: usize, path: &str) -> Option<Cow<'_, str>> {
        self.spans
            .get(depth)?
            .1
            .get(path)
            .map(|v| Cow::Borrowed(v.as_str()))
    }
}
