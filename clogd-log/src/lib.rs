//! CLOGD for the `log` facade: a global logger that sends each record to the sinks whose filter
//! passes it.
//!
//! ```no_run
//! let installed = clogd_log::init(
//!     clogd::Config::builder().defaults([("LEVEL", "warning"), ("SINKS", "stderr")]),
//!     clogd_log::Sinks::default(),
//! )
//! .expect("logging configuration");
//! for e in &installed.errors {
//!     log::error!(target: "clogd", "{e}");
//! }
//! log::info!(target: "my_app::orders", "order {} paid", 1042);
//! ```
//!
//! `log` has no spans, so span blocks give `E_UNSUPPORTED`. The `fields` and `patterns` features
//! pass through to `clogd`; `kv` reads record key-values as fields.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Write as _;
use std::sync::Arc;

use clogd::Profile;
use log::{Level, LevelFilter, Log, Metadata, Record};

/// A `log` level on CLOGD's severity scale.
pub fn severity(level: Level) -> u8 {
    match level {
        Level::Error => 17,
        Level::Warn => 13,
        Level::Info => 9,
        Level::Debug => 5,
        Level::Trace => 1,
    }
}

/// The lowest `log` level that reaches a severity: the global max level for a floor.
fn level_filter(floor: u8) -> LevelFilter {
    match floor {
        0..=1 => LevelFilter::Trace,
        2..=5 => LevelFilter::Debug,
        6..=9 => LevelFilter::Info,
        10..=13 => LevelFilter::Warn,
        14..=17 => LevelFilter::Error,
        _ => LevelFilter::Off, // log has nothing above error
    }
}

struct Sink {
    filter: Arc<clogd::Filter>,
    logger: Box<dyn Log>,
}

/// The logger: each record goes to every sink whose filter passes it.
pub struct ClogdLogger {
    sinks: Vec<Sink>,
}

impl ClogdLogger {
    /// The `log` level below which no sink passes anything; `init()` sets it as the global max.
    pub fn max_level(&self) -> LevelFilter {
        level_filter(
            self.sinks
                .iter()
                .map(|s| s.filter.floor())
                .min()
                .unwrap_or(clogd::Levels::OFF),
        )
    }

    /// The number of sinks that were built.
    pub fn sinks(&self) -> usize {
        self.sinks.len()
    }
}

impl Log for ClogdLogger {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        let severity = severity(meta.level());
        self.sinks
            .iter()
            .any(|s| s.filter.may_allow(severity, meta.target()))
    }

    fn log(&self, record: &Record<'_>) {
        let severity = severity(record.level());
        let mut view: Option<LogRecord<'_, '_>> = None; // built once, only for a sink that reads more than levels
        for sink in &self.sinks {
            if !sink.filter.may_allow(severity, record.target()) {
                continue;
            }
            if sink.filter.needs_record() {
                let view = view.get_or_insert_with(|| LogRecord::new(record, severity));
                if !sink.filter.allows(view) {
                    continue;
                }
            }
            sink.logger.log(record);
        }
    }

    fn flush(&self) {
        for sink in &self.sinks {
            sink.logger.flush();
        }
    }
}

/// A `log::Record` as a CLOGD record. The message is formatted on first use: a filter that only
/// reads fields never pays for it.
struct LogRecord<'a, 'r> {
    record: &'a Record<'r>,
    severity: u8,
    message: OnceCell<String>,
    fields: Vec<(String, String)>, // key-values as text; empty without the "kv" feature
}

impl<'a, 'r> LogRecord<'a, 'r> {
    fn new(record: &'a Record<'r>, severity: u8) -> Self {
        Self {
            record,
            severity,
            message: OnceCell::new(),
            fields: key_values(record),
        }
    }
}

#[cfg(feature = "kv")]
fn key_values(record: &Record<'_>) -> Vec<(String, String)> {
    struct Collect<'f>(&'f mut Vec<(String, String)>);
    impl<'kvs> log::kv::VisitSource<'kvs> for Collect<'_> {
        fn visit_pair(
            &mut self,
            key: log::kv::Key<'kvs>,
            value: log::kv::Value<'kvs>,
        ) -> Result<(), log::kv::Error> {
            self.0.push((key.to_string(), value.to_string()));
            Ok(())
        }
    }
    let mut fields = Vec::new();
    let _ = record.key_values().visit(&mut Collect(&mut fields));
    fields
}

#[cfg(not(feature = "kv"))]
fn key_values(_record: &Record<'_>) -> Vec<(String, String)> {
    Vec::new()
}

impl clogd::Record for LogRecord<'_, '_> {
    fn channel(&self) -> &str {
        self.record.target()
    }

    fn level(&self) -> u8 {
        self.severity
    }

