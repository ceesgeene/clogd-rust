//! Behaviour through the public API that the shared vectors do not cover: builder settings,
//! filter shortcuts, the hierarchy separator, profile selection, export forms and lint.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use clogd::{
    Config, ConfigBuilder, DiagnosticCode, Level, Levels, OnError, OwnedSpans, Profile, Record,
    SinkOption, Spans, REDACTED,
};

/// A record with string fields; counts field lookups so tests can see the fast path.
#[derive(Default)]
struct Rec {
    channel: String,
    level: u8,
    template: Option<String>,
    fields: BTreeMap<String, String>,
    spans: OwnedSpans,
    lookups: AtomicUsize,
}

fn rec(channel: &str, level: Level) -> Rec {
    Rec {
        channel: channel.to_string(),
        level: level.severity(),
        ..Rec::default()
    }
}

// Builders for the tests that a reduced feature set may leave out.
#[allow(dead_code)]
impl Rec {
    fn field(mut self, name: &str, value: &str) -> Self {
        self.fields.insert(name.to_string(), value.to_string());
        self
    }

    fn template(mut self, template: &str) -> Self {
        self.template = Some(template.to_string());
        self
    }

    fn span(mut self, name: &str, fields: &[(&str, &str)]) -> Self {
        self.spans.push(name, fields.iter().copied());
        self
    }
}

impl Record for Rec {
    fn channel(&self) -> &str {
        &self.channel
    }

    fn level(&self) -> u8 {
        self.level
    }

    fn message(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn template(&self) -> Option<&str> {
        self.template.as_deref()
    }

    fn field(&self, path: &str) -> Option<Cow<'_, str>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.fields.get(path).map(|v| Cow::Borrowed(v.as_str()))
    }

    fn spans(&self) -> &dyn Spans {
        &self.spans
    }
}

fn env(vars: &[(&str, &str)]) -> ConfigBuilder {
    Config::builder().env(vars.iter().copied())
}

fn load(builder: ConfigBuilder) -> Config {
    builder.build().unwrap_or_else(|e| panic!("refused: {e}"))
}

fn codes(config: &Config) -> Vec<&'static str> {
    config
        .diagnostics()
        .iter()
        .map(|d| d.code.as_str())
        .collect()
}

fn allows(config: &Config, sink: &str, record: &Rec) -> bool {
    config.filter(sink).is_some_and(|f| f.allows(record))
}

// --- Config ---

#[test]
fn errors_refuse_the_configuration_by_default() {
    let error = env(&[("LOG_STDERR", "warnig, app=debug")])
        .build()
        .unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::UnknownLevel);
    assert!(error
        .to_string()
        .starts_with("The logging configuration has 1 error:"));

    let config = load(env(&[("LOG_STDERR", "warnig, app=debug")]).on_error(OnError::Drop));
    assert_eq!(codes(&config), ["E_UNKNOWN_LEVEL"]);
    assert!(allows(&config, "stderr", &rec("app", Level::Debug)));
}

#[test]
fn sink_names_are_looked_up_by_key() {
    let config = load(env(&[("LOG_SINKS", "My-Sink"), ("LOG_MY_SINK", "error")]));
    assert_eq!(config.sinks(), ["my_sink"]);
    assert!(config.filter("my-sink").is_some());
    assert_eq!(config.effective("MY_SINK")[0].variable, "LOG_MY_SINK");
}

#[test]
fn only_declared_options_are_read() {
    let config = load(
        env(&[
            ("LOG_FILE_PATH", "/tmp/a.log"),
            ("LOG_FILE_SECRET", "x"),
            ("LOG_SINKS", "file"),
        ])
        .available([("file", vec!["path"])]),
    );
    assert_eq!(
        config.options("file").get("path").map(String::as_str),
        Some("/tmp/a.log")
    );
    assert_eq!(config.options("file").len(), 1);
    assert_eq!(config.lint(&[])[0].variable, "LOG_FILE_SECRET");
}

