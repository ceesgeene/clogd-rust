//! Diagnostics: the spec's codes, what produced them, and the refused configuration.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;

/// The spec's diagnostic codes; `as_str()` is the normative code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagnosticCode {
    Unbalanced,
    MissingSeparator,
    UnknownLevel,
    InvalidLevelRange,
    InvalidItem,
    EmptyName,
    UnknownGroup,
    RecursiveGroup,
    VetoInGroup,
    InvalidFieldBlock,
    InvalidFieldFilter,
    InvalidRegex,
    SectionNoKey,
    SectionEmptyKey,
    SectionMixedKeys,
    ReservedSink,
    InvalidName,
    Unsupported,
    UnknownSink,
    UnknownVariable,
    NonportableRegex,
}

impl DiagnosticCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unbalanced => "E_UNBALANCED",
            Self::MissingSeparator => "E_MISSING_SEPARATOR",
            Self::UnknownLevel => "E_UNKNOWN_LEVEL",
            Self::InvalidLevelRange => "E_INVALID_LEVEL_RANGE",
            Self::InvalidItem => "E_INVALID_ITEM",
            Self::EmptyName => "E_EMPTY_NAME",
            Self::UnknownGroup => "E_UNKNOWN_GROUP",
            Self::RecursiveGroup => "E_RECURSIVE_GROUP",
            Self::VetoInGroup => "E_VETO_IN_GROUP",
            Self::InvalidFieldBlock => "E_INVALID_FIELD_BLOCK",
            Self::InvalidFieldFilter => "E_INVALID_FIELD_FILTER",
            Self::InvalidRegex => "E_INVALID_REGEX",
            Self::SectionNoKey => "E_SECTION_NO_KEY",
            Self::SectionEmptyKey => "E_SECTION_EMPTY_KEY",
            Self::SectionMixedKeys => "E_SECTION_MIXED_KEYS",
            Self::ReservedSink => "E_RESERVED_SINK",
            Self::InvalidName => "E_INVALID_NAME",
            Self::Unsupported => "E_UNSUPPORTED",
            Self::UnknownSink => "W_UNKNOWN_SINK",
            Self::UnknownVariable => "W_UNKNOWN_VARIABLE",
            Self::NonportableRegex => "W_NONPORTABLE_REGEX",
        }
    }

    pub fn is_error(self) -> bool {
        self.as_str().starts_with("E_")
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The normative code.
    pub code: DiagnosticCode,
    /// The variable, such as `LOG_STDERR`.
    pub variable: String,
    /// The offending text.
    pub text: String,
    /// Implementation-defined explanation.
    pub message: String,
}

impl Diagnostic {
    pub fn is_error(&self) -> bool {
        self.code.is_error()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} in {}: {} ({})",
            self.code, self.variable, self.message, self.text
        )
    }
}

/// Collects diagnostics, deduplicated: a shared directive is parsed once per sink.
#[derive(Default)]
pub(crate) struct Diagnostics {
    items: RefCell<Vec<Diagnostic>>,
    seen: RefCell<HashSet<(DiagnosticCode, String, String)>>,
    /// Lint-only findings: `Config::lint()`, never `Config::diagnostics()`.
    lint: RefCell<Vec<Diagnostic>>,
}

impl Diagnostics {
    pub(crate) fn add(
        &self,
        code: DiagnosticCode,
        variable: &str,
        text: &str,
        message: impl Into<String>,
    ) {
        if self
            .seen
            .borrow_mut()
            .insert((code, variable.to_string(), text.to_string()))
        {
            self.items.borrow_mut().push(Diagnostic {
                code,
                variable: variable.to_string(),
                text: text.to_string(),
                message: message.into(),
            });
        }
    }

    /// A finding for `Config::lint()` only, such as `W_NONPORTABLE_REGEX`.
    #[cfg_attr(not(any(feature = "fields", feature = "patterns")), allow(dead_code))]
    pub(crate) fn lint(
        &self,
        code: DiagnosticCode,
        variable: &str,
        text: &str,
        message: impl Into<String>,
    ) {
        let mut lint = self.lint.borrow_mut();
        if !lint
            .iter()
            .any(|x| x.code == code && x.variable == variable && x.text == text)
        {
            lint.push(Diagnostic {
                code,
                variable: variable.to_string(),
                text: text.to_string(),
                message: message.into(),
            });
        }
    }

    pub(crate) fn linted(&self) -> Vec<Diagnostic> {
        self.lint.borrow().clone()
    }

    pub(crate) fn count(&self) -> usize {
        self.items.borrow().len()
    }

    pub(crate) fn all(&self) -> Vec<Diagnostic> {
        self.items.borrow().clone()
    }
}

/// A refused configuration: every diagnostic, warnings included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let errors = self.diagnostics.iter().filter(|d| d.is_error()).count();
        write!(
            f,
            "The logging configuration has {errors} error{}:",
            if errors == 1 { "" } else { "s" }
        )?;
        for d in &self.diagnostics {
            write!(f, "\n- {d}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}
