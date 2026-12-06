use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::Deserialize;

/// Contents of an `expected/*.toml` file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterConfig {
    id: String,
    source: String,
    reason: String,
    #[serde(rename = "match")]
    patterns: Vec<String>,
    #[serde(default)]
    thresholds: Thresholds,
}

/// Limits on how often a filter may match.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thresholds {
    max_per_hour: Option<u64>,
    max_per_day: Option<u64>,
}

impl Thresholds {
    fn is_unlimited(&self) -> bool {
        self.max_per_hour.is_none() && self.max_per_day.is_none()
    }
}

/// Marks the events of one source that match any of its patterns as expected.
#[derive(Debug)]
pub struct Filter {
    id: String,
    source: String,
    patterns: Vec<Regex>,
}

impl Filter {
    pub fn new(config: FilterConfig) -> Result<Self> {
        let FilterConfig {
            id,
            source,
            reason,
            patterns,
            thresholds,
        } = config;
        ensure!(!id.is_empty(), "filter id is empty");
        ensure!(!reason.trim().is_empty(), "filter '{id}' has no reason");
        ensure!(!patterns.is_empty(), "filter '{id}' has no match patterns");
        // Limits cannot be enforced yet. They are rejected rather than ignored, so that a filter
        // never accepts more than its author meant
        ensure!(
            thresholds.is_unlimited(),
            "filter '{id}' has thresholds, which are not supported yet"
        );
        let patterns = patterns
            .iter()
            .map(|pattern| {
                Regex::new(pattern)
                    .with_context(|| format!("filter '{id}' has an invalid match pattern"))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            id,
            source,
            patterns,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Name of the source that this filter applies to.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns `None` if the message does not match. Otherwise returns the name and value of each
    /// named group captured by the first pattern that matches.
    pub fn captures<'a>(&'a self, message: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
        self.patterns.iter().find_map(|pattern| {
            let captures = pattern.captures(message)?;
            let named = pattern
                .capture_names()
                .flatten()
                .filter_map(|name| Some((name, captures.name(name)?.as_str())))
                .collect();
            Some(named)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(toml: &str) -> Result<Filter> {
        Filter::new(toml::from_str(toml).unwrap())
    }

    #[test]
    fn matches_any_pattern() {
        let filter = filter(
            r#"
            id = "session"
            source = "auth"
            reason = "Routine logins"
            match = ['session opened for user (?P<user>\w+)', '^session closed$']
            "#,
        )
        .unwrap();

        assert_eq!(filter.id(), "session");
        assert_eq!(filter.source(), "auth");
        assert_eq!(
            filter.captures("pam: session opened for user alice"),
            Some(vec![("user", "alice")])
        );
        assert_eq!(filter.captures("session closed"), Some(vec![]));
        assert_eq!(filter.captures("session closed for user alice"), None);
    }

    #[test]
    fn omits_groups_that_did_not_participate() {
        let filter = filter(
            r#"
            id = "login"
            source = "auth"
            reason = "Routine logins"
            match = ['^login(?: by (?P<user>\w+))?$']
            "#,
        )
        .unwrap();

        assert_eq!(filter.captures("login"), Some(vec![]));
    }

    #[test]
    fn rejects_invalid_filters() {
        let cases = [
            ("match = ['(']", "invalid match pattern"),
            ("match = []", "no match patterns"),
            (
                "match = ['a']\n[thresholds]\nmax_per_hour = 2",
                "not supported yet",
            ),
            (
                "match = ['a']\n[thresholds]\nmax_per_day = 4",
                "not supported yet",
            ),
        ];
        for (body, expected) in cases {
            let toml = format!("id = \"x\"\nsource = \"auth\"\nreason = \"r\"\n{body}");
            let err = filter(&toml).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
        }

        let err =
            filter("id = \"x\"\nsource = \"auth\"\nreason = \" \"\nmatch = ['a']").unwrap_err();
        assert!(err.to_string().contains("no reason"), "{err}");
    }

    #[test]
    fn rejects_unknown_threshold() {
        let toml = "id = \"x\"\nsource = \"auth\"\nreason = \"r\"\nmatch = ['a']\n\
                    [thresholds]\nmax_per_minute = 1";

        let err = toml::from_str::<FilterConfig>(toml).unwrap_err();

        assert!(err.to_string().contains("max_per_minute"), "{err}");
    }
}