#[test]
fn the_environment_beats_defaults_and_later_pairs_win() {
    // A value chained after the environment, such as from a flag, wins.
    let config = load(
        env(&[
            ("LOG_STDERR", "info"),
            ("LOG_SINKS", "stderr,file"),
            ("LOG_SINKS", "stderr"),
        ])
        .defaults([("STDERR", "debug"), ("FILE", "error")]),
    );
    assert_eq!(config.sinks(), ["stderr"]);
    assert_eq!(config.effective("stderr")[0].directive, "info");
}

#[test]
fn log_level_is_the_base_of_every_sink_and_takes_one_name() {
    let config = load(env(&[("LOG_LEVEL", "error"), ("LOG_STDERR", "app=debug")]));
    assert_eq!(
        config
            .effective("stderr")
            .iter()
            .map(|d| d.directive.as_str())
            .collect::<Vec<_>>(),
        ["error", "app=debug"]
    );
    assert!(!allows(&config, "stderr", &rec("php", Level::Warning)));

    let config = load(env(&[("LOG_LEVEL", "error, app=debug")]).on_error(OnError::Drop));
    assert_eq!(codes(&config), ["E_UNKNOWN_LEVEL"]);
}

#[test]
fn reserved_and_unknown_sinks() {
    let config =
        load(env(&[("LOG_SINKS", "stderr,mail")]).available([("stderr", Vec::<String>::new())]));
    assert_eq!(config.sinks(), ["stderr"]);
    assert_eq!(codes(&config), ["W_UNKNOWN_SINK"]); // a warning: not refused

    let error = env(&[("LOG_SINKS", "stderr,include_x")])
        .build()
        .unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::ReservedSink);
}

#[test]
fn context_selects_its_sink_list() {
    let vars = [("LOG_SINKS", "stderr"), ("LOG_SINKS_CLI", "file")];
    assert_eq!(load(env(&vars).context("cli")).sinks(), ["file"]);
    assert_eq!(load(env(&vars).context("web")).sinks(), ["stderr"]);
    assert_eq!(
        load(
            env(&[
                ("LOG_SINKS", "stderr"),
                ("LOG_SINKS_CLI", "file"),
                ("LOG_CONTEXT", "cli")
            ])
            .context("web")
        )
        .sinks(),
        ["file"]
    );
}

#[test]
fn compact_form_with_comments_and_sections() {
    let config = load(env(&[(
        "LOG",
        "# defaults\n*: warning;\nstderr: app=debug;\n@noise: off, cron;\nfile: error, @noise",
    )]));
    assert_eq!(config.sinks(), ["stderr", "file"]);
    assert!(allows(&config, "stderr", &rec("app", Level::Debug)));
    assert!(!allows(&config, "file", &rec("cron", Level::Emergency)));
    assert_eq!(config.groups(), ["noise"]);
}

#[test]
fn sections_need_a_key_and_separators() {
    let config = load(env(&[("LOG", "error; stderr: info, dblog: error")]).on_error(OnError::Drop));
    assert_eq!(codes(&config), ["E_SECTION_NO_KEY", "E_MISSING_SEPARATOR"]);
}

#[test]
fn custom_levels() {
    let levels = Levels::with_custom([("verbose", 3u8)]).unwrap();
    let config = load(env(&[("LOG_STDERR", "verbose")]).levels(levels));
    let filter = config.filter("stderr").unwrap();
    assert!(filter.may_allow(3, "app") && !filter.may_allow(2, "app"));
}

#[test]
fn a_custom_prefix() {
    let config =
        load(env(&[("APP_LOG", "stderr: error"), ("LOG", "stderr: debug")]).prefix("APP_LOG_"));
    assert_eq!(config.effective("stderr")[0].variable, "APP_LOG");
    assert!(!allows(&config, "stderr", &rec("x", Level::Warning)));
}

// --- Filter ---

