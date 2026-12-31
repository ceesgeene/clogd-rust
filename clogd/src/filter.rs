//! One sink's compiled filter.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use crate::condition::{all, ChannelMatch, Condition, Lookup};
use crate::parser::Parser;
use crate::rule::{passes, Range, Rule, NO_CEILING};
use crate::{Directive, Level, Record};

/// What a channel needs: the range of its static rule (or the default), and the rules with
/// conditions that match its name, most specific first.
#[derive(Clone)]
struct ForChannel {
    range: Range,
    conditional: Vec<usize>,
}

/// One sink's compiled filter. `Send + Sync`: the per-channel cache sits behind an `RwLock`,
/// read on every call and written once per new channel.
pub struct Filter {
    default: Range,
    /// Most specific first.
    rules: Vec<Rule>,
    /// Vetoes that test the channel alone, resolved in the cache.
    channel_vetoes: Vec<ChannelMatch>,
    /// Every other veto: each a list of conditions (AND); the list is OR'd.
    vetoes: Vec<Vec<Condition>>,
    separator: Option<String>,
    cache: RwLock<HashMap<String, ForChannel, BuildHasherDefault<FxHasher>>>,
    id: u64,
}

impl Drop for Filter {
    /// Removes this filter's entries from the current thread's cache; other threads keep theirs
    /// until they exit, a few entries per channel.
    fn drop(&mut self) {
        let _ = LOCAL.try_with(|local| {
            if let Ok(mut local) = local.try_borrow_mut() {
                local.remove(&self.id);
            }
        });
    }
}

impl Filter {
    /// `None` when a directive is blocked: the sink must not be built.
    pub(crate) fn compile(
        directives: &[Directive],
        parser: &mut Parser<'_>,
        pattern_vetoes: Vec<Vec<Condition>>,
        mut includes: Vec<Condition>,
        separator: Option<String>,
    ) -> Option<Filter> {
        let mut blocked = false;
        let mut default = (Level::Warning.severity(), NO_CEILING);
        let mut rules = Vec::new();
        let mut vetoes = pattern_vetoes;

        for directive in directives {
            let parsed = parser.directive(&directive.directive, &directive.variable);
            blocked = blocked || parsed.blocked;
            if let Some(lead) = parsed.lead {
                default = lead; // the last default wins
            }
            for r in parsed.rules {
                let order = rules.len();
                rules.push(Rule {
                    channel: r.channel,
                    conditions: r.conditions,
                    range: r.range,
                    order,
                    literal: r.literal,
                });
            }
            vetoes.extend(parsed.vetoes);
            includes.extend(parsed.includes);
        }

        // "~P" items and the sink's include variables are OR'd: drop records that match none.
        if !includes.is_empty() {
            vetoes.push(includes);
        }

        if blocked {
            return None;
        }

        rules.sort_by_key(|r| std::cmp::Reverse(r.specificity()));
        let mut channel_vetoes = Vec::new();
        let mut other = Vec::new();
        for conditions in vetoes {
            match conditions.as_slice() {
                [only] if only.as_channel().is_some() => {
                    channel_vetoes.extend(only.as_channel().cloned())
                }
                _ => other.push(conditions),
            }
        }
        Some(Filter {
            default,
            rules,
            channel_vetoes,
            vetoes: other,
            separator,
            cache: RwLock::new(HashMap::default()),
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        })
    }

    /// The full decision: rules, then vetoes. Call after the adapter's processors have run.
    pub fn allows(&self, record: &dyn Record) -> bool {
        let level = clamp(record.level());
        self.with_channel(record.channel(), |channel| {
            self.decide(channel, record, level)
        })
    }

    fn decide(&self, channel: &ForChannel, record: &dyn Record, level: u8) -> bool {
        // Fast path: nothing for this channel reads a field, so the level decides alone.
        if channel.conditional.is_empty() {
            if !passes(channel.range, level) {
                return false;
            }
            if self.vetoes.is_empty() {
                return true;
            }
        }

        let lookup = Lookup {
            record,
            separator: self.separator.as_deref(),
        };
        let range = channel
            .conditional
            .iter()
            .map(|&i| &self.rules[i])
            .find(|rule| all(&rule.conditions, &lookup))
            .map_or(channel.range, |rule| rule.range);
        if !passes(range, level) {
            return false;
        }
        !self
            .vetoes
            .iter()
            .any(|conditions| all(conditions, &lookup))
    }

