//! The logger with capturing sinks, without installing it; one test installs it with `init()`.

use std::sync::{Arc, Mutex};

use clogd::{Config, OnError};
use clogd_log::{build, init, Built, InitError, Sinks};
use log::{Level, LevelFilter, Log, Metadata, Record};

/// A sink that keeps "target level message" for every record it gets.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl Capture {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl Log for Capture {
    fn enabled(&self, _meta: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        self.0.lock().unwrap().push(format!(
            "{} {} {}",
            record.target(),
            record.level(),
            record.args()
        ));
    }

    fn flush(&self) {}
}

/// Sinks `a` and `b`, each capturing, built from the given variables.
fn logger(vars: &[(&str, &str)]) -> (Built, Capture, Capture) {
    let (a, b) = (Capture::default(), Capture::default());
    let (ca, cb) = (a.clone(), b.clone());
    let sinks = Sinks::new()
        .add("a", &[], move |_| Ok(Box::new(ca.clone())))
        .add("b", &[], move |_| Ok(Box::new(cb.clone())));
    let built = build(Config::builder().env(vars.iter().copied()), sinks)
        .unwrap_or_else(|e| panic!("refused: {e}"));
    (built, a, b)
}

/// Sends one record through the logger's own `enabled()` check, as the `log` macros do.
fn send(logger: &dyn Log, target: &str, level: Level, args: std::fmt::Arguments<'_>) {
    let meta = Metadata::builder().target(target).level(level).build();
    if logger.enabled(&meta) {
        logger.log(&Record::builder().metadata(meta).args(args).build());
    }
}

#[test]
fn each_record_goes_to_the_sinks_that_pass_it() {
    let (built, a, b) = logger(&[
        ("LOG_SINKS", "a,b"),
        ("LOG_A", "warning, app=debug"),
        ("LOG_B", "error"),
    ]);
    let logger = &built.logger;
    send(logger, "app::orders", Level::Debug, format_args!("one"));
    send(logger, "php", Level::Warn, format_args!("two"));
    send(logger, "php", Level::Error, format_args!("three"));
    assert_eq!(
        a.lines(),
        ["app::orders DEBUG one", "php WARN two", "php ERROR three"]
    );
    assert_eq!(b.lines(), ["php ERROR three"]);
}

#[test]
fn the_floor_becomes_the_max_level() {
    let (built, _, _) = logger(&[
        ("LOG_SINKS", "a,b"),
        ("LOG_A", "warning, app=info"),
        ("LOG_B", "error"),
    ]);
    assert_eq!(built.logger.max_level(), LevelFilter::Info);
    let (built, _, _) = logger(&[("LOG_SINKS", "a"), ("LOG_A", "notice")]);
    assert_eq!(built.logger.max_level(), LevelFilter::Warn);
}

#[test]
fn a_channel_veto_ends_at_enabled_with_descendants() {
    let (built, a, _) = logger(&[("LOG_SINKS", "a"), ("LOG_A", "trace, !app::health")]);
    let meta = Metadata::builder()
        .target("app::health::probe")
        .level(Level::Error)
        .build();
    assert!(!built.logger.enabled(&meta));
    send(
        &built.logger,
        "app::healthy",
        Level::Error,
        format_args!("kept"),
    );
    assert_eq!(a.lines(), ["app::healthy ERROR kept"]);
}

#[test]
fn a_sink_that_passes_nothing_is_not_built() {
    let (built, _, _) = logger(&[("LOG_SINKS", "a,b"), ("LOG_B", "off")]);
    assert_eq!(built.logger.sinks(), 1);
}

#[test]
fn a_factory_error_skips_the_sink() {
    let sinks = Sinks::new().add("a", &["path"], |o| {
        Err(format!("cannot open {}", o.get("path").map_or("?", |p| p.as_str())).into())
    });
    let built = build(
        Config::builder().env([("LOG_SINKS", "a"), ("LOG_A_PATH", "/x")]),
        sinks,
    )
    .unwrap();
    assert_eq!(built.logger.sinks(), 0);
    assert_eq!(built.errors, ["Sink \"a\" failed to build: cannot open /x"]);
}

