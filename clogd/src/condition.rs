//! What rules and vetoes test on a record. The core builds channel vetoes; the profile modules
//! build field, span and template conditions.

use std::borrow::Cow;

use crate::{glob, Record};

/// One record as the conditions see it.
pub(crate) struct Lookup<'r> {
    pub record: &'r dyn Record,
    pub separator: Option<&'r str>,
}

impl<'r> Lookup<'r> {
    /// The record's template, or its message when the logging library keeps no format string.
    #[cfg_attr(not(feature = "patterns"), allow(dead_code))]
    pub fn template(&self) -> Cow<'r, str> {
        match self.record.template() {
            Some(t) => Cow::Borrowed(t),
            None => self.record.message(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Condition {
    Channel(ChannelMatch),
    #[cfg(feature = "fields")]
    Field(crate::fields::FieldFilter),
    #[cfg(feature = "patterns")]
    Template(crate::patterns::TemplatePattern),
}

impl Condition {
    /// Weight in rule selection: more weight is more specific.
    pub fn weight(&self) -> usize {
        match self {
            Condition::Channel(_) => 1,
            #[cfg(feature = "fields")]
            Condition::Field(f) => f.weight(),
            #[cfg(feature = "patterns")]
            Condition::Template(_) => 1,
        }
    }

    pub fn matches(&self, lookup: &Lookup<'_>) -> bool {
        match self {
            Condition::Channel(c) => c.matches_channel(lookup.record.channel(), lookup.separator),
            #[cfg(feature = "fields")]
            Condition::Field(f) => f.matches(lookup),
            #[cfg(feature = "patterns")]
            Condition::Template(t) => t.matches(&lookup.template()),
        }
    }

    pub fn as_channel(&self) -> Option<&ChannelMatch> {
        match self {
            Condition::Channel(c) => Some(c),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }
}

pub(crate) fn all(conditions: &[Condition], lookup: &Lookup<'_>) -> bool {
    conditions.iter().all(|c| c.matches(lookup))
}

/// A channel name in a rule or veto against a record's channel: a glob, or a name that matches
/// itself and, with a hierarchy separator, its descendants. A quoted name is never a glob.
pub(crate) fn name_matches(
    name: &str,
    literal: bool,
    channel: &str,
    separator: Option<&str>,
) -> bool {
    if !literal && glob::is_glob(name) {
        return glob::matches(name, channel);
    }
    if name == channel {
        return true;
    }
    match separator {
        // A descendant is the name, the separator and at least one more character.
        Some(sep) if !sep.is_empty() => {
            channel.len() > name.len() + sep.len()
                && channel.starts_with(name)
                && channel[name.len()..].starts_with(sep)
        }
        _ => false,
    }
}

/// The channel test of a channel veto `!name`: one or more names, each a name, a glob or
/// a quoted literal name. A veto that holds nothing else is decided by the channel alone.
#[derive(Clone, Debug)]
pub(crate) struct ChannelMatch {
    names: Vec<(String, bool)>,
}

impl ChannelMatch {
    pub fn new(names: Vec<(String, bool)>) -> Self {
        Self { names }
    }

    pub fn matches_channel(&self, channel: &str, separator: Option<&str>) -> bool {
        self.names
            .iter()
            .any(|(name, literal)| name_matches(name, *literal, channel, separator))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchy() {
        assert!(name_matches("orders", false, "orders.payment", Some(".")));
        assert!(!name_matches("orders", false, "orderservice", Some(".")));
        assert!(!name_matches("orders", false, "orders.payment", None));
        assert!(name_matches("a", true, "a::b", Some("::")));
        assert!(!name_matches("a*", true, "ab", None));
        assert!(name_matches("a*", false, "ab", None));
    }
}
