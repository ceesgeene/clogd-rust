//! Reading the configuration from the environment.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::diagnostics::{DiagnosticCode, Diagnostics};
use crate::export::{EnvExport, REDACTED};
use crate::filter::Filter;
use crate::parser::Parser;
use crate::pattern_vars::PatternVariables;
use crate::{
    glob, name, scanner, ConfigError, Diagnostic, Levels, OnError, Profile, Profiles, RegexDialect,
};

const RESERVED_SINKS: [&str; 7] = [
    "sinks", "context", "level", "group", "include", "exclude", "clogd",
];

/// One directive and the variable it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directive {
    pub variable: String,
    pub directive: String,
}

/// A loaded configuration: active sinks, a filter and options per sink, and diagnostics.
pub struct Config {
    context: Option<String>,
    sinks: Vec<String>,
    directives: BTreeMap<String, Vec<Directive>>,
    filters: BTreeMap<String, Arc<Filter>>,
    options: BTreeMap<String, BTreeMap<String, String>>,
    unread: Vec<String>,
    diagnostics: Vec<Diagnostic>,
    /// Lint-only findings of the profiles, such as `W_NONPORTABLE_REGEX`.
    linted: Vec<Diagnostic>,
    group_directives: Vec<(String, Vec<Directive>)>,
    export: EnvExport,
    /// Sink => its secret options, lowercase.
    secret_options: BTreeMap<String, BTreeSet<String>>,
}

/// Shows the configuration with the values of secret options masked.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let options: BTreeMap<&String, BTreeMap<&String, &str>> = self
            .options
            .iter()
            .map(|(sink, options)| {
                let secret = self.secret_options.get(sink);
                let shown = options
                    .iter()
                    .map(|(name, value)| {
                        let masked = secret.is_some_and(|s| s.contains(name));
                        (name, if masked { REDACTED } else { value.as_str() })
                    })
                    .collect();
                (sink, shown)
            })
            .collect();
        f.debug_struct("Config")
            .field("context", &self.context)
            .field("sinks", &self.sinks)
            .field("directives", &self.directives)
            .field("options", &options)
            .field("diagnostics", &self.diagnostics)
            .field("export", &self.export)
            .finish_non_exhaustive()
    }
}

static NO_OPTIONS: BTreeMap<String, String> = BTreeMap::new();

impl Config {
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::default()
    }

    /// `Config::builder().build()`: every profile compiled in, errors refuse the configuration.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::builder().build()
    }

    pub fn context(&self) -> Option<&str> {
        self.context.as_deref()
    }

    /// Active sinks, in order, including ones whose filter `is_off()`.
    pub fn sinks(&self) -> &[String] {
        &self.sinks
    }

    pub fn filter(&self, sink: &str) -> Option<Arc<Filter>> {
        self.filters.get(&name::key(sink)).cloned()
    }

    /// Declared option => value, lowercase names.
    pub fn options(&self, sink: &str) -> &BTreeMap<String, String> {
        self.options.get(&name::key(sink)).unwrap_or(&NO_OPTIONS)
    }

    /// A sink's directives, in order, each with the variable it came from. Each can be parsed on
    /// its own; a group reference stays a reference.
    pub fn effective(&self, sink: &str) -> &[Directive] {
        self.directives
            .get(&name::key(sink))
            .map_or(&[], Vec::as_slice)
    }

    /// Groups referenced by active sinks, directly or through other groups.
    pub fn groups(&self) -> Vec<&str> {
        self.group_directives
            .iter()
            .map(|(g, _)| g.as_str())
            .collect()
    }

    /// A group's directives, in order.
    pub fn group(&self, group: &str) -> &[Directive] {
        let key = name::key(group);
        self.group_directives
            .iter()
            .find(|(g, _)| *g == key)
            .map_or(&[], |(_, d)| d.as_slice())
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The configuration written back out as variables: as given, expanded, or compact.
    pub fn export_env(&self) -> &EnvExport {
        &self.export
    }

    /// Opt-in lint, never part of `diagnostics()`: what the profiles found while parsing (such as
    /// `W_NONPORTABLE_REGEX`), then environment variables under the prefix that nothing read, as
    /// `W_UNKNOWN_VARIABLE`. Globs in `ignore` skip names that belong to other tools.
    pub fn lint(&self, ignore: &[&str]) -> Vec<Diagnostic> {
        let d = Diagnostics::default();
        for unread in &self.unread {
            if !ignore
                .iter()
                .any(|g| glob::matches(&g.to_ascii_uppercase(), unread))
            {
                d.add(
                    DiagnosticCode::UnknownVariable,
                    unread,
                    "",
                    "Nothing reads this variable.",
                );
            }
        }
        let mut lint = self.linted.clone();
        lint.extend(d.all());
        lint
    }
}