#[test]
fn level_only_filters_need_no_record_and_read_no_field() {
    let config = load(env(&[("LOG_STDERR", "warning, app=debug, !php")]));
    let filter = config.filter("stderr").unwrap();
    assert!(!filter.needs_record());
    let record = rec("app", Level::Debug);
    assert!(filter.allows(&record));
    assert_eq!(record.lookups.load(Ordering::Relaxed), 0);
    assert!(!filter.may_allow(21, "php")); // the channel veto, without a record
    assert_eq!(filter.floor(), Level::Debug.severity());
}

#[test]
#[cfg(feature = "fields")]
fn a_condition_rule_or_veto_needs_the_record() {
    let filter = load(env(&[("LOG_STDERR", "warning, app{uid=1}=debug")]))
        .filter("stderr")
        .unwrap();
    assert!(filter.needs_record());
    let filter = load(env(&[("LOG_STDERR", "warning, !app{uid=1}")]))
        .filter("stderr")
        .unwrap();
    assert!(filter.needs_record());
    assert!(!filter.allows(&rec("app", Level::Error).field("uid", "1")));
    assert!(filter.allows(&rec("app", Level::Error).field("uid", "2")));
}

#[test]
#[cfg(feature = "fields")]
fn may_allow_joins_the_ranges_of_condition_rules() {
    let filter = load(env(&[("LOG_STDERR", "error, app{uid=1}=debug")]))
        .filter("stderr")
        .unwrap();
    assert!(filter.may_allow(5, "app"));
    assert!(!filter.may_allow(5, "php"));
    assert!(filter.allows(&rec("app", Level::Debug).field("uid", "1")));
    assert!(!filter.allows(&rec("app", Level::Debug).field("uid", "2")));
}

#[test]
fn a_range_ends_with_the_band_of_its_max() {
    let filter = load(env(&[("LOG_STDERR", "off, app=info..warning")]))
        .filter("stderr")
        .unwrap();
    assert!(filter.may_allow(16, "app"));
    assert!(!filter.may_allow(17, "app"));
    assert!(!filter.may_allow(8, "app"));
}

#[test]
fn a_sink_that_passes_nothing_is_off() {
    assert!(load(env(&[("LOG_STDERR", "off")]))
        .filter("stderr")
        .unwrap()
        .is_off());
    assert!(!load(env(&[("LOG_STDERR", "off, app=error")]))
        .filter("stderr")
        .unwrap()
        .is_off());
}

// --- Channel hierarchy ---

#[test]
fn a_separator_makes_rules_cover_descendants() {
    let vars = [(
        "LOG_STDERR",
        "warning, orders=debug, orders::legacy=error, order*=info",
    )];
    let config = load(env(&vars).separator("::"));
    let filter = config.filter("stderr").unwrap();
    assert!(filter.may_allow(5, "orders::payment")); // ancestor beats glob
    assert!(!filter.may_allow(13, "orders::legacy::import")); // the deeper ancestor wins
    assert!(filter.may_allow(9, "orderservice")); // not a descendant: the glob
    assert!(filter.may_allow(9, "ordersx::a")); // not a descendant of orders: the glob order*

    let flat = load(env(&vars)).filter("stderr").unwrap();
    assert!(!flat.may_allow(5, "orders::payment")); // without a separator: the glob
}

#[test]
fn a_trailing_separator_makes_no_descendant() {
    let filter = load(env(&[("LOG_STDERR", "warning, app=debug")]).separator("."))
        .filter("stderr")
        .unwrap();
    assert!(filter.may_allow(5, "app.db"));
    assert!(!filter.may_allow(5, "app."));
}

#[test]
#[should_panic(expected = "channel separator")]
fn a_separator_with_a_glob_character_is_refused() {
    let _ = env(&[]).separator("*");
}

#[test]
#[should_panic(expected = "channel separator")]
fn a_separator_with_whitespace_is_refused() {
    let _ = env(&[]).separator(" / ");
}

#[test]
fn a_veto_drops_descendants_too() {
    let filter = load(env(&[("LOG_STDERR", "debug, !app::health")]).separator("::"))
        .filter("stderr")
        .unwrap();
    assert!(!filter.may_allow(21, "app::health::probe"));
    assert!(filter.may_allow(21, "app::healthy"));
}

// --- Profiles ---

