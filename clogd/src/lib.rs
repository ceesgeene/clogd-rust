//! CLOGD (Compact Log Directives): logging configuration from `LOG_*` environment variables.
//!
//! ```
//! use clogd::Config;
//!
//! let config = Config::builder()
//!     .env([("LOG", "stderr: warning, app=debug, !app::health")])
//!     .separator("::")
//!     .build()
//!     .unwrap();
//! let filter = config.filter("stderr").unwrap();
//! assert!(filter.may_allow(5, "app::orders"));
//! assert!(!filter.may_allow(21, "app::health::probe"));
//! ```
//!
//! The Fields, Patterns and Spans profiles are cargo features, all on by default. Syntax of a
//! profile that is not compiled in gives `E_UNSUPPORTED`.

use std::borrow::Cow;

mod condition;
mod config;
mod diagnostics;
mod export;
#[cfg(feature = "fields")]
mod fields;
mod filter;
mod glob;
mod levels;
mod name;
mod parser;
mod pattern_vars;
#[cfg(feature = "patterns")]
mod patterns;
#[cfg(any(feature = "fields", feature = "patterns"))]
mod regex_dialect;
mod rule;
mod scanner;
mod spans;

pub use config::{Config, ConfigBuilder, Directive, SinkOption};
pub use diagnostics::{ConfigError, Diagnostic, DiagnosticCode};
pub use export::{EnvExport, REDACTED};
pub use filter::Filter;
pub use levels::{InvalidLevel, Level, Levels};
pub use spans::{NoSpans, OwnedSpans, Spans};

/// What an adapter provides for one log record.
pub trait Record {
    fn channel(&self) -> &str;
    /// Severity 1-24 on the OpenTelemetry scale. Filters count a severity above 24 as 24 and 0
    /// as 1.
    fn level(&self) -> u8;
    /// The final message text, after placeholders are filled in.
    fn message(&self) -> Cow<'_, str>;
    /// The message before placeholders are filled in, when the logging library keeps it.
    /// `None` = none kept: the core uses `message()`.
    fn template(&self) -> Option<&str> {
        None
    }
    /// The record's own fields, as text: numbers as digits, booleans as `true`/`false`.
    /// `None` = missing; an empty value counts as missing too. Dotted paths reach nested values.
    fn field(&self, path: &str) -> Option<Cow<'_, str>>;
    /// The spans around the record. Only called for span blocks.
    fn spans(&self) -> &dyn Spans {
        &NoSpans
    }
}

/// The spec's conformance profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Profile {
    /// Levels, channels, globs, groups, sections, sinks, context, channel vetoes.
    Core,
    /// Field blocks `{…}`, comparisons, vetoes with blocks.
    Fields,
    /// Pattern items, directive patterns, `/regex`, include and exclude variables.
    Patterns,
    /// Span blocks `[…]`.
    Spans,
}

impl Profile {
    pub fn as_str(self) -> &'static str {
        match self {
            Profile::Core => "core",
            Profile::Fields => "fields",
            Profile::Patterns => "patterns",
            Profile::Spans => "spans",
        }
    }

    /// Whether this build of the crate has the profile: Core always, the others by cargo feature.
    pub fn compiled(self) -> bool {
        match self {
            Profile::Core => true,
            Profile::Fields => cfg!(feature = "fields"),
            Profile::Patterns => cfg!(feature = "patterns"),
            Profile::Spans => cfg!(feature = "spans"),
        }
    }
}

/// What `ConfigBuilder::build()` does with a configuration that has errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OnError {
    /// Refuse it: `Err(ConfigError)` with every diagnostic. The default.
    #[default]
    Throw,
    /// Drop what is invalid, but build no sink that would lose a filter that keeps records out:
    /// a veto, a pattern item, the `/regex` suffix, an include or exclude variable.
    Block,
    /// Drop what is invalid; every sink is built. Diagnostics are the only trace.
    Drop,
}

/// Which regular expressions field filters and patterns accept. Set in code with
/// `ConfigBuilder::regex()`, never by a variable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RegexDialect {
    /// The RE2-compatible subset, what RE2 and PCRE read the same way: a pattern outside it is
    /// `E_INVALID_REGEX`.
    #[default]
    Portable,
    /// The `regex` crate as is, with no subset check: only a pattern it cannot compile is
    /// `E_INVALID_REGEX`. `Config::lint()` reports a pattern outside the subset as
    /// `W_NONPORTABLE_REGEX`.
    Native,
}

/// The extended profiles a configuration implements, and the regex dialect they use.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Profiles {
    fields: bool,
    patterns: bool,
    spans: bool,
    pub(crate) regex: RegexDialect,
}

impl Profiles {
    /// The compiled-in profiles, narrowed to `requested` when given.
    fn select(requested: Option<&[Profile]>, regex: RegexDialect) -> Self {
        let on = |p: Profile| p.compiled() && requested.map_or(true, |r| r.contains(&p));
        let profiles = Self {
            fields: on(Profile::Fields),
            patterns: on(Profile::Patterns),
            spans: on(Profile::Spans),
            regex,
        };
        assert!(
            !profiles.spans || profiles.fields,
            "The Spans profile needs the Fields profile."
        );
        profiles
    }

    pub(crate) fn has(self, profile: Profile) -> bool {
        match profile {
            Profile::Core => true,
            Profile::Fields => self.fields,
            Profile::Patterns => self.patterns,
            Profile::Spans => self.spans,
        }
    }
}