/// An option a sink declares, read from `LOG_<SINK>_<OPTION>`. A plain name converts into one.
/// A secret option, such as a DSN or a token, never shows its value in `Debug` output or a
/// redacted export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkOption {
    pub name: String,
    pub secret: bool,
}

impl SinkOption {
    pub fn secret(name: &str) -> Self {
        Self {
            name: name.to_string(),
            secret: true,
        }
    }
}

impl From<&str> for SinkOption {
    fn from(name: &str) -> Self {
        Self {
            name: name.to_string(),
            secret: false,
        }
    }
}

impl From<String> for SinkOption {
    fn from(name: String) -> Self {
        Self {
            name,
            secret: false,
        }
    }
}

/// Settings for `Config`; everything has a default.
#[derive(Clone)]
pub struct ConfigBuilder {
    prefix: String,
    defaults: Vec<(String, String)>,
    available: Option<Vec<(String, Vec<SinkOption>)>>,
    context: Option<String>,
    separator: Option<String>,
    levels: Levels,
    profiles: Option<Vec<Profile>>,
    regex: RegexDialect,
    on_error: OnError,
    env: Option<Vec<(String, String)>>,
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self {
            prefix: "LOG_".to_string(),
            defaults: Vec::new(),
            available: None,
            context: None,
            separator: None,
            levels: Levels::new(),
            profiles: None,
            regex: RegexDialect::Portable,
            on_error: OnError::Throw,
            env: None,
        }
    }
}

/// Shows the settings; the environment only by its size, and the defaults of secret options masked.
impl fmt::Debug for ConfigBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret: BTreeSet<String> = self
            .available
            .iter()
            .flatten()
            .flat_map(|(sink, options)| {
                options.iter().filter(|o| o.secret).map(move |o| {
                    format!("{}_{}", name::env_name(sink), o.name.to_ascii_uppercase())
                })
            })
            .collect();
        let defaults: Vec<(String, &str)> = self
            .defaults
            .iter()
            .map(|(n, v)| {
                let n = n.to_ascii_uppercase();
                let masked = secret.iter().any(|s| *s == n || glob::matches(s, &n));
                (n, if masked { REDACTED } else { v.as_str() })
            })
            .collect();
        f.debug_struct("ConfigBuilder")
            .field("prefix", &self.prefix)
            .field("defaults", &defaults)
            .field("available", &self.available)
            .field("context", &self.context)
            .field("separator", &self.separator)
            .field("profiles", &self.profiles)
            .field("regex", &self.regex)
            .field("on_error", &self.on_error)
            .field(
                "env",
                &self.env.as_ref().map(|e| format!("{} variables", e.len())),
            )
            .finish_non_exhaustive()
    }
}

fn pairs<K: Into<String>, V: Into<String>>(
    v: impl IntoIterator<Item = (K, V)>,
) -> Vec<(String, String)> {
    v.into_iter().map(|(k, v)| (k.into(), v.into())).collect()
}

