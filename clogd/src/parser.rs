//! Turns directives into resolved rules, vetoes and includes.
//!
//! A target is `names[span]{fields}`: a span block (Spans profile), then a field block (Fields
//! profile), both optional and ANDed. The parser reads the full grammar; syntax of a profile that
//! is not enabled is reported as `E_UNSUPPORTED` and dropped. When what is dropped keeps records
//! out (a veto, a pattern item, the `/regex` suffix), the directive is blocked: its sink must not
//! be built, unless errors are dropped.
//!
//! A veto is a list of conditions (AND); a sink's vetoes are OR'd. Includes are "template does
//! not match P" conditions from `~P` items; the filter joins them, with the sink's include
//! variables, into one veto.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::condition::{ChannelMatch, Condition};
use crate::diagnostics::{DiagnosticCode, Diagnostics};
use crate::rule::{Range, NO_CEILING};
use crate::{name, scanner, Directive, Level, Levels, OnError, Profile, Profiles};

pub(crate) type GroupLookup<'a> = dyn Fn(&str) -> Option<Vec<Directive>> + 'a;

struct Entry {
    target: String,
    patterns: Vec<(bool, String)>,
    level: Option<Range>,
}

struct Items {
    lead: Option<Range>,
    entries: Vec<Entry>,
    vetoes: Vec<Vec<Condition>>,
    includes: Vec<Condition>,
}

struct Group {
    default: Option<Range>,
    /// Member targets with the variable each came from.
    members: Vec<(Entry, String)>,
    vetoes: Vec<Vec<Condition>>,
    includes: Vec<Condition>,
    blocked: bool,
}

pub(crate) struct ResolvedRule {
    pub channel: Option<String>,
    pub conditions: Vec<Condition>,
    pub range: Range,
    pub literal: bool,
}

pub(crate) struct ParsedDirective {
    pub lead: Option<Range>,
    pub rules: Vec<ResolvedRule>,
    pub vetoes: Vec<Vec<Condition>>,
    pub includes: Vec<Condition>,
    /// The sink must not be built.
    pub blocked: bool,
}

pub(crate) struct Parser<'a> {
    groups: &'a GroupLookup<'a>,
    levels: &'a Levels,
    d: &'a Diagnostics,
    profiles: Profiles,
    on_error: OnError,
    parsed_groups: HashMap<String, Option<Rc<Group>>>,
    /// Every group looked up, in order, with its directives.
    group_directives: Vec<(String, Vec<Directive>)>,
    /// Set when something that keeps records out was dropped; read and reset by `directive()`.
    blocked: bool,
}

impl<'a> Parser<'a> {
    pub fn new(
        groups: &'a GroupLookup<'a>,
        levels: &'a Levels,
        d: &'a Diagnostics,
        profiles: Profiles,
        on_error: OnError,
    ) -> Self {
        Self {
            groups,
            levels,
            d,
            profiles,
            on_error,
            parsed_groups: HashMap::new(),
            group_directives: Vec::new(),
            blocked: false,
        }
    }

    /// Referenced groups and their directives, in the order they were first looked up.
    pub fn into_groups(self) -> Vec<(String, Vec<Directive>)> {
        self.group_directives
    }

    pub fn directive(&mut self, directive: &str, variable: &str) -> ParsedDirective {
        self.blocked = false;
        let Items {
            lead,
            entries,
            mut vetoes,
            mut includes,
        } = self.items(directive, variable, false);
        let mut rules = Vec::new();
        for entry in &entries {
            let resolved = self.resolve(
                &entry.target,
                &entry.patterns,
                entry.level,
                (Level::Trace.severity(), NO_CEILING),
                variable,
                &HashSet::new(),
                &mut vetoes,
                &mut includes,
            );
            rules.extend(resolved);
        }
        ParsedDirective {
            lead,
            rules,
            vetoes,
            includes,
            blocked: self.blocked,
        }
    }

