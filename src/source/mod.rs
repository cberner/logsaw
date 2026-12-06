mod logfile;

use anyhow::Result;
use serde::Deserialize;

/// A single log entry.
#[derive(Debug)]
pub struct Event {
    /// The text that filters are matched against. Untrusted: it may be attacker controlled.
    pub message: String,
}

pub type Events<'a> = Box<dyn Iterator<Item = Result<Event>> + 'a>;

/// A log that events can be read from.
pub trait Source {
    /// Returns the events of this source in chronological order.
    fn events(&self) -> Result<Events<'_>>;
}

/// Contents of a `sources/*.toml` file. There is one variant per supported `source_type`.
#[derive(Debug, Deserialize)]
#[serde(
    tag = "source_type",
    content = "config",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum SourceConfig {
    Logfile(logfile::Config),
}

impl SourceConfig {
    pub fn build(self) -> Result<Box<dyn Source>> {
        Ok(match self {
            Self::Logfile(config) => Box::new(logfile::Logfile::new(config)?),
        })
    }
}
