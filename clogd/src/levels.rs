//! Levels on the OpenTelemetry SeverityNumber scale (1-24).

use std::collections::BTreeMap;
use std::fmt;

use crate::name;

/// The canonical levels: the lowest severity of each band. Severities themselves stay numbers,
/// because records and declared levels use the whole scale, including the steps between bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    Trace = 1,
    Debug = 5,
    Info = 9,
    Notice = 10,
    Warning = 13,
    Error = 17,
    Critical = 18,
    Alert = 19,
    /// FATAL; 22-24 are in its band too.
    Emergency = 21,
    /// Above every level: passes nothing.
    Off = 25,
}

impl Level {
    pub const ALL: [Level; 10] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Notice,
        Level::Warning,
        Level::Error,
        Level::Critical,
        Level::Alert,
        Level::Emergency,
        Level::Off,
    ];

    pub fn severity(self) -> u8 {
        self as u8
    }

    /// A canonical name or alias in any case, "-" or "_": all, warn, err, crit, fatal, emerg, none.
    pub fn from_name(name: &str) -> Option<Level> {
        Some(match name::key(name).as_str() {
            "trace" | "all" => Level::Trace,
            "debug" => Level::Debug,
            "info" => Level::Info,
            "notice" => Level::Notice,
            "warning" | "warn" => Level::Warning,
            "error" | "err" => Level::Error,
            "critical" | "crit" => Level::Critical,
            "alert" => Level::Alert,
            "emergency" | "emerg" | "fatal" => Level::Emergency,
            "off" | "none" => Level::Off,
            _ => return None,
        })
    }

    /// The band a severity falls in: 14 is Warning, 25 and above is Off, below 1 is Trace.
    pub fn band(severity: u8) -> Level {
        Level::ALL
            .into_iter()
            .rev()
            .find(|l| severity >= l.severity())
            .unwrap_or(Level::Trace)
    }

    /// The canonical name, such as "warning".
    pub fn label(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Notice => "notice",
            Level::Warning => "warning",
            Level::Error => "error",
            Level::Critical => "critical",
            Level::Alert => "alert",
            Level::Emergency => "emergency",
            Level::Off => "off",
        }
    }
}

/// A level that `Levels::with_custom` cannot declare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidLevel(pub String);

impl fmt::Display for InvalidLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidLevel {}

/// Level names: the canonical ones plus names an implementation declares.
#[derive(Clone, Debug, Default)]
pub struct Levels {
    custom: BTreeMap<String, u8>,
}

impl Levels {
    pub const ALL: u8 = 1;
    pub const WARNING: u8 = 13;
    pub const OFF: u8 = 25;

    pub fn new() -> Self {
        Self::default()
    }

    /// Canonical levels plus declared names => severity 1-24.
    pub fn with_custom<N: AsRef<str>>(
        custom: impl IntoIterator<Item = (N, u8)>,
    ) -> Result<Self, InvalidLevel> {
        let mut levels = Self::default();
        for (n, severity) in custom {
            let n = n.as_ref();
            let key = name::key(n);
            if !name::is_valid(&key) {
                return Err(InvalidLevel(format!("Level \"{n}\" is not an ASCII name.")));
            }
            if Level::from_name(&key).is_some() {
                return Err(InvalidLevel(format!(
                    "Level \"{n}\" is canonical and cannot be redefined."
                )));
            }
            if !(1..=24).contains(&severity) {
                return Err(InvalidLevel(format!(
                    "Level \"{n}\" needs a severity from 1 to 24."
                )));
            }
            levels.custom.insert(key, severity);
        }
        Ok(levels)
    }

    /// Severity of a canonical or declared name; `None` when unknown.
    pub fn severity(&self, name: &str) -> Option<u8> {
        let key = name::key(name);
        self.custom
            .get(&key)
            .copied()
            .or_else(|| Level::from_name(&key).map(Level::severity))
    }

    /// The exclusive upper bound of a range that ends at `severity`: the next canonical level
    /// above it, so `..warning` passes the whole warning band (13-16).
    pub fn ceiling(&self, severity: u8) -> u8 {
        Level::ALL
            .into_iter()
            .map(Level::severity)
            .find(|&l| l > severity)
            .unwrap_or(Level::Off.severity())
    }

    /// The canonical name of the band a severity falls in.
    pub fn name(&self, severity: u8) -> &'static str {
        Level::band(severity).label()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_bands() {
        let levels = Levels::with_custom([("verbose", 3u8)]).unwrap();
        assert_eq!(levels.severity("WARN"), Some(13));
        assert_eq!(levels.severity("verbose"), Some(3));
        assert_eq!(levels.severity("nope"), None);
        assert_eq!(levels.ceiling(13), 17);
        assert_eq!(levels.ceiling(21), 25);
        assert_eq!(levels.name(14), "warning");
        assert_eq!(levels.name(30), "off");
        assert!(Levels::with_custom([("info", 3u8)]).is_err());
        assert!(Levels::with_custom([("x", 0u8)]).is_err());
    }
}