    fn has(&self, profile: Profile) -> bool {
        self.profiles.has(profile)
    }

    /// Reports syntax of a missing profile; `blocks` when dropping it would let records through.
    fn unsupported(&mut self, profile: Profile, variable: &str, text: &str, blocks: bool) {
        let name = profile.as_str();
        let title = name[..1].to_ascii_uppercase() + &name[1..];
        self.d.add(
            DiagnosticCode::Unsupported,
            variable,
            text,
            format!(
                "Needs the {title} profile, which this configuration does not implement{}.",
                if blocks {
                    "; the sink is not built"
                } else {
                    ""
                }
            ),
        );
        self.blocked = self.blocked || (blocks && self.on_error != OnError::Drop);
    }

    /// A filter that keeps records out was invalid and dropped: under Block, the sink is not built.
    fn kept_out_dropped(&mut self) {
        self.blocked = self.blocked || self.on_error == OnError::Block;
    }

    fn items(&mut self, directive: &str, variable: &str, in_group: bool) -> Items {
        let directive = scanner::strip_comments(directive);

        // Rust's "/regex" suffix: everything after the first top-level "/", taken literally.
        let (directive, mut suffix) = split_suffix(&directive);
        if let Some(s) = suffix.filter(|s| s.contains('#')) {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                &format!("/{s}"),
                "Use a quoted pattern for a regex with \"#\": ~\"#\\d+\".",
            );
            self.kept_out_dropped();
            suffix = None;
        }

        if !scanner::balanced(directive) {
            self.d.add(
                DiagnosticCode::Unbalanced,
                variable,
                directive,
                "Brackets or quotes do not balance.",
            );
        }

        let mut items = Items {
            lead: None,
            entries: Vec::new(),
            vetoes: Vec::new(),
            includes: Vec::new(),
        };

        for (position, item) in scanner::split(directive, b',').into_iter().enumerate() {
            if item.is_empty() {
                continue;
            }

            // A line break in a name, or a top-level ":" before whitespace, means a missing "," or ";".
            // Other colons belong to a name: hyper::proto, app:db.
            let top = scanner::outside(item);
            let tb = top.as_bytes();
            let missing = tb.iter().enumerate().any(|(i, &c)| {
                c == b'\r'
                    || c == b'\n'
                    || (c == b':' && tb.get(i + 1).map_or(true, |&n| scanner::is_space(n)))
            });
            if missing {
                self.d.add(
                    DiagnosticCode::MissingSeparator,
                    variable,
                    item,
                    "Missing \",\" or \";\".",
                );
                continue;
            }

            // "#" is reserved outside quotes: it only starts a comment line.
            if scanner::without_quoted(item).contains('#') {
                self.d.add(
                    DiagnosticCode::InvalidItem,
                    variable,
                    item,
                    "Quote a name or value with \"#\": \"app#1\", {color=\"#fff\"}.",
                );
                if item.starts_with('!') || is_pattern_item(item) {
                    self.kept_out_dropped();
                }
                continue;
            }

            // Pattern items, also allowed in groups: "~P" is an include, "!~P" a veto.
            if is_pattern_item(item) {
                if !self.has(Profile::Patterns) {
                    self.unsupported(Profile::Patterns, variable, item, true);
                } else if !self.pattern_item(item, variable, &mut items.vetoes, &mut items.includes)
                {
                    self.kept_out_dropped();
                }
                continue;
            }

            if let Some(target) = item.strip_prefix('!') {
                match self.veto(target, item, variable, in_group) {
                    Some(blocks) => items.vetoes.extend(blocks),
                    None => self.kept_out_dropped(),
                }
                continue;
            }

            let eq = scanner::last(item, b'=');

            // The lead: a single bare word in first position is always a level.
            if position == 0 && eq.is_none() && !item.contains(['|', '@', '[', '{', '!', '~', '"'])
            {
                items.lead = self.range(
                    item,
                    item,
                    variable,
                    "The first word of a directive must be a level.",
                );
                continue;
            }

            let (target, level) = match eq {
                None => (item, None),
                Some(eq) => match self.range(
                    &item[eq + 1..],
                    item,
                    variable,
                    "Unknown level after \"=\".",
                ) {
                    Some(range) => (scanner::trim(&item[..eq]), Some(range)),
                    None => continue,
                },
            };

            // Directive patterns: "T~P" or "T!~P" after the names and field blocks.
            let (target, pattern_text) = split_target(target);
            let mut patterns = Vec::new();
            if let Some(text) = pattern_text {
                if !self.has(Profile::Patterns) {
                    self.unsupported(Profile::Patterns, variable, item, false);
                    continue;
                }
                match self.patterns(text, variable) {
                    Some(p) => patterns = p,
                    None => continue,
                }
            }

            if target.is_empty() {
                self.d
                    .add(DiagnosticCode::InvalidItem, variable, item, "Empty target.");
                continue;
            }

            items.entries.push(Entry {
                target: target.to_string(),
                patterns,
                level,
            });
        }