    /// Cheap upper bound without fields: could any rule let this level through? Channel vetoes
    /// included.
    pub fn may_allow(&self, severity: u8, channel: &str) -> bool {
        let severity = clamp(severity);
        self.with_channel(channel, |channel| {
            passes(channel.range, severity)
                || channel
                    .conditional
                    .iter()
                    .any(|&i| passes(self.rules[i].range, severity))
        })
    }

    /// False when levels and channel vetoes decide alone: then `may_allow()` is the whole
    /// decision, and an adapter can skip building a record for it.
    pub fn needs_record(&self) -> bool {
        !self.vetoes.is_empty() || self.rules.iter().any(|r| !r.conditions.is_empty())
    }

    /// Passes nothing: do not build the sink.
    pub fn is_off(&self) -> bool {
        let off = Level::Off.severity();
        self.default.0 >= off && self.rules.iter().all(|r| r.range.0 >= off)
    }

    /// Lowest severity any rule can pass; adapters use it as a cheap global threshold.
    pub fn floor(&self) -> u8 {
        self.rules
            .iter()
            .map(|r| r.range.0)
            .fold(self.default.0, u8::min)
    }

    /// Runs `f` on the channel's resolution, from a cache of this thread's own, so a hit takes no
    /// lock and no atomic operation. When that cache is in use further up the stack (a call from
    /// inside `f`), the shared cache behind the `RwLock` answers instead.
    fn with_channel<T>(&self, channel: &str, f: impl FnOnce(&ForChannel) -> T) -> T {
        LOCAL.with(|local| match local.try_borrow_mut() {
            Ok(mut local) => {
                let map = local.entry(self.id).or_default();
                if let Some(found) = map.get(channel) {
                    return f(found);
                }
                let resolved = self.shared(channel);
                f(map.entry(channel.to_string()).or_insert(resolved))
            }
            Err(_) => f(&self.shared(channel)),
        })
    }

    /// The channel's resolution from the cache every thread shares, resolved once per channel.
    fn shared(&self, channel: &str) -> ForChannel {
        if let Some(found) = self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(channel)
        {
            return found.clone();
        }
        let resolved = self.resolve_channel(channel);
        let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
        cache.entry(channel.to_string()).or_insert(resolved).clone()
    }

    fn resolve_channel(&self, channel: &str) -> ForChannel {
        let separator = self.separator.as_deref();
        if self
            .channel_vetoes
            .iter()
            .any(|v| v.matches_channel(channel, separator))
        {
            return ForChannel {
                range: (Level::Off.severity(), NO_CEILING),
                conditional: Vec::new(),
            };
        }
        // Rules with conditions sort before all static rules, so the first static match is the most specific.
        let mut conditional = Vec::new();
        let mut range = self.default;
        for (i, rule) in self.rules.iter().enumerate() {
            if !rule.matches_channel(channel, separator) {
                continue;
            }
            if !rule.conditions.is_empty() {
                conditional.push(i);
                continue;
            }
            range = rule.range;
            break;
        }
        ForChannel { range, conditional }
    }
}

impl std::fmt::Debug for Filter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Filter")
            .field("default", &self.default)
            .field("rules", &self.rules.len())
            .finish_non_exhaustive()
    }
}

/// The top of the scale: the last severity of the FATAL band.
const HIGHEST: u8 = 24;

/// A severity outside 1-24 counts as the nearest end of the scale, so `off` drops it.
fn clamp(severity: u8) -> u8 {
    severity.clamp(Level::Trace.severity(), HIGHEST)
}

/// FxHash (as in rustc): channel names are few and come from code, so a fast hash beats SipHash's
/// flooding resistance here.
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x51_7c_c1_b7_27_22_0a_95;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().unwrap_or_default());
            self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(K);
        }
        for &b in chunks.remainder() {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.write(&[i]);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

type ChannelMap = HashMap<String, ForChannel, BuildHasherDefault<FxHasher>>;

thread_local! {
    static LOCAL: RefCell<HashMap<u64, ChannelMap, BuildHasherDefault<FxHasher>>> = RefCell::new(HashMap::default());
}
