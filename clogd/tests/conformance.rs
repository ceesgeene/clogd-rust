//! Runs the shared conformance vectors: diagnostics, active sinks, effective directives and record
//! cases, then the same checks after loading each form of `Config::export_env()`: effective,
//! expanded and compact.
//!
//! The vectors are the JSON files `clogd/clogd-spec` builds, from the `clogd-spec` dev-dependency;
//! `CLOGD_VECTORS` points at a file or directory instead, such as a local spec checkout. A vector runs with
//! its `on_error` mode, `throw` when absent: then a vector with an error expects the configuration
//! to be refused, with exactly its diagnostics. A vector that needs a profile this build does not
//! compile in is skipped; with `implements`, it runs with exactly those profiles.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;

use clogd::{
    Config, ConfigError, Diagnostic, Levels, OnError, OwnedSpans, Profile, Record, RegexDialect,
    Spans,
};
use serde_json::{Map, Value};

/// A record from a vector case. Fields named "message" or "template" are ordinary fields. Dotted
/// paths dig into nested objects; a key that holds the whole path wins.
struct VectorRecord {
    channel: String,
    level: u8,
    message: String,
    template: Option<String>,
    fields: Map<String, Value>,
    spans: OwnedSpans,
}

impl Record for VectorRecord {
    fn channel(&self) -> &str {
        &self.channel
    }

    fn level(&self) -> u8 {
        self.level
    }

    fn message(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.message)
    }

    fn template(&self) -> Option<&str> {
        self.template.as_deref()
    }

    fn field(&self, path: &str) -> Option<Cow<'_, str>> {
        if let Some(value) = self.fields.get(path) {
            return text(value);
        }
        let mut value: Option<&Value> = None;
        for key in path.split('.') {
            let map = match value {
                None => &self.fields,
                Some(Value::Object(m)) => m,
                Some(_) => return None,
            };
            value = Some(map.get(key)?);
        }
        value.and_then(text)
    }

    fn spans(&self) -> &dyn Spans {
        &self.spans
    }
}

/// A JSON scalar as text: numbers as digits (2.0 as "2"), booleans as true/false. Objects,
/// arrays and null have no text.
fn text(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::String(s) => Some(Cow::Borrowed(s)),
        Value::Bool(b) => Some(Cow::Borrowed(if *b { "true" } else { "false" })),
        Value::Number(n) => Some(Cow::Owned(match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{f:.0}"),
            _ => n.to_string(),
        })),
        _ => None,
    }
}

/// Nested span fields under their dotted path, as `OwnedSpans` holds them.
fn flatten(prefix: &str, fields: &Map<String, Value>, out: &mut BTreeMap<String, String>) {
    for (key, value) in fields {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(nested) => flatten(&path, nested, out),
            other => {
                if let Some(t) = text(other) {
                    out.insert(path, t.into_owned());
                }
            }
        }
    }
}

/// The vector files as `(file name, JSON text)`: `CLOGD_VECTORS` when set, else the pinned
/// `clogd-spec` crate.
fn vector_files() -> Vec<(String, String)> {
    let Some(path) = std::env::var_os("CLOGD_VECTORS").map(PathBuf::from) else {
        return clogd_spec::vectors()
            .iter()
            .map(|(name, json)| (name.to_string(), json.to_string()))
            .collect();
    };
    let mut files: Vec<PathBuf> = if path.is_file() {
        vec![path.clone()]
    } else {
        std::fs::read_dir(&path)
            .unwrap_or_else(|e| panic!("No conformance vectors at {}: {e}", path.display()))
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect()
    };
    files.sort();
    assert!(
        !files.is_empty(),
        "No conformance vectors at {}",
        path.display()
    );
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file)
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            (
                file.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                text,
            )
        })
        .collect()
}

fn profile(name: &str) -> Option<Profile> {
    [
        Profile::Core,
        Profile::Fields,
        Profile::Patterns,
        Profile::Spans,
    ]
    .into_iter()
    .find(|p| p.as_str() == name)
}