        if let Some(suffix) = suffix {
            if !self.has(Profile::Patterns) {
                self.unsupported(Profile::Patterns, variable, &format!("/{suffix}"), true);
            } else if !self.pattern_suffix(suffix, variable, &mut items.vetoes, &mut items.includes)
            {
                self.kept_out_dropped();
            }
        }

        items
    }

    /// `info` => (9, none); `info..warning` => (9, 17), the ceiling of warning's band.
    fn range(&self, text: &str, item: &str, variable: &str, unknown: &str) -> Option<Range> {
        let text = scanner::trim(text);
        let parts: Vec<&str> = text.split("..").collect();
        if parts.len() == 1 {
            let Some(min) = self.levels.severity(parts[0]) else {
                self.d
                    .add(DiagnosticCode::UnknownLevel, variable, item, unknown);
                return None;
            };
            return Some((min, NO_CEILING));
        }
        if parts.len() != 2
            || scanner::trim(parts[0]).is_empty()
            || scanner::trim(parts[1]).is_empty()
        {
            self.d.add(
                DiagnosticCode::InvalidLevelRange,
                variable,
                item,
                "A level range is min..max.",
            );
            return None;
        }
        let (Some(min), Some(max)) = (
            self.levels.severity(parts[0]),
            self.levels.severity(parts[1]),
        ) else {
            self.d
                .add(DiagnosticCode::UnknownLevel, variable, item, unknown);
            return None;
        };
        let off = Level::Off.severity();
        if min >= off || max >= off || max < min {
            self.d.add(
                DiagnosticCode::InvalidLevelRange,
                variable,
                item,
                "A level range is min..max with min at most max, and without \"off\".",
            );
            return None;
        }
        Some((min, self.levels.ceiling(max)))
    }

    fn veto(
        &mut self,
        target: &str,
        item: &str,
        variable: &str,
        in_group: bool,
    ) -> Option<Vec<Vec<Condition>>> {
        if in_group {
            self.d.add(
                DiagnosticCode::VetoInGroup,
                variable,
                item,
                "Group definitions cannot contain full vetoes; pattern items are allowed.",
            );
            return None;
        }
        if scanner::last(target, b'=').is_some() {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                item,
                "A veto has no level.",
            );
            return None;
        }
        if scanner::first(target, b'~').is_some() {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                item,
                "A veto takes no directive pattern: !~P drops matching records from the whole sink.",
            );
            return None;
        }

        let (names, blocks) = self.split_fields(scanner::trim(target), variable, true);
        let blocks = blocks?;
        if names.is_empty() && blocks.len() == 1 && blocks[0].is_empty() {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                item,
                "A veto is \"!\" followed by channels, a span block, a field block or a combination: !php, !app{uid=1}, ![span].",
            );
            return None;
        }
        if names.is_empty() {
            return Some(blocks);
        }

        // "!a|b" drops those channels; with blocks, only their records that match the blocks.
        let mut channels = Vec::new();
        for name in scanner::split(&names, b'|') {
            if name.is_empty() {
                self.d.add(
                    DiagnosticCode::EmptyName,
                    variable,
                    item,
                    "Empty name between \"|\".",
                );
                return None;
            }
            if name.starts_with('@') {
                self.d.add(
                    DiagnosticCode::InvalidItem,
                    variable,
                    item,
                    "A veto names channels, not groups.",
                );
                return None;
            }
            channels.push(self.channel_name(name, variable, item)?);
        }
        let channel = Condition::Channel(ChannelMatch::new(channels));
        Some(
            blocks
                .into_iter()
                .map(|conditions| std::iter::once(channel.clone()).chain(conditions).collect())
                .collect(),
        )
    }

    /// A channel name of a rule or veto: `(name, literal)`; a quoted name must be quoted whole.
    fn channel_name(&self, alt: &str, variable: &str, text: &str) -> Option<(String, bool)> {
        if !alt.contains('"') {
            return Some((alt.to_string(), false));
        }
        if !alt.starts_with('"')
            || scanner::closing_quote(alt, 0) != Some(alt.len() - 1)
            || alt.len() < 3
        {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                text,
                "Quote a whole channel name: \"app:db\".",
            );
            return None;
        }
        Some((scanner::unquote(alt), true))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve(
        &mut self,
        target: &str,
        patterns: &[(bool, String)],
        forced: Option<Range>,
        fallback: Range,
        variable: &str,
        seen: &HashSet<String>,
        vetoes: &mut Vec<Vec<Condition>>,
        includes: &mut Vec<Condition>,
    ) -> Vec<ResolvedRule> {
        let (names, blocks) = self.split_fields(target, variable, false);
        let Some(mut blocks) = blocks else {
            return Vec::new();
        };
        if names.is_empty() && blocks.len() == 1 && blocks[0].is_empty() {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                target,
                "Empty target.",
            );
            return Vec::new();
        }

        // T{f=v}~P adds a pattern condition to every block; a target without blocks gets one.
        if !patterns.is_empty() {
            let Some(extra) = self.pattern_conditions(patterns, variable) else {
                return Vec::new(); // never widen a rule
            };
            for block in &mut blocks {
                block.extend(extra.iter().cloned());
            }
        }

        let range = forced.unwrap_or(fallback);
        if names.is_empty() {
            return blocks
                .into_iter()
                .map(|conditions| ResolvedRule {
                    channel: None,
                    conditions,
                    range,
                    literal: false,
                })
                .collect();
        }

        let mut out = Vec::new();
        for alt in scanner::split(&names, b'|') {
            if alt.is_empty() {
                self.d.add(
                    DiagnosticCode::EmptyName,
                    variable,
                    target,
                    "Empty name between \"|\".",
                );
                continue;
            }
            let Some(group_name) = alt.strip_prefix('@') else {
                let Some((channel, literal)) = self.channel_name(alt, variable, target) else {
                    continue;
                };
                for conditions in &blocks {
                    out.push(ResolvedRule {
                        channel: Some(channel.clone()),
                        conditions: conditions.clone(),
                        range,
                        literal,
                    });
                }
                continue;
            };

            let group_name = name::key(group_name);
            if seen.contains(&group_name) {
                self.d.add(
                    DiagnosticCode::RecursiveGroup,
                    variable,
                    alt,
                    "The group contains itself.",
                );
                continue;
            }
            let Some(group) = self.group(&group_name) else {
                self.d.add(
                    DiagnosticCode::UnknownGroup,
                    variable,
                    alt,
                    "No such group.",
                );
                continue;
            };

            self.blocked = self.blocked || group.blocked;
            // Pattern items in a group apply to the sink that references it.
            vetoes.extend(group.vetoes.iter().cloned());
            includes.extend(group.includes.iter().cloned());

            let mut inner_seen = seen.clone();
            inner_seen.insert(group_name.clone());
            for (member, member_variable) in &group.members {
                let resolved = self.resolve(
                    &member.target,
                    &member.patterns,
                    forced.or(member.level),
                    group.default.unwrap_or(fallback),
                    member_variable,
                    &inner_seen,
                    vetoes,
                    includes,
                );
                // Every outer block combines with every member block.
                for rule in resolved {
                    for conditions in &blocks {
                        out.push(ResolvedRule {
                            channel: rule.channel.clone(),
                            conditions: conditions
                                .iter()
                                .chain(&rule.conditions)
                                .cloned()
                                .collect(),
                            range: rule.range,
                            literal: rule.literal,
                        });
                    }
                }
            }
        }
        out
    }

    /// `a|b[request{user=5}]{g, h=~"re"}` => ("a|b", [[span, g, h]]): one list of conditions,
    /// ANDed. No blocks => [[]]; `None` after an error.
    fn split_fields(
        &mut self,
        target: &str,
        variable: &str,
        in_veto: bool,
    ) -> (String, Option<Vec<Vec<Condition>>>) {
        let mut target = target;
        let mut field_text = None;
        let mut span_text = None;
        let mut open = scanner::block_start(target);
        if let Some(o) = open.filter(|&o| target.as_bytes()[o] == b'{') {
            field_text = Some(&target[o + 1..target.len() - 1]);
            target = scanner::rtrim(&target[..o]);
            open = scanner::block_start(target);
        }
        if let Some(o) = open.filter(|&o| target.as_bytes()[o] == b'[') {
            span_text = Some(&target[o + 1..target.len() - 1]);
            target = scanner::rtrim(&target[..o]);
        }
        if target.contains(['[', ']', '{', '}']) {
            self.d.add(
                DiagnosticCode::InvalidFieldBlock,
                variable,
                target,
                "Blocks follow the name, once each: name[span]{field=value}.",
            );
            return (String::new(), None);
        }

        let mut conditions = Vec::new();
        if let Some(text) = span_text {
            if !self.has(Profile::Spans) {
                self.unsupported(Profile::Spans, variable, &format!("[{text}]"), in_veto);
                return (String::new(), None); // never widen a rule
            }
            match self.span(text, variable) {
                Some(span) => conditions.push(span),
                None => return (String::new(), None),
            }
        }
        if let Some(text) = field_text {
            if !self.has(Profile::Fields) {
                self.unsupported(Profile::Fields, variable, &format!("{{{text}}}"), in_veto);
                return (String::new(), None);
            }
            match self.field_block(text, variable) {
                Some(filters) => conditions.extend(filters),
                None => return (String::new(), None),
            }
        }
        (target.to_string(), Some(vec![conditions]))
    }

    /// The filters of one field block `{…}` as conditions.
    #[cfg(feature = "fields")]
    fn field_block(&self, text: &str, variable: &str) -> Option<Vec<Condition>> {
        Some(
            self.filters(text, &format!("{{{text}}}"), variable)?
                .into_iter()
                .map(Condition::Field)
                .collect(),
        )
    }

    #[cfg(not(feature = "fields"))]
    fn field_block(&self, _text: &str, _variable: &str) -> Option<Vec<Condition>> {
        unreachable!("checked with has(Profile::Fields)")
    }

    /// The filters of one `{…}`; `None` after a reported error.
    #[cfg(feature = "fields")]
    fn filters(
        &self,
        text: &str,
        target: &str,
        variable: &str,
    ) -> Option<Vec<crate::fields::FieldFilter>> {
        let mut filters = Vec::new();
        for part in scanner::split(text, b',') {
            if part.is_empty() {
                continue;
            }
            filters.push(crate::fields::FieldFilter::parse(
                part,
                variable,
                self.d,
                self.profiles.regex,
            )?);
        }
        if filters.is_empty() {
            self.d.add(
                DiagnosticCode::InvalidFieldBlock,
                variable,
                target,
                "Empty field block.",
            );
            return None;
        }
        Some(filters)
    }

    /// A span block: `[name]`, `[name{…}]` or `[{…}]` (any span). The name may be a glob or quoted.
    #[cfg(feature = "spans")]
    fn span(&self, text: &str, variable: &str) -> Option<Condition> {
        let block = format!("[{text}]");
        let brace = scanner::block_start(text).filter(|&o| text.as_bytes()[o] == b'{');
        let head = scanner::trim(match brace {
            Some(o) => &text[..o],
            None => text,
        });
        let mut body = Vec::new();
        if let Some(o) = brace {
            body = self.filters(&text[o + 1..text.len() - 1], &block, variable)?;
        } else if head.is_empty() {
            self.d.add(
                DiagnosticCode::InvalidFieldBlock,
                variable,
                &block,
                "Empty span block.",
            );
            return None;
        }

        let name = if head.is_empty() { "*" } else { head };
        let quoted = name.starts_with('"');
        if !quoted && name.contains(['=', '~', '|', '[', ']', '{', '}', '"']) {
            let message = if name.contains('|') {
                "One span per block; repeat the rule for alternatives."
            } else {
                "A span block holds a span name, then optional {field=value}; record fields follow the block: name[span]{field=value}."
            };
            self.d
                .add(DiagnosticCode::InvalidFieldBlock, variable, &block, message);
            return None;
        }
        if !quoted && name != "*" && !is_span_name(name) {
            self.d.add(
                DiagnosticCode::InvalidFieldBlock,
                variable,
                &block,
                "Not a span name.",
            );
            return None;
        }
        let name = if quoted {
            scanner::unquote(name)
        } else {
            name.to_string()
        };
        Some(Condition::Field(crate::fields::FieldFilter::span(
            name, body,
        )))
    }

    #[cfg(not(feature = "spans"))]
    fn span(&self, _text: &str, _variable: &str) -> Option<Condition> {
        unreachable!("checked with has(Profile::Spans)")
    }

    /// One pattern item: `!~P` becomes a veto on a matching template; `~P` joins the include
    /// veto as a not-matching condition. False when the item was invalid and dropped.
    fn pattern_item(
        &mut self,
        item: &str,
        variable: &str,
        vetoes: &mut Vec<Vec<Condition>>,
        includes: &mut Vec<Condition>,
    ) -> bool {
        let Some(patterns) = self.patterns(item, variable) else {
            return false;
        };
        if patterns.len() != 1 {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                item,
                "A pattern item holds one pattern.",
            );
            return false;
        }
        let (negate, regex) = &patterns[0];
        self.add_pattern(*negate, regex, variable, vetoes, includes)
    }

    /// The `/regex` suffix: the same as a final item `~"regex"`.
    fn pattern_suffix(
        &mut self,
        regex: &str,
        variable: &str,
        vetoes: &mut Vec<Vec<Condition>>,
        includes: &mut Vec<Condition>,
    ) -> bool {
        if regex.is_empty() {
            self.d.add(
                DiagnosticCode::InvalidItem,
                variable,
                "/",
                "Empty regex after \"/\".",
            );
            return false;
        }
        self.add_pattern(false, regex, variable, vetoes, includes)
    }

    fn add_pattern(
        &mut self,
        negate: bool,
        regex: &str,
        variable: &str,
        vetoes: &mut Vec<Vec<Condition>>,
        includes: &mut Vec<Condition>,
    ) -> bool {
        // "!~P" vetoes records whose template matches; "~P" joins the include veto as "does not match".
        let Some(condition) = self.template(regex, !negate, variable) else {
            return false;
        };
        if negate {
            vetoes.push(vec![condition]);
        } else {
            includes.push(condition);
        }
        true
    }

    /// Directive patterns as conditions on the template; `None` when one does not compile.
    fn pattern_conditions(
        &self,
        patterns: &[(bool, String)],
        variable: &str,
    ) -> Option<Vec<Condition>> {
        patterns
            .iter()
            .map(|(negate, regex)| self.template(regex, *negate, variable))
            .collect()
    }

    #[cfg(feature = "patterns")]
    fn template(&self, regex: &str, negate: bool, variable: &str) -> Option<Condition> {
        crate::patterns::condition(regex, negate, variable, self.d, self.profiles.regex)
    }

    #[cfg(not(feature = "patterns"))]
    fn template(&self, _regex: &str, _negate: bool, _variable: &str) -> Option<Condition> {
        unreachable!("checked with has(Profile::Patterns)")
    }

    /// Reads one or more `~P` / `!~P`: (negate, regex); `None` after a reported error.
    #[cfg(feature = "patterns")]
    fn patterns(&self, text: &str, variable: &str) -> Option<Vec<(bool, String)>> {
        crate::patterns::parse(text, variable, self.d)
    }

    #[cfg(not(feature = "patterns"))]
    fn patterns(&self, _text: &str, _variable: &str) -> Option<Vec<(bool, String)>> {
        unreachable!("checked with has(Profile::Patterns)")
    }

    fn group(&mut self, group_name: &str) -> Option<Rc<Group>> {
        if let Some(group) = self.parsed_groups.get(group_name) {
            return group.clone();
        }
        let Some(directives) = (self.groups)(group_name) else {
            self.parsed_groups.insert(group_name.to_string(), None);
            return None;
        };
        self.group_directives
            .push((group_name.to_string(), directives.clone()));

        let mut group = Group {
            default: None,
            members: Vec::new(),
            vetoes: Vec::new(),
            includes: Vec::new(),
            blocked: false,
        };
        let outer = self.blocked;
        self.blocked = false;
        for directive in &directives {
            let items = self.items(&directive.directive, &directive.variable, true);
            if items.lead.is_some() {
                group.default = items.lead;
            }
            group.members.extend(
                items
                    .entries
                    .into_iter()
                    .map(|e| (e, directive.variable.clone())),
            );
            group.vetoes.extend(items.vetoes);
            group.includes.extend(items.includes);
        }
        group.blocked = self.blocked;
        self.blocked = outer;

        let group = Rc::new(group);
        self.parsed_groups
            .insert(group_name.to_string(), Some(group.clone()));
        Some(group)
    }
}