impl ConfigBuilder {
    /// Default `LOG_`.
    pub fn prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.to_string();
        self
    }

    /// Implementation defaults; names without prefix (`LEVEL`, `SINKS`, …), `""` = the compact variable.
    pub fn defaults<K: Into<String>, V: Into<String>>(
        mut self,
        v: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.defaults = pairs(v);
        self
    }

    /// Sink => the options it declares: names, or `SinkOption::secret("dsn")`. Unset: any sink,
    /// no options. Nothing else is read.
    ///
    /// A sink name with `*` or `?` is a family, such as `file_*`: every active sink it matches
    /// gets its options, so the environment can add sinks of one kind. A sink's own entry wins,
    /// then the first family that matches it, in the order given.
    pub fn available<N: Into<String>, O: Into<SinkOption>>(
        mut self,
        sinks: impl IntoIterator<Item = (N, Vec<O>)>,
    ) -> Self {
        self.available = Some(
            sinks
                .into_iter()
                .map(|(n, o)| (n.into(), o.into_iter().map(Into::into).collect()))
                .collect(),
        );
        self
    }

    /// Context set by the integration; none when unset. `LOG_CONTEXT` wins.
    pub fn context(mut self, context: &str) -> Self {
        self.context = Some(context.to_string());
        self
    }

    /// Channel hierarchy separator; the adapters pass `::`. None by default: channels are flat.
    /// An empty separator keeps channels flat.
    ///
    /// # Panics
    ///
    /// If the separator contains whitespace, `"`, `*` or `?`: those can never separate names.
    pub fn separator(mut self, separator: &str) -> Self {
        assert!(
            !separator
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '*' | '?')),
            "a channel separator may not contain whitespace, '\"', '*' or '?'"
        );
        self.separator = Some(separator.to_string()).filter(|s| !s.is_empty());
        self
    }

    pub fn levels(mut self, levels: Levels) -> Self {
        self.levels = levels;
        self
    }

    /// Narrows the profiles to these (Core is always on). Default: every profile compiled in.
    /// Fewer only to test `E_UNSUPPORTED`.
    pub fn profiles(mut self, profiles: &[Profile]) -> Self {
        self.profiles = Some(profiles.to_vec());
        self
    }

    /// The dialect of field regexes and patterns: the portable subset by default.
    pub fn regex(mut self, dialect: RegexDialect) -> Self {
        self.regex = dialect;
        self
    }

    /// Default `Throw`.
    pub fn on_error(mut self, on_error: OnError) -> Self {
        self.on_error = on_error;
        self
    }

    /// The environment to read. Default `std::env::vars_os()`; names or values that are not
    /// UTF-8 are never read. To put values above the environment, such as from a command-line
    /// flag, chain them after it: a later pair wins.
    pub fn env<K: Into<String>, V: Into<String>>(
        mut self,
        env: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.env = Some(pairs(env));
        self
    }

    /// Reads the configuration by looking up names; only pattern variables are found by prefix.
    /// `Err` only with `OnError::Throw`, when there is an `E_` diagnostic.
    ///
    /// # Panics
    ///
    /// When `profiles()` names Spans without Fields: span blocks hold field filters.
    pub fn build(self) -> Result<Config, ConfigError> {
        let profiles = Profiles::select(self.profiles.as_deref(), self.regex);
        let d = Diagnostics::default();
        let levels = &self.levels;
        let available: Option<Vec<(String, Vec<SinkOption>)>> = self.available.map(|a| {
            a.into_iter()
                .map(|(sink, options)| (name::key(&sink), options))
                .collect()
        });
        let prefix = self.prefix.to_ascii_uppercase();
        let compact = prefix.trim_end_matches('_').to_string();
        let display = |n: &str| {
            if n.is_empty() {
                compact.clone()
            } else {
                format!("{prefix}{n}")
            }
        };

        // 1. Sources, per name: environment > defaults. Names without prefix, uppercase.
        let env = self.env.unwrap_or_else(|| {
            std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect()
        });
        let mut from_env = BTreeMap::new();
        for (key, value) in env {
            let key = key.to_ascii_uppercase();
            if key == compact {
                from_env.insert(String::new(), value);
            } else if let Some(rest) = key.strip_prefix(&prefix) {
                from_env.insert(rest.to_string(), value);
            }
        }
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        let mut defaulted = BTreeSet::new();
        let from_env_layer: Vec<(String, String)> = from_env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (layer, source) in [&self.defaults, &from_env_layer].into_iter().enumerate() {
            for (n, value) in source {
                let n = n.to_ascii_uppercase();
                if value.is_empty()
                    && !n
                        .split('_')
                        .any(|part| part == "INCLUDE" || part == "EXCLUDE")
                {
                    continue; // empty = unset, except for pattern variables
                }
                vars.insert(n.clone(), value.clone());
                if layer == 0 {
                    defaulted.insert(display(&n));
                }
            }
        }

        // Every read goes through these two, so unread names can be listed for the lint.
        let read = RefCell::new(BTreeSet::new());
        let get = |n: &str| -> Option<String> {
            read.borrow_mut().insert(n.to_string());
            vars.get(n).cloned()
        };
        let with_prefix = |start: &str| -> Vec<(String, String)> {
            let found: Vec<(String, String)> = vars
                .iter()
                .filter(|(n, _)| n.starts_with(start))
                .map(|(n, v)| (n.clone(), v.clone()))
                .collect();
            read.borrow_mut()
                .extend(found.iter().map(|(n, _)| n.clone()));
            found
        };

        // 2. Context: LOG_CONTEXT > set by the integration > none. Never inferred here.
        let mut context = get("CONTEXT")
            .or(self.context)
            .filter(|c| !scanner::trim(c).is_empty())
            .map(|c| name::key(&c));
        if let Some(c) = context.as_deref().filter(|c| !name::is_valid(c)) {
            d.add(
                DiagnosticCode::InvalidName,
                &display("CONTEXT"),
                c,
                "A context is ASCII: a letter, then letters, digits, \"_\" or \"-\".",
            );
            context = None;
        }

        // 3. Compact form: sections separated by ";".
        struct Section {
            keys: Vec<String>,
            group: bool,
            directive: String,
        }
        let compact_value = get("").unwrap_or_default();
        let compact_text = scanner::strip_comments(&compact_value);
        let mut sections = Vec::new();
        'sections: for section in scanner::split(&compact_text, b';') {
            if section.is_empty() {
                continue;
            }
            let Some(colon) = scanner::first(section, b':') else {
                d.add(
                    DiagnosticCode::SectionNoKey,
                    &compact,
                    section,
                    "A section starts with \"keys:\".",
                );
                continue;
            };
            let keys: Vec<String> = scanner::split(&section[..colon], b'|')
                .into_iter()
                .map(|k| match k {
                    "*" | "" => k.to_string(),
                    _ => match k.strip_prefix('@') {
                        Some(g) => format!("@{}", name::key(g)),
                        None => name::key(k),
                    },
                })
                .collect();
            if keys.iter().any(String::is_empty) {
                d.add(
                    DiagnosticCode::SectionEmptyKey,
                    &compact,
                    section,
                    "Empty key.",
                );
                continue;
            }
            for k in &keys {
                if k != "*" && !name::is_valid(k.trim_start_matches('@')) {
                    d.add(DiagnosticCode::InvalidName, &compact, k, "Sink and group names are ASCII: a letter, then letters, digits, \"_\" or \"-\".");
                    continue 'sections;
                }
            }
            let groups = keys.iter().filter(|k| k.starts_with('@')).count();
            if groups != 0 && groups != keys.len() {
                d.add(
                    DiagnosticCode::SectionMixedKeys,
                    &compact,
                    section,
                    "A section names sinks or groups, not both.",
                );
                continue;
            }
            sections.push(Section {
                keys,
                group: groups != 0,
                directive: section[colon + 1..].to_string(),
            });
        }

        let mut named: Vec<String> = Vec::new();
        let mut section_groups: BTreeMap<String, Vec<crate::Directive>> = BTreeMap::new();
        for s in &sections {
            for key in &s.keys {
                if s.group {
                    section_groups
                        .entry(key[1..].to_string())
                        .or_default()
                        .push(Directive {
                            variable: compact.clone(),
                            directive: s.directive.clone(),
                        });
                } else if key != "*" && !named.contains(key) {
                    named.push(key.clone());
                }
            }
        }

        // 4. Active sinks: LOG_SINKS_<CONTEXT> (with a context) > LOG_SINKS > named in LOG > stderr.
        let list = context
            .as_deref()
            .and_then(|c| get(&format!("SINKS_{}", name::env_name(c))))
            .or_else(|| get("SINKS"));
        let named_sinks = if list.is_none() && !named.is_empty() {
            Some(named.clone())
        } else {
            None
        };
        let candidates: Vec<String> = match &list {
            Some(l) => scanner::list(l, b',').into_iter().map(name::key).collect(),
            None if !named.is_empty() => named.clone(),
            None => vec!["stderr".to_string()],
        };
        let mut sinks: Vec<String> = Vec::new();
        for sink in candidates {
            if sinks.contains(&sink) {
                continue;
            }
            if !name::is_valid(&sink) {
                d.add(
                    DiagnosticCode::InvalidName,
                    &display("SINKS"),
                    &sink,
                    "A sink name is ASCII: a letter, then letters, digits, \"_\" or \"-\".",
                );
            } else if RESERVED_SINKS.contains(&sink.as_str())
                || sink.starts_with("include_")
                || sink.starts_with("exclude_")
            {
                d.add(
                    DiagnosticCode::ReservedSink,
                    &display("SINKS"),
                    &sink,
                    "A reserved word cannot be a sink name.",
                );
            } else if available
                .as_ref()
                .is_some_and(|a| declared(a, &sink).is_none())
            {
                d.add(
                    DiagnosticCode::UnknownSink,
                    &display("SINKS"),
                    &sink,
                    "The implementation does not provide this sink.",
                );
            } else {
                sinks.push(sink);
            }
        }

        // 5. Per active sink, by name: directive, declared options, pattern variables.
        let mut sink_variables = BTreeMap::new();
        let mut secret_options: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut secrets: BTreeSet<String> = BTreeSet::new();
        let mut options: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut patterns = BTreeMap::new();
        for sink in &sinks {
            let env = name::env_name(sink);
            if let Some(value) = get(&env) {
                sink_variables.insert(
                    sink.clone(),
                    Directive {
                        variable: display(&env),
                        directive: value,
                    },
                );
            }
            for option in available
                .as_deref()
                .and_then(|a| declared(a, sink))
                .into_iter()
                .flatten()
            {
                let variable = format!("{env}_{}", option.name.to_ascii_uppercase());
                if let Some(value) = get(&variable) {
                    options
                        .entry(sink.clone())
                        .or_default()
                        .insert(option.name.to_ascii_lowercase(), value);
                }
                if option.secret {
                    secret_options
                        .entry(sink.clone())
                        .or_default()
                        .insert(option.name.to_ascii_lowercase());
                    secrets.insert(display(&variable));
                }
            }
            patterns.insert(
                sink.clone(),
                PatternVariables::read(&format!("{env}_"), &get, &with_prefix, &display),
            );
        }
        let global_patterns = PatternVariables::read("", &get, &with_prefix, &display);

        // 6. LOG_LEVEL: one level name, the base directive of every sink.
        let mut base = None;
        if let Some(level) = get("LEVEL") {
            if !level.contains([',', '|', '@', '[', '{', '!', '=', '~', '/', '"'])
                && levels.severity(&level).is_some()
            {
                base = Some(Directive {
                    variable: display("LEVEL"),
                    directive: scanner::trim(&level).to_string(),
                });
            } else {
                d.add(
                    DiagnosticCode::UnknownLevel,
                    &display("LEVEL"),
                    &level,
                    "LOG_LEVEL takes one level name.",
                );
            }
        }

        // 7. Groups, looked up when referenced: LOG_GROUP_<NAME> replaces "@name:" sections.
        let groups = |group: &str| -> Option<Vec<Directive>> {
            let variable = format!("GROUP_{}", name::env_name(group));
            match get(&variable) {
                Some(value) => Some(vec![Directive {
                    variable: display(&variable),
                    directive: value,
                }]),
                None => section_groups.get(group).cloned(),
            }
        };

        // 8. Directives and a compiled filter per active sink.
        let mut parser = Parser::new(&groups, levels, &d, profiles, self.on_error);
        let has_patterns = profiles.has(Profile::Patterns);
        // Include and exclude variables keep records out: unless errors are dropped, losing one stops the sink.
        let stops = self.on_error != OnError::Drop;
        let unsupported = |scope: &PatternVariables, what: &str| -> bool {
            let variables = scope.variables();
            for v in &variables {
                let tail = if stops {
                    format!("; {what} not built.")
                } else {
                    ".".to_string()
                };
                d.add(DiagnosticCode::Unsupported, v, "", format!("Needs the Patterns profile, which this configuration does not implement{tail}"));
            }
            stops && !variables.is_empty()
        };
        // Without Patterns, a global include or exclude variable stops every sink.
        if !has_patterns && unsupported(&global_patterns, "no sink is") {
            sinks.clear();
        }
        let before = d.count();
        let global_vetoes = if has_patterns {
            global_patterns.vetoes(&d, profiles.regex)
        } else {
            Vec::new()
        };
        if stops && d.count() > before {
            sinks.clear(); // a global include or exclude variable is invalid
        }

        let mut directives = BTreeMap::new();
        let mut filters = BTreeMap::new();
        let mut built = Vec::new();
        for sink in &sinks {
            let mut list: Vec<Directive> = base.iter().cloned().collect();
            match sink_variables.get(sink) {
                Some(directive) => list.push(directive.clone()),
                None => {
                    for s in sections
                        .iter()
                        .filter(|s| !s.group && s.keys.iter().any(|k| k == sink || k == "*"))
                    {
                        list.push(Directive {
                            variable: compact.clone(),
                            directive: s.directive.clone(),
                        });
                    }
                }
            }
            let scope = &patterns[sink];
            if !has_patterns && unsupported(scope, "the sink is") {
                continue;
            }
            // Sink includes stay separate: the filter ORs them with the sink's "~P" items.
            let mut vetoes = global_vetoes.clone();
            let mut includes = Vec::new();
            if has_patterns {
                let before = d.count();
                vetoes.extend(scope.exclude_vetoes(&d, profiles.regex));
                includes = scope.include_conditions(&d, profiles.regex);
                if stops && d.count() > before {
                    continue; // an include or exclude variable of this sink is invalid
                }
            }
            let Some(filter) =
                Filter::compile(&list, &mut parser, vetoes, includes, self.separator.clone())
            else {
                continue; // blocked: it would lose a veto, pattern item or include
            };
            directives.insert(sink.clone(), list);
            filters.insert(sink.clone(), Arc::new(filter));
            built.push(sink.clone());
        }
        let sinks = built;
        let group_directives = parser.into_groups();

        let read = read.into_inner();
        // Only names that came from the environment count for the lint.
        let unread: Vec<String> = from_env
            .keys()
            .filter(|n| !read.contains(*n))
            .map(|n| display(n))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        // The variables that took effect: read and set, with their winning value. Empty pattern
        // variables stay (they disable a pattern); unset names are left out.
        let effective: BTreeMap<String, String> = vars
            .iter()
            .filter(|(n, _)| read.contains(*n))
            .map(|(n, v)| (display(n), v.clone()))
            .collect();

        let diagnostics = d.all();
        if self.on_error == OnError::Throw && diagnostics.iter().any(Diagnostic::is_error) {
            return Err(ConfigError { diagnostics });
        }

        let export = EnvExport {
            prefix: prefix.clone(),
            sinks: sinks.clone(),
            directives: directives.clone(),
            group_directives: group_directives.clone(),
            effective,
            defaulted,
            named_sinks,
            secrets,
        };
        let linted = d.linted();
        Ok(Config {
            context,
            sinks,
            directives,
            filters,
            options,
            unread,
            diagnostics,
            linted,
            group_directives,
            export,
            secret_options,
        })
    }
}

/// The options a sink declares: its own entry, else the first family (a name with `*` or `?`)
/// that matches it. `None` = the implementation does not provide the sink.
fn declared<'a>(
    available: &'a [(String, Vec<SinkOption>)],
    sink: &str,
) -> Option<&'a [SinkOption]> {
    available
        .iter()
        .find(|(name, _)| name == sink)
        .or_else(|| {
            available
                .iter()
                .find(|(name, _)| glob::is_glob(name) && glob::matches(name, sink))
        })
        .map(|(_, options)| options.as_slice())
}