/// The profiles to load a vector with, or `None` when this build cannot run it.
fn profiles(vector: &Value) -> Option<Vec<Profile>> {
    let implements: Option<Vec<&str>> = vector["implements"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect());
    let main = vector["profile"].as_str().unwrap_or("core");
    for name in std::iter::once(main).chain(implements.iter().flatten().copied()) {
        if !profile(name).is_some_and(Profile::compiled) {
            return None;
        }
    }
    Some(match implements {
        Some(names) => names.into_iter().filter_map(profile).collect(),
        None => [
            Profile::Core,
            Profile::Fields,
            Profile::Patterns,
            Profile::Spans,
        ]
        .into_iter()
        .filter(|p| p.compiled())
        .collect(),
    })
}

fn on_error(vector: &Value) -> OnError {
    match vector["on_error"].as_str().unwrap_or("throw") {
        "block" => OnError::Block,
        "drop" => OnError::Drop,
        _ => OnError::Throw,
    }
}

/// The configuration, or `None` when it was refused, and its diagnostics either way.
fn build(
    vector: &Value,
    env: &BTreeMap<String, String>,
    profiles: &[Profile],
    mode: OnError,
) -> (Option<Config>, Vec<Diagnostic>) {
    let mut builder = Config::builder()
        .env(env.clone())
        .profiles(profiles)
        .on_error(mode);
    if let Some(context) = vector["context"].as_str() {
        builder = builder.context(context);
    }
    if let Some(separator) = vector["separator"].as_str() {
        builder = builder.separator(separator);
    }
    if vector["regex"].as_str() == Some("native") {
        builder = builder.regex(RegexDialect::Native);
    }
    match builder.build() {
        Ok(config) => {
            let diagnostics = config.diagnostics().to_vec();
            (Some(config), diagnostics)
        }
        Err(ConfigError { diagnostics }) => (None, diagnostics),
    }
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code.as_str()).collect()
}

/// Every case's outcome against the vector's `expect`; failures as messages.
fn check_cases(vector: &Value, config: &Config, label: &str, failures: &mut Vec<String>) {
    let levels = Levels::new();
    let sink = vector["sink"].as_str().unwrap_or("");
    for (i, case) in vector["cases"].as_array().into_iter().flatten().enumerate() {
        let level = case["level"].as_str().unwrap_or("");
        let Some(severity) = levels.severity(level) else {
            failures.push(format!("{label}case {i}: unknown level {level}"));
            continue;
        };
        let mut spans = OwnedSpans::new();
        for span in case["spans"].as_array().into_iter().flatten() {
            let mut fields = BTreeMap::new();
            if let Some(f) = span["fields"].as_object() {
                flatten("", f, &mut fields);
            }
            spans.push(span["name"].as_str().unwrap_or(""), fields);
        }
        let record = VectorRecord {
            channel: case["channel"].as_str().unwrap_or("").to_string(),
            level: severity,
            message: case["message"].as_str().unwrap_or("").to_string(),
            template: case["template"].as_str().map(str::to_string),
            fields: case["fields"].as_object().cloned().unwrap_or_default(),
            spans,
        };
        let allowed = config
            .filter(sink)
            .is_some_and(|f| !f.is_off() && f.allows(&record));
        let expect = case["expect"].as_bool().unwrap_or(false);
        if allowed != expect {
            failures.push(format!(
                "{label}case {i}: expected {expect}, got {allowed}: {case}"
            ));
        }
    }
}

