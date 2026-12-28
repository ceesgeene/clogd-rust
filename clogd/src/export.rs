//! A loaded configuration written back out as variables.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::{name, scanner, Directive};

/// What a secret value is replaced with.
pub const REDACTED: &str = "[redacted]";

/// The configuration written back out as variables, from `Config::export_env()`. Every form holds
/// the variables' values as given, secrets included: do not log them. `redacted()` gives the same
/// forms with the values of secret options masked, for showing a configuration to people.
#[derive(Clone)]
pub struct EnvExport {
    pub(crate) prefix: String,
    pub(crate) sinks: Vec<String>,
    pub(crate) directives: BTreeMap<String, Vec<Directive>>,
    pub(crate) group_directives: Vec<(String, Vec<Directive>)>,
    /// Variables that took effect, with prefix.
    pub(crate) effective: BTreeMap<String, String>,
    /// Names, with prefix, that have an implementation default.
    pub(crate) defaulted: BTreeSet<String>,
    /// Sinks named by `LOG` sections, when they set the list.
    pub(crate) named_sinks: Option<Vec<String>>,
    /// Names, with prefix, of secret options.
    pub(crate) secrets: BTreeSet<String>,
}

/// Shows the redacted export.
impl fmt::Debug for EnvExport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvExport")
            .field("effective", &self.redacted().effective)
            .finish_non_exhaustive()
    }
}

impl EnvExport {
    /// The same export with the values of secret options masked. It does not load back to the
    /// same configuration: use it for display only.
    pub fn redacted(&self) -> Self {
        let mut export = self.clone();
        for name in &self.secrets {
            if let Some(value) = export.effective.get_mut(name) {
                *value = REDACTED.to_string();
            }
        }
        export
    }

    /// The variables that took effect, with prefix: loaded again with the same settings, they
    /// build the same configuration.
    pub fn effective(&self) -> BTreeMap<String, String> {
        self.effective.clone()
    }

    /// One variable per thing: `LOG_<SINK>` per active sink and `LOG_GROUP_<NAME>` per referenced
    /// group, each the last lead followed by every item in order; no `LOG` and no `LOG_LEVEL`.
    /// Options, patterns and context stay as they are.
    pub fn expanded(&self) -> BTreeMap<String, String> {
        let mut env = self.effective.clone();
        env.remove(self.compact_name());
        env.remove(&format!("{}LEVEL", self.prefix));
        if let Some(named) = &self.named_sinks {
            env.insert(format!("{}SINKS", self.prefix), named.join(",")); // LOG sections named them
        }
        for sink in &self.sinks {
            let directive = merge(self.directives.get(sink).map_or(&[][..], Vec::as_slice));
            if !directive.is_empty() {
                env.insert(
                    format!("{}{}", self.prefix, name::env_name(sink)),
                    directive,
                );
            }
        }
        for (group, directives) in &self.group_directives {
            env.insert(
                format!("{}GROUP_{}", self.prefix, name::env_name(group)),
                merge(directives),
            );
        }
        env
    }

    /// `expanded()` with sink and group directives folded into `LOG` sections, except where a
    /// default exists for that variable: the default would replace the section again on loading.
    pub fn compact(&self) -> BTreeMap<String, String> {
        let mut env = self.expanded();
        let mut sections = Vec::new();
        let mut folded = Vec::new();
        for sink in &self.sinks {
            let var = format!("{}{}", self.prefix, name::env_name(sink));
            if !self.defaulted.contains(&var) {
                if let Some(value) = env.remove(&var) {
                    sections.push(format!("{sink}: {value}"));
                    folded.push(sink.clone());
                }
            }
        }
        for (group, _) in &self.group_directives {
            let var = format!("{}GROUP_{}", self.prefix, name::env_name(group));
            if !self.defaulted.contains(&var) {
                if let Some(value) = env.remove(&var) {
                    sections.push(format!("@{group}: {value}"));
                }
            }
        }

        // LOG_SINKS can go when the sections name exactly the active sinks and nothing else sets the list.
        let list = format!("{}SINKS", self.prefix);
        let by_context = env.keys().any(|n| n.starts_with(&format!("{list}_")));
        if let Some(value) = env.get(&list) {
            let listed: Vec<String> = scanner::list(value, b',')
                .into_iter()
                .map(name::key)
                .collect();
            if !self.defaulted.contains(&list)
                && !by_context
                && folded == self.sinks
                && listed == self.sinks
            {
                env.remove(&list);
            }
        }

        if !sections.is_empty() {
            env.insert(self.compact_name().to_string(), sections.join("; "));
        }
        env
    }

    fn compact_name(&self) -> &str {
        self.prefix.trim_end_matches('_')
    }
}

/// Directives joined into one: the last lead, then every item in order. A `/regex` suffix
/// becomes a `~"regex"` item, because the suffix may only end a directive.
fn merge(directives: &[Directive]) -> String {
    let mut lead = None;
    let mut items = Vec::new();
    for directive in directives {
        let stripped = scanner::strip_comments(&directive.directive);
        let mut text: &str = &stripped;
        let mut suffix = None;
        if let Some(slash) = scanner::first(text, b'/') {
            suffix = Some(scanner::trim(&text[slash + 1..]).to_string());
            text = &text[..slash];
        }
        for (position, item) in scanner::split(text, b',').into_iter().enumerate() {
            if item.is_empty() {
                continue;
            }
            if position == 0
                && scanner::last(item, b'=').is_none()
                && !item.contains(['|', '@', '[', '{', '!', '~', '"'])
            {
                lead = Some(item.to_string()); // only the last lead counts
            } else {
                items.push(item.to_string());
            }
        }
        match suffix {
            // invalid as a suffix, so kept unquoted: it stays invalid
            Some(s) if s.contains('#') => items.push(format!("~{s}")),
            // escaped, so the quoted pattern reads back the same
            Some(s) if !s.is_empty() => items.push(format!(
                "~\"{}\"",
                s.replace('\\', "\\\\").replace('"', "\\\"")
            )),
            _ => {}
        }
    }
    lead.into_iter().chain(items).collect::<Vec<_>>().join(", ")
}