#[test]
#[cfg(feature = "spans")]
#[should_panic(expected = "Spans profile needs the Fields profile")]
fn spans_needs_fields() {
    let _ = env(&[]).profiles(&[Profile::Core, Profile::Spans]).build();
}

#[test]
fn a_missing_profile_drops_a_rule_but_stops_a_sink_that_would_lose_a_veto() {
    let core = [Profile::Core];
    let config = load(
        env(&[("LOG_STDERR", "warning, app{uid=1}=debug")])
            .profiles(&core)
            .on_error(OnError::Block),
    );
    assert_eq!(codes(&config), ["E_UNSUPPORTED"]);
    assert_eq!(config.sinks(), ["stderr"]);

    let config = load(
        env(&[("LOG_STDERR", "warning, !app{uid=1}")])
            .profiles(&core)
            .on_error(OnError::Block),
    );
    assert!(config.sinks().is_empty());

    let config = load(
        env(&[("LOG_STDERR", "warning, !~health")])
            .profiles(&core)
            .on_error(OnError::Drop),
    );
    assert_eq!(config.sinks(), ["stderr"]);

    let config = load(
        env(&[("LOG_EXCLUDE", "health")])
            .profiles(&core)
            .on_error(OnError::Block),
    );
    assert!(config.sinks().is_empty());
}

#[test]
#[cfg(feature = "patterns")]
fn patterns_without_fields() {
    let config = load(
        env(&[("LOG_STDERR", "debug, !~\"^Health\"")])
            .profiles(&[Profile::Core, Profile::Patterns]),
    );
    assert!(!allows(
        &config,
        "stderr",
        &rec("app", Level::Info).template("Health check")
    ));
    assert!(allows(
        &config,
        "stderr",
        &rec("app", Level::Info).template("Saved")
    ));
}

#[test]
#[cfg(feature = "spans")]
fn field_and_span_blocks_are_anded() {
    let config = load(env(&[(
        "LOG_STDERR",
        "warning, app[request{user=5}]{action=save}=debug",
    )]));
    let both = rec("app", Level::Debug)
        .field("action", "save")
        .span("request", &[("user", "5")]);
    let no_span = rec("app", Level::Debug).field("action", "save");
    let other_user = rec("app", Level::Debug)
        .field("action", "save")
        .span("request", &[("user", "6")]);
    assert!(allows(&config, "stderr", &both));
    assert!(!allows(&config, "stderr", &no_span));
    assert!(!allows(&config, "stderr", &other_user));
}

#[test]
#[cfg(feature = "spans")]
fn repeated_span_names_keep_their_own_fields() {
    let config = load(env(&[("LOG_STDERR", "warning, [request{user=5}]=debug")]));
    let outer = rec("app", Level::Debug)
        .span("request", &[("user", "6")])
        .span("request", &[("user", "5")]);
    assert!(allows(&config, "stderr", &outer));
}

// --- Export and lint ---

#[test]
fn export_forms() {
    let config = load(env(&[
        ("LOG", "stderr: info, @audit; @audit: info, user"),
        ("LOG_LEVEL", "error"),
        ("LOG_STDERR_FORMAT", "json"),
    ]));
    let export = config.export_env();
    assert_eq!(
        export.effective().get("LOG_LEVEL").map(String::as_str),
        Some("error")
    );
    let expanded = export.expanded();
    assert_eq!(
        expanded.get("LOG_STDERR").map(String::as_str),
        Some("info, @audit")
    );
    assert_eq!(
        expanded.get("LOG_GROUP_AUDIT").map(String::as_str),
        Some("info, user")
    );
    assert!(!expanded.contains_key("LOG") && !expanded.contains_key("LOG_LEVEL"));
    let compact = export.compact();
    assert_eq!(
        compact.get("LOG").map(String::as_str),
        Some("stderr: info, @audit; @audit: info, user")
    );
}

