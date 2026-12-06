mod logfile;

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
