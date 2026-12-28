//! One rule: a channel (or any), conditions, and a level range.

use crate::condition::{name_matches, Condition};
use crate::glob;

/// `below` when a rule has no ceiling.
pub(crate) const NO_CEILING: u8 = u8::MAX;

/// Threshold (the lowest severity that passes) and ceiling (the lowest severity above a range
/// `min..max`, or `NO_CEILING`).
pub(crate) type Range = (u8, u8);

pub(crate) fn passes(range: Range, severity: u8) -> bool {
    severity >= range.0 && (range.1 == NO_CEILING || severity < range.1)
}

#[derive(Clone, Debug)]
pub(crate) struct Rule {
    /// Exact name or glob; `None` = any channel.
    pub channel: Option<String>,
    /// All must match.
    pub conditions: Vec<Condition>,
    pub range: Range,
    pub order: usize,
    /// A quoted channel name: never a glob.
    pub literal: bool,
}

impl Rule {
    pub fn matches_channel(&self, channel: &str, separator: Option<&str>) -> bool {
        match &self.channel {
            None => true,
            Some(name) => name_matches(name, self.literal, channel, separator),
        }
    }

    fn is_glob(&self) -> bool {
        matches!(&self.channel, Some(c) if !self.literal && glob::is_glob(c))
    }

    /// Conditions first, then any channel name over none, the longest literal prefix (a glob's
    /// characters before the first `*` or `?`, or a whole name), the most literal characters, a
    /// name over a glob, more filters, later definition. For the channel a rule is chosen for, a
    /// matching name is the channel itself or one of its ancestors, so the exact match always has
    /// the longest prefix.
    pub fn specificity(&self) -> (u8, u8, usize, usize, u8, usize, usize) {
        let (prefix, literals) = match &self.channel {
            None => (0, 0),
            Some(c) if self.is_glob() => (
                c.chars().take_while(|&ch| ch != '*' && ch != '?').count(),
                c.chars().filter(|&ch| ch != '*' && ch != '?').count(),
            ),
            Some(c) => (c.chars().count(), c.chars().count()),
        };
        (
            u8::from(!self.conditions.is_empty()),
            u8::from(self.channel.is_some()),
            prefix,
            literals,
            u8::from(self.channel.is_some() && !self.is_glob()),
            self.conditions.iter().map(Condition::weight).sum(),
            self.order,
        )
    }
}
