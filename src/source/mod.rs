mod auditd;
mod journalctl;
mod logfile;
mod time;

use std::borrow::Cow;

use anyhow::Result;
use serde::Deserialize;

/// A single log entry, as named values. A name may occur more than once, and is never both a
/// field and metadata. All values are untrusted: they may be attacker controlled.
#[derive(Debug)]
pub struct Event {
    /// What the entry says. A filter only expects the event if it has a matcher for every field.
    pub fields: Vec<(Cow<'static, str>, String)>,
    /// Where and when the entry was logged, such as a file path or a timestamp, which varies
    /// between otherwise identical entries. Filters may match it, but need not.
    pub metadata: Vec<(Cow<'static, str>, String)>,
}

/// The events of a source, in chronological order.
pub trait Events: Iterator<Item = Result<Event>> {
    /// The position that the source has been read up to, once the iterator is exhausted, or
    /// `None` if there is nothing to continue after.
    fn reached(&self) -> Option<String>;
}

/// A log that events can be read from.
///
/// A position is a string that says how far a source has been read. Positions are stored in
/// files that the Codex sandbox can write, so they are untrusted: one may make a source skip
/// events, like a filter can, and must not be able to do anything else.
pub trait Source {
    /// Returns the events that follow the position `start`, or every event without one.
    fn events(&self, start: Option<&str>) -> Result<Box<dyn Events + '_>>;

    /// Fails unless `position` has the form of a position of this source.
    fn check_position(&self, position: &str) -> Result<()>;
}

/// Contents of a `sources/*.toml` file. There is one variant per supported `source_type`, with
/// the contents of the `[config]` table, which is optional for source types that need none.
#[derive(Debug, Deserialize)]
#[serde(try_from = "RawSourceConfig")]
pub enum SourceConfig {
    Logfile(logfile::Config),
    Journalctl(journalctl::Config),
    Auditd(auditd::Config),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SourceType {
    Logfile,
    Journalctl,
    Auditd,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSourceConfig {
    source_type: SourceType,
    #[serde(default)]
    config: toml::Table,
}

impl TryFrom<RawSourceConfig> for SourceConfig {
    type Error = toml::de::Error;

    fn try_from(raw: RawSourceConfig) -> Result<Self, Self::Error> {
        let config = toml::Value::Table(raw.config);
        Ok(match raw.source_type {
            SourceType::Logfile => Self::Logfile(Deserialize::deserialize(config)?),
            SourceType::Journalctl => Self::Journalctl(Deserialize::deserialize(config)?),
            SourceType::Auditd => Self::Auditd(Deserialize::deserialize(config)?),
        })
    }
}

impl SourceConfig {
    pub fn build(self) -> Result<Box<dyn Source>> {
        Ok(match self {
            Self::Logfile(config) => Box::new(logfile::Logfile::new(config)?),
            Self::Journalctl(config) => Box::new(journalctl::Journalctl::new(config)?),
            Self::Auditd(config) => Box::new(auditd::Auditd::new(config)?),
        })
    }
}