#[test]
fn compact_keeps_a_variable_that_has_a_default() {
    let config = load(env(&[("LOG_STDERR", "info")]).defaults([("STDERR", "error")]));
    let compact = config.export_env().compact();
    assert_eq!(compact.get("LOG_STDERR").map(String::as_str), Some("info"));
    assert!(!compact.contains_key("LOG"));
}

#[test]
#[cfg(feature = "patterns")]
fn the_suffix_is_exported_as_a_quoted_pattern_item() {
    let config = load(env(&[("LOG_STDERR", "info/a\"b")]));
    assert_eq!(
        config
            .export_env()
            .expanded()
            .get("LOG_STDERR")
            .map(String::as_str),
        Some("info, ~\"a\\\"b\"")
    );
}

#[test]
fn lint_lists_unread_variables_on_request_only() {
    let config = load(env(&[
        ("LOG_STDERR", "info"),
        ("LOG_SLACK_URL", "x"),
        ("LOG_FORMAT", "y"),
        ("OTHER", "z"),
    ]));
    assert!(config.diagnostics().is_empty());
    let lint: Vec<String> = config
        .lint(&["log_slack_*"])
        .into_iter()
        .map(|d| d.to_string())
        .collect();
    assert_eq!(
        lint,
        ["W_UNKNOWN_VARIABLE in LOG_FORMAT: Nothing reads this variable. ()"]
    );
}

#[test]
#[cfg(all(feature = "fields", feature = "patterns"))]
fn native_regexes_are_linted_not_refused() {
    let config = env(&[(
        "LOG_STDERR",
        r#"info, !~"[a&&b]", app{path=~"^/admin\>"}=debug, !~"plain""#,
    )])
    .regex(clogd::RegexDialect::Native)
    .build()
    .unwrap();
    assert!(config.diagnostics().is_empty());
    let lint: Vec<(DiagnosticCode, String)> = config
        .lint(&[])
        .into_iter()
        .map(|d| (d.code, d.text))
        .collect();
    assert_eq!(
        lint,
        [
            (DiagnosticCode::NonportableRegex, "[a&&b]".to_string()),
            (DiagnosticCode::NonportableRegex, r"^/admin\>".to_string())
        ]
    );
}