fn env_of(vector: &Value) -> BTreeMap<String, String> {
    vector["env"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
        .collect()
}

/// Diagnostics, sinks, effective directives and cases, as loaded from the vector's variables.
fn check_vector(vector: &Value, profiles: &[Profile], failures: &mut Vec<String>) {
    let (config, diagnostics) = build(vector, &env_of(vector), profiles, on_error(vector));
    if let Some(expected) = vector.get("diagnostics") {
        let expected: Vec<&str> = expected
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if codes(&diagnostics) != expected {
            failures.push(format!(
                "diagnostics: expected {expected:?}, got {:?}",
                codes(&diagnostics)
            ));
        }
    }
    let Some(config) = config else {
        if vector.get("sinks").is_some()
            || vector.get("effective").is_some()
            || vector.get("cases").is_some()
        {
            failures.push("refused, but the vector has sinks, effective or cases".to_string());
        }
        return;
    };
    if let Some(expected) = vector["sinks"].as_array() {
        let expected: Vec<&str> = expected.iter().filter_map(Value::as_str).collect();
        if config.sinks() != expected.as_slice() {
            failures.push(format!(
                "active sinks: expected {expected:?}, got {:?}",
                config.sinks()
            ));
        }
    }
    if let Some(expected) = vector["effective"].as_str() {
        let sink = vector["sink"].as_str().unwrap_or("");
        let got = config
            .effective(sink)
            .iter()
            .map(|d| d.directive.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if got != expected {
            failures.push(format!(
                "effective directives: expected {expected:?}, got {got:?}"
            ));
        }
    }
    check_cases(vector, &config, "", failures);
}

/// Each env form loads to the same configuration with the same diagnostics. Expanded and compact
/// are written from what was parsed, so a `LOG` section without a usable key and an invalid
/// `LOG_LEVEL` leave no diagnostic behind there.
fn check_round_trip(vector: &Value, profiles: &[Profile], failures: &mut Vec<String>) {
    let mode = on_error(vector);
    let (config, diagnostics) = build(vector, &env_of(vector), profiles, mode);
    // A refused configuration is exported from the same variables loaded with Drop.
    let source = match config.as_ref() {
        Some(c) => c.export_env().clone(),
        None => match build(vector, &env_of(vector), profiles, OnError::Drop).0 {
            Some(c) => c.export_env().clone(),
            None => {
                failures.push("round trip: not even loaded with Drop".to_string());
                return;
            }
        },
    };
    for form in ["effective", "expanded", "compact"] {
        let env = match form {
            "effective" => source.effective(),
            "expanded" => source.expanded(),
            _ => source.compact(),
        };
        let kept: Vec<Diagnostic> = diagnostics
            .iter()
            .filter(|d| {
                form == "effective"
                    || (!d.code.as_str().starts_with("E_SECTION_")
                        && !d.variable.ends_with("LEVEL"))
            })
            .cloned()
            .collect();
        let (again, again_diagnostics) = build(vector, &env, profiles, mode);
        if codes(&kept) != codes(&again_diagnostics) {
            failures.push(format!(
                "{form}: diagnostics: expected {:?}, got {:?} from {env:?}",
                codes(&kept),
                codes(&again_diagnostics)
            ));
        }
        let refused = mode == OnError::Throw && kept.iter().any(Diagnostic::is_error);
        if refused != again.is_none() {
            failures.push(format!(
                "{form}: refused: expected {refused}, got {}",
                again.is_none()
            ));
        }
        if let (Some(config), Some(again)) = (config.as_ref(), again.as_ref()) {
            if config.sinks() != again.sinks() {
                failures.push(format!(
                    "{form}: active sinks: expected {:?}, got {:?}",
                    config.sinks(),
                    again.sinks()
                ));
            }
            check_cases(vector, again, &format!("{form}: "), failures);
        }
    }
}

#[test]
fn vectors() {
    let (mut run, mut skipped) = (0, 0);
    let mut report = Vec::new();
    for (file_name, text) in vector_files() {
        let vectors: Vec<Value> =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file_name}: {e}"));
        for vector in &vectors {
            let name = format!("{file_name}: {}", vector["name"].as_str().unwrap_or("?"));
            let Some(profiles) = profiles(vector) else {
                skipped += 1;
                continue;
            };
            run += 1;
            let mut failures = Vec::new();
            check_vector(vector, &profiles, &mut failures);
            check_round_trip(vector, &profiles, &mut failures);
            for failure in failures {
                report.push(format!("{name}: {failure}"));
            }
        }
    }
    println!("{run} vectors run, {skipped} skipped");
    assert!(
        report.is_empty(),
        "{} failure(s) in {run} vectors:\n{}",
        report.len(),
        report.join("\n")
    );
}