    fn message(&self) -> Cow<'_, str> {
        match self.record.args().as_str() {
            Some(literal) => Cow::Borrowed(literal),
            None => Cow::Borrowed(self.message.get_or_init(|| self.record.args().to_string())),
        }
    }

    // Only a literal message without arguments keeps its text; otherwise None, and the core uses message().
    fn template(&self) -> Option<&str> {
        self.record.args().as_str()
    }

    // The last value under a key wins, as in clogd-tracing.
    fn field(&self, path: &str) -> Option<Cow<'_, str>> {
        self.fields
            .iter()
            .rev()
            .find(|(k, _)| k == path)
            .map(|(_, v)| Cow::Borrowed(v.as_str()))
    }
}

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type SinkFactory = Box<dyn Fn(&BTreeMap<String, String>) -> Result<Box<dyn Log>, BoxError>>;

/// The sinks an application provides, each with the option names it reads (`LOG_<SINK>_<OPTION>`).
pub struct Sinks {
    factories: HashMap<String, (SinkFactory, Vec<String>)>,
}

impl Sinks {
    /// No sinks.
    pub fn new() -> Self {
        Self {
            factories: HashMap::new(),
        }
    }

    pub fn add(
        mut self,
        name: &str,
        options: &[&str],
        factory: impl Fn(&BTreeMap<String, String>) -> Result<Box<dyn Log>, BoxError> + 'static,
    ) -> Self {
        let options = options.iter().map(|o| o.to_string()).collect();
        self.factories
            .insert(name.to_owned(), (Box::new(factory), options));
        self
    }
}

impl Default for Sinks {
    /// The stderr sink only.
    fn default() -> Self {
        Self::new().add("stderr", &["stream"], |o| {
            Ok(Box::new(StreamLogger {
                stdout: o.get("stream").map(String::as_str) == Some("stdout"),
            }))
        })
    }
}

/// The default sink: one line per record on stderr, or stdout with `STREAM=stdout`.
pub struct StreamLogger {
    stdout: bool,
}

impl Log for StreamLogger {
    fn enabled(&self, _meta: &Metadata<'_>) -> bool {
        true // CLOGD decides
    }

    fn log(&self, record: &Record<'_>) {
        let line = format!("{} {} {}\n", record.level(), record.target(), record.args());
        let _ = if self.stdout {
            std::io::stdout().write_all(line.as_bytes())
        } else {
            std::io::stderr().write_all(line.as_bytes())
        };
    }

    fn flush(&self) {}
}

/// A configuration loaded and its sinks built, not yet installed.
pub struct Built {
    pub logger: ClogdLogger,
    pub config: clogd::Config,
    /// Sinks whose factory failed; they are left out.
    pub errors: Vec<String>,
}

/// Loads the configuration and builds one logger per active sink. A sink that passes nothing is
/// not built; a factory error skips the sink and is returned in `errors`.
///
/// Sets the `::` separator, the available sinks and their options, and the profiles this crate
/// was built with (never Spans) on the builder.
pub fn build(builder: clogd::ConfigBuilder, sinks: Sinks) -> Result<Built, clogd::ConfigError> {
    let available: Vec<(String, Vec<String>)> = sinks
        .factories
        .iter()
        .map(|(name, (_, options))| (name.clone(), options.clone()))
        .collect();
    let mut profiles = vec![Profile::Core];
    if cfg!(feature = "fields") {
        profiles.push(Profile::Fields);
    }
    if cfg!(feature = "patterns") {
        profiles.push(Profile::Patterns);
    }
    let config = builder
        .separator("::")
        .available(available)
        .profiles(&profiles)
        .build()?;

    let mut built = Vec::new();
    let mut errors = Vec::new();
    for name in config.sinks() {
        let (Some(filter), Some((factory, _))) =
            (config.filter(name), sinks.factories.get(name.as_str()))
        else {
            continue;
        };
        if filter.is_off() {
            continue;
        }
        match factory(config.options(name)) {
            Ok(logger) => built.push(Sink { filter, logger }),
            Err(e) => errors.push(format!("Sink \"{name}\" failed to build: {e}")),
        }
    }
    Ok(Built {
        logger: ClogdLogger { sinks: built },
        config,
        errors,
    })
}

#[derive(Debug)]
pub enum InitError {
    /// A refused configuration; nothing was installed.
    Config(clogd::ConfigError),
    /// Another logger is installed.
    AlreadySet(log::SetLoggerError),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InitError::Config(e) => e.fmt(f),
            InitError::AlreadySet(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for InitError {}

pub struct Installed {
    pub config: clogd::Config,
    /// Sinks whose factory failed; they are left out.
    pub errors: Vec<String>,
}

/// `build()`, then installs the logger as the global logger with its max level.
pub fn init(builder: clogd::ConfigBuilder, sinks: Sinks) -> Result<Installed, InitError> {
    let Built {
        logger,
        config,
        errors,
    } = build(builder, sinks).map_err(InitError::Config)?;
    let max = logger.max_level();
    log::set_boxed_logger(Box::new(logger)).map_err(InitError::AlreadySet)?;
    log::set_max_level(max);
    Ok(Installed { config, errors })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(severity(Level::Warn), 13);
        assert_eq!(level_filter(1), LevelFilter::Trace);
        assert_eq!(level_filter(9), LevelFilter::Info);
        assert_eq!(level_filter(10), LevelFilter::Warn); // notice: warn is the first log level that reaches it
        assert_eq!(level_filter(18), LevelFilter::Off);
    }
}