#[test]
#[cfg(feature = "patterns")]
fn portable_refuses_what_native_lints() {
    let refused = env(&[("LOG_STDERR", r#"info, !~"[a&&b]""#)])
        .build()
        .unwrap_err();
    assert_eq!(refused.diagnostics[0].code, DiagnosticCode::InvalidRegex);
}

// --- Secret options ---

const DSN: &str = "https://key@sentry.example/1";

fn secret_config() -> (ConfigBuilder, Config) {
    let builder = Config::builder()
        .available([
            ("stderr", vec![SinkOption::from("format")]),
            ("sentry", vec![SinkOption::secret("dsn")]),
        ])
        .defaults([("SENTRY_DSN", DSN)])
        .env([
            ("LOG_SINKS", "stderr,sentry"),
            ("LOG_STDERR_FORMAT", "json"),
            ("LOG_SENTRY", "error"),
        ]);
    let config = builder.clone().build().unwrap();
    (builder, config)
}

#[test]
fn the_adapter_gets_a_secret_options_value() {
    let (_, config) = secret_config();
    assert_eq!(
        config.options("sentry").get("dsn").map(String::as_str),
        Some(DSN)
    );
    assert_eq!(
        config.options("stderr").get("format").map(String::as_str),
        Some("json")
    );
}

#[test]
fn exports_keep_a_secret_and_redacted_exports_mask_it() {
    let (_, config) = secret_config();
    assert_eq!(config.export_env().effective()["LOG_SENTRY_DSN"], DSN);
    let redacted = config.export_env().redacted();
    for (form, env) in [
        ("effective", redacted.effective()),
        ("expanded", redacted.expanded()),
        ("compact", redacted.compact()),
    ] {
        assert_eq!(env["LOG_SENTRY_DSN"], REDACTED, "{form}");
        assert_eq!(env["LOG_STDERR_FORMAT"], "json", "{form}");
    }
}

#[test]
fn debug_output_never_shows_a_secret_or_the_environment() {
    let (builder, config) = secret_config();
    let builder = builder.env([("DB_PASSWORD", "hunter2")]);
    for dump in [
        format!("{builder:?}"),
        format!("{config:?}"),
        format!("{:?}", config.export_env()),
    ] {
        assert!(!dump.contains(DSN), "{dump}");
        assert!(!dump.contains("hunter2"), "{dump}");
    }
    assert!(format!("{builder:?}").contains("1 variables"));
}

#[test]
fn severities_outside_the_scale_count_as_its_nearest_end() {
    let config = load(env(&[(
        "LOG_STDERR",
        "warning, cron=off, app=error..emergency, debug=trace..trace",
    )]));
    let filter = config.filter("stderr").unwrap();
    let at = |channel: &str, level: u8| Rec {
        channel: channel.to_string(),
        level,
        ..Rec::default()
    };
    for severity in [25, 99, u8::MAX] {
        assert!(!filter.allows(&at("cron", severity)), "off, {severity}");
        assert!(!filter.may_allow(severity, "cron"), "off, {severity}");
        assert!(
            filter.allows(&at("app", severity)),
            "error..emergency, {severity}"
        );
        assert!(
            filter.may_allow(severity, "app"),
            "error..emergency, {severity}"
        );
    }
    assert!(filter.allows(&at("debug", 0)));
    assert!(!filter.allows(&at("php", 0)));
}

#[test]
fn a_sink_family_lets_the_environment_add_sinks_of_one_kind() {
    let config = load(
        env(&[
            ("LOG_SINKS", "stderr,file_errors,file_audit,file_app,syslog"),
            ("LOG_FILE_ERRORS_PATH", "/var/log/errors.log"),
            ("LOG_FILE_AUDIT_PATH", "/var/log/audit.log"),
            ("LOG_FILE_AUDIT_MODE", "0600"),
            ("LOG_FILE_APP_PATH", "/var/log/app.log"),
            ("LOG_FILE_APP_ROTATE", "daily"),
        ])
        .available([
            ("stderr", vec![]),
            ("file_app", vec!["path", "rotate"]), // its own entry wins over the family
            ("file_*", vec!["path"]),
            ("file_a*", vec!["path", "mode"]), // after file_*: never chosen
        ]),
    );
    assert_eq!(
        config.sinks(),
        ["stderr", "file_errors", "file_audit", "file_app"]
    );
    assert_eq!(codes(&config), ["W_UNKNOWN_SINK"]);
    let options = |sink| -> Vec<(String, String)> {
        config
            .options(sink)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    assert_eq!(
        options("file_errors"),
        [("path".to_string(), "/var/log/errors.log".to_string())]
    );
    assert_eq!(
        options("file_audit"),
        [("path".to_string(), "/var/log/audit.log".to_string())]
    );
    assert_eq!(options("file_app").len(), 2);
}

#[test]
fn a_family_never_makes_a_reserved_word_a_sink() {
    let config = load(
        env(&[("LOG_SINKS", "stderr,level,include_x")])
            .on_error(OnError::Drop)
            .available([("*", Vec::<&str>::new())]),
    );
    assert_eq!(config.sinks(), ["stderr"]);
    assert_eq!(codes(&config), ["E_RESERVED_SINK", "E_RESERVED_SINK"]);
}

#[test]
fn a_secret_option_of_a_family_is_masked() {
    let builder = env(&[("LOG_SINKS", "sentry_eu"), ("LOG_SENTRY_EU_DSN", DSN)])
        .available([("sentry_*", vec![SinkOption::secret("dsn")])])
        .defaults([("SENTRY_US_DSN", DSN)]);
    assert!(!format!("{builder:?}").contains(DSN));
    let config = load(builder);
    assert_eq!(
        config.options("sentry_eu").get("dsn").map(String::as_str),
        Some(DSN)
    );
    assert!(!format!("{config:?}").contains(DSN));
    assert_eq!(
        config.export_env().redacted().effective()["LOG_SENTRY_EU_DSN"],
        REDACTED
    );
}