#[test]
fn span_blocks_are_unsupported() {
    let built = build(
        Config::builder()
            .env([("LOG_SINKS", "a"), ("LOG_A", "warning, app[request]=debug")])
            .on_error(OnError::Drop),
        Sinks::new().add("a", &[], |_| Ok(Box::new(Capture::default()))),
    )
    .unwrap();
    let codes: Vec<&str> = built
        .config
        .diagnostics()
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["E_UNSUPPORTED"]);
}

#[test]
#[cfg(feature = "patterns")]
fn the_template_is_the_literal_of_a_message_without_arguments() {
    let (built, a, _) = logger(&[
        ("LOG_SINKS", "a"),
        ("LOG_A", "info, !~\"^order \\\\d+ paid$\""),
    ]);
    send(
        &built.logger,
        "app",
        Level::Info,
        format_args!("order 7 paid"),
    );
    send(
        &built.logger,
        "app",
        Level::Info,
        format_args!("order {} paid", 8),
    );
    // A literal is its own template and is vetoed; with an argument there is no template,
    // so the formatted message is tested and vetoed too.
    assert!(a.lines().is_empty());
    send(
        &built.logger,
        "app",
        Level::Info,
        format_args!("order {} shipped", 9),
    );
    assert_eq!(a.lines(), ["app INFO order 9 shipped"]);
}

#[test]
#[cfg(all(feature = "kv", feature = "fields"))]
fn key_values_are_fields() {
    let (built, a, _) = logger(&[
        ("LOG_SINKS", "a"),
        ("LOG_A", "warning, app{order=1042}=debug"),
    ]);
    let kvs: &[(&str, i32)] = &[("order", 1042)];
    let other: &[(&str, i32)] = &[("order", 7)];
    for (kv, message) in [(kvs, "kept"), (other, "dropped")] {
        let meta = Metadata::builder()
            .target("app")
            .level(Level::Debug)
            .build();
        assert!(built.logger.enabled(&meta));
        built.logger.log(
            &Record::builder()
                .metadata(meta)
                .args(format_args!("{message}"))
                .key_values(&kv)
                .build(),
        );
    }
    assert_eq!(a.lines(), ["app DEBUG kept"]);
}

#[test]
#[cfg(all(not(feature = "kv"), feature = "fields"))]
fn without_kv_a_record_has_no_fields() {
    let (built, a, _) = logger(&[
        ("LOG_SINKS", "a"),
        ("LOG_A", "warning, app{order=1042}=debug"),
    ]);
    send(&built.logger, "app", Level::Debug, format_args!("dropped"));
    assert!(a.lines().is_empty());
}

#[test]
#[cfg(not(feature = "fields"))]
fn without_fields_field_blocks_are_unsupported() {
    let built = build(
        Config::builder()
            .env([("LOG_SINKS", "a"), ("LOG_A", "warning, app{uid=1}=debug")])
            .on_error(OnError::Drop),
        Sinks::new().add("a", &[], |_| Ok(Box::new(Capture::default()))),
    )
    .unwrap();
    assert_eq!(built.config.diagnostics()[0].code.as_str(), "E_UNSUPPORTED");
}

/// The only test that installs the global logger: one per process.
#[test]
fn init_refuses_before_installing_then_installs() {
    let refused = init(
        Config::builder().env([("LOG_STDERR", "warnig")]),
        Sinks::default(),
    );
    assert!(matches!(refused, Err(InitError::Config(_))));

    let a = Capture::default();
    let ca = a.clone();
    let installed = init(
        Config::builder().env([("LOG_SINKS", "a"), ("LOG_A", "warning, my_app=debug")]),
        Sinks::new().add("a", &[], move |_| Ok(Box::new(ca.clone()))),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(installed.errors.is_empty());
    assert_eq!(log::max_level(), LevelFilter::Debug);
    log::debug!(target: "my_app::orders", "order {} paid", 1);
    log::debug!(target: "php", "dropped");
    assert_eq!(a.lines(), ["my_app::orders DEBUG order 1 paid"]);

    let again = init(Config::builder().env([("LOG_SINKS", "a")]), Sinks::new());
    assert!(matches!(again, Err(InitError::AlreadySet(_))));
}