/// `^[A-Za-z0-9_*?][A-Za-z0-9_.:/*?-]*$`
#[cfg(feature = "spans")]
fn is_span_name(name: &str) -> bool {
    let b = name.as_bytes();
    let first = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'*' | b'?');
    !b.is_empty()
        && first(b[0])
        && b[1..]
            .iter()
            .all(|&c| first(c) || matches!(c, b'.' | b':' | b'/' | b'-'))
}

/// True when `item` is a pattern item: `~P` or `!~P` at the start of an item.
pub(crate) fn is_pattern_item(item: &str) -> bool {
    item.starts_with('~') || item.starts_with("!~")
}

/// Splits Rust's `/regex` suffix off a directive: everything after the first top-level `/`.
pub(crate) fn split_suffix(directive: &str) -> (&str, Option<&str>) {
    match scanner::first(directive, b'/') {
        None => (directive, None),
        Some(slash) => (
            &directive[..slash],
            Some(scanner::trim(&directive[slash + 1..])),
        ),
    }
}

/// Splits directive patterns off a target: `a[s]{f=v}!~P` => (`a[s]{f=v}`, `!~P`).
fn split_target(target: &str) -> (&str, Option<&str>) {
    match scanner::first(target, b'~') {
        None => (target, None),
        Some(tilde) => {
            let cut = if tilde > 0 && target.as_bytes()[tilde - 1] == b'!' {
                tilde - 1
            } else {
                tilde
            };
            (scanner::trim(&target[..cut]), Some(&target[cut..]))
        }
    }
}
