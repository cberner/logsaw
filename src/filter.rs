use std::borrow::Cow;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::Deserialize;

use crate::source::Event;

/// Contents of an `expected/*.toml` file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterConfig {
    id: String,
    source: String,
    reason: String,
    /// Maps each field name to a regex. Nested tables give dotted names.
    #[serde(rename = "field")]
    fields: Option<toml::Value>,
    /// Maps metadata names to regexes, like `fields`.
    metadata: Option<toml::Value>,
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

#[derive(Debug)]
struct Matcher {
    name: String,
    /// Anchored at both ends, so that it has to match the whole value.
    regex: Regex,
    /// Whether the regex has named groups, whose captures are reported.
    has_groups: bool,
}

/// Marks the events of one source as expected. An event is expected if every value of every
/// field has a field matcher that matches it, every metadata value that has a matcher matches
/// it, and every matcher matched at least one value. Anything else is unexpected, so that a
/// filter never covers more than it spells out.
///
/// A field matcher also applies to metadata of its name. Sources can come to treat a field as
/// metadata, and the filters that were written before that have to keep matching.
#[derive(Debug)]
pub struct Filter {
    id: String,
    source: String,
    /// Sorted by name, as are `metadata`.
    fields: Vec<Matcher>,
    metadata: Vec<Matcher>,
}

/// The result of applying a filter to an event.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<'a> {
    /// The name and value of each named group that was captured.
    Expected(Vec<(&'a str, &'a str)>),
    /// Every matcher matched, but the event has fields that the filter has no matcher for.
    UnlistedFields(Vec<&'a str>),
    NotExpected,
}

impl Filter {
    pub fn new(config: FilterConfig) -> Result<Self> {
        let FilterConfig {
            id,
            source,
            reason,
            fields,
            metadata,
            thresholds,
        } = config;
        ensure!(!id.is_empty(), "filter id is empty");
        ensure!(!reason.trim().is_empty(), "filter '{id}' has no reason");
        // Limits cannot be enforced yet. They are rejected rather than ignored, so that a filter
        // never accepts more than its author meant
        ensure!(
            thresholds.is_unlimited(),
            "filter '{id}' has thresholds, which are not supported yet"
        );
        let mut groups = Vec::new();
        let fields = matchers(&id, "field", fields, &mut groups)?;
        let metadata = matchers(&id, "metadata", metadata, &mut groups)?;
        ensure!(
            !fields.is_empty() || !metadata.is_empty(),
            "filter '{id}' has no matchers"
        );
        // A field matcher also applies to metadata, so the name would have two matchers
        if let Some(matcher) = metadata
            .iter()
            .find(|matcher| find(&fields, &matcher.name).is_some())
        {
            bail!(
                "filter '{id}' has both a field and a metadata matcher for '{}'",
                matcher.name
            );
        }
        Ok(Self {
            id,
            source,
            fields,
            metadata,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Name of the source that this filter applies to.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Almost every call rejects the event, and `run` calls this for every filter on every
    /// event. So nothing is allocated before all the matchers have matched.
    pub fn apply<'a>(&'a self, event: &'a Event) -> Outcome<'a> {
        let mut unlisted = false;
        let mut has_groups = false;
        for (name, value, is_field) in values(event) {
            if let Some(matcher) = self.matcher(name, is_field) {
                if !matcher.regex.is_match(value) {
                    return Outcome::NotExpected;
                }
                has_groups |= matcher.has_groups;
            } else {
                unlisted |= is_field;
            }
        }
        // A matcher never matches an event that has no value for it
        let has_value = |values: &[(Cow<'static, str>, String)], matcher: &Matcher| {
            values.iter().any(|(name, _)| *name == matcher.name)
        };
        let unused = |matcher: &Matcher, is_field: bool| {
            !has_value(&event.metadata, matcher) && !(is_field && has_value(&event.fields, matcher))
        };
        if (self.fields.iter()).any(|matcher| unused(matcher, true))
            || (self.metadata.iter()).any(|matcher| unused(matcher, false))
        {
            return Outcome::NotExpected;
        }

        if unlisted {
            let mut names = Vec::new();
            for (name, _) in &event.fields {
                if find(&self.fields, name).is_none() && !names.contains(&name.as_ref()) {
                    names.push(name.as_ref());
                }
            }
            return Outcome::UnlistedFields(names);
        }
        let mut captures = Vec::new();
        if has_groups {
            for (name, value, is_field) in values(event) {
                let Some(matcher) = self.matcher(name, is_field) else {
                    continue;
                };
                if !matcher.has_groups {
                    continue;
                }
                let Some(captured) = matcher.regex.captures(value) else {
                    return Outcome::NotExpected;
                };
                captures.extend(
                    (matcher.regex.capture_names().flatten())
                        .filter_map(|group| Some((group, captured.name(group)?.as_str()))),
                );
            }
        }
        Outcome::Expected(captures)
    }

    /// The matcher for a value of an event. A field matcher also applies to metadata.
    fn matcher(&self, name: &str, is_field: bool) -> Option<&Matcher> {
        find(&self.fields, name).or_else(|| {
            if is_field {
                None
            } else {
                find(&self.metadata, name)
            }
        })
    }
}

/// The name and value of each field and then of each metadata value, and whether it is a field.
fn values(event: &Event) -> impl Iterator<Item = (&str, &str, bool)> {
    let fields = (event.fields.iter()).map(|(name, value)| (name.as_ref(), value.as_str(), true));
    let metadata =
        (event.metadata.iter()).map(|(name, value)| (name.as_ref(), value.as_str(), false));
    fields.chain(metadata)
}

fn find<'a>(matchers: &'a [Matcher], name: &str) -> Option<&'a Matcher> {
    let index = matchers
        .binary_search_by(|matcher| matcher.name.as_str().cmp(name))
        .ok()?;
    Some(&matchers[index])
}

/// Compiles the `[field]` or `[metadata]` table of a filter into matchers, sorted by name.
/// `groups` collects the capture group names of the filter, which must be unique.
fn matchers(
    id: &str,
    table_name: &str,
    table: Option<toml::Value>,
    groups: &mut Vec<String>,
) -> Result<Vec<Matcher>> {
    let Some(table) = table else {
        return Ok(Vec::new());
    };
    let toml::Value::Table(table) = table else {
        bail!(
            "filter '{id}': {table_name} must be a table that maps each {table_name} name to a \
             regex, such as [{table_name}] followed by name = '...'"
        );
    };
    let mut patterns = Vec::new();
    flatten("", table, &mut patterns).with_context(|| format!("filter '{id}': [{table_name}]"))?;

    let mut matchers = Vec::new();
    for (name, pattern) in patterns {
        let context = || format!("filter '{id}' has an invalid regex for {table_name} '{name}'");
        // Checked on its own first, so that the anchors cannot change how it parses
        let regex = Regex::new(&pattern).with_context(context)?;
        for group in regex.capture_names().flatten() {
            ensure!(
                !groups.contains(&group.to_owned()),
                "filter '{id}' uses the capture group name '{group}' more than once"
            );
            groups.push(group.to_owned());
        }
        let regex = Regex::new(&format!("^(?:{pattern})$")).with_context(context)?;
        let has_groups = regex.capture_names().flatten().next().is_some();
        matchers.push(Matcher {
            name,
            regex,
            has_groups,
        });
    }
    matchers.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(pair) = matchers
        .windows(2)
        .find(|pair| pair[0].name == pair[1].name)
    {
        bail!(
            "filter '{id}' has more than one {table_name} matcher for '{}'",
            pair[0].name
        );
    }
    Ok(matchers)
}

/// Collects the regexes of a matcher table, giving a nested table's entries dotted names.
fn flatten(prefix: &str, table: toml::Table, out: &mut Vec<(String, String)>) -> Result<()> {
    for (key, value) in table {
        let name = if prefix.is_empty() {
            key
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::String(pattern) => out.push((name, pattern)),
            toml::Value::Table(table) => flatten(&name, table, out)?,
            other => bail!(
                "the matcher for '{name}' must be a regex string, not {}",
                other.type_str()
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    fn filter(toml: &str) -> Result<Filter> {
        let body = format!("id = \"x\"\nsource = \"auth\"\nreason = \"r\"\n{toml}");
        Filter::new(toml::from_str(&body).unwrap())
    }

    fn event(fields: &[(&'static str, &str)], metadata: &[(&'static str, &str)]) -> Event {
        let values = |values: &[(&'static str, &str)]| {
            values
                .iter()
                .map(|&(name, value)| (Cow::Borrowed(name), value.to_owned()))
                .collect()
        };
        Event {
            fields: values(fields),
            metadata: values(metadata),
        }
    }

    #[test]
    fn requires_a_matching_matcher_for_every_field() {
        let filter = filter(
            r#"
            [field]
            line = 'session opened for user (?P<user>\w+)'
            "#,
        )
        .unwrap();

        assert_eq!(filter.id(), "x");
        assert_eq!(filter.source(), "auth");
        let opened = event(&[("line", "session opened for user alice")], &[]);
        assert_eq!(
            filter.apply(&opened),
            Outcome::Expected(vec![("user", "alice")])
        );
        // The whole value has to match
        let longer = event(&[("line", "pam: session opened for user alice")], &[]);
        assert_eq!(filter.apply(&longer), Outcome::NotExpected);
        let extra = event(
            &[("line", "session opened for user alice"), ("tty", "pts/0")],
            &[],
        );
        assert_eq!(filter.apply(&extra), Outcome::UnlistedFields(vec!["tty"]));
    }

    #[test]
    fn matches_metadata_only_when_named() {
        let with_path =
            filter("[field]\nline = 'ok'\n[metadata]\npath = '/var/log/app\\.log'").unwrap();

        let matching = event(&[("line", "ok")], &[("path", "/var/log/app.log")]);
        assert_eq!(with_path.apply(&matching), Outcome::Expected(vec![]));
        let other_file = event(&[("line", "ok")], &[("path", "/tmp/app.log")]);
        assert_eq!(with_path.apply(&other_file), Outcome::NotExpected);
        // A matcher for something that the event lacks never matches
        let no_path = event(&[("line", "ok")], &[]);
        assert_eq!(with_path.apply(&no_path), Outcome::NotExpected);

        let line_only = filter("[field]\nline = 'ok'").unwrap();
        assert_eq!(line_only.apply(&other_file), Outcome::Expected(vec![]));

        // A metadata matcher is no matcher for a field
        let line_as_metadata = filter("[metadata]\nline = 'ok'").unwrap();
        assert_eq!(line_as_metadata.apply(&no_path), Outcome::NotExpected);
    }

    #[test]
    fn field_matcher_applies_to_metadata_of_its_name() {
        let filter =
            filter("[field]\nline = 'ok'\npath = '/var/log/(?P<file>\\w+)\\.log'").unwrap();

        let matching = event(&[("line", "ok")], &[("path", "/var/log/app.log")]);
        assert_eq!(
            filter.apply(&matching),
            Outcome::Expected(vec![("file", "app")])
        );
        let other_file = event(&[("line", "ok")], &[("path", "/tmp/app.log")]);
        assert_eq!(filter.apply(&other_file), Outcome::NotExpected);
        // It still needs a value
        let no_path = event(&[("line", "ok")], &[]);
        assert_eq!(filter.apply(&no_path), Outcome::NotExpected);
        let path_is_field = event(&[("line", "ok"), ("path", "/var/log/app.log")], &[]);
        assert_eq!(
            filter.apply(&path_is_field),
            Outcome::Expected(vec![("file", "app")])
        );
    }

    #[test]
    fn requires_every_value_of_a_repeated_field_to_match() {
        let filter = filter("[field]\nname = '/etc/(?P<file>\\w+)'").unwrap();

        let both = event(&[("name", "/etc/hosts"), ("name", "/etc/passwd")], &[]);
        assert_eq!(
            filter.apply(&both),
            Outcome::Expected(vec![("file", "hosts"), ("file", "passwd")])
        );
        let one = event(
            &[("name", "/etc/hosts"), ("name", "/root/.ssh/id_rsa")],
            &[],
        );
        assert_eq!(filter.apply(&one), Outcome::NotExpected);
    }

    #[test]
    fn mismatch_takes_precedence_over_unlisted_fields() {
        let filter = filter("[field]\nline = 'ok'\n[metadata]\npath = '/var/log/.*'").unwrap();

        let path = [("path", "/var/log/app.log")];
        // Each unlisted name is reported once, in the order of the fields
        let unlisted = event(
            &[("tty", "a"), ("line", "ok"), ("uid", "0"), ("tty", "b")],
            &path,
        );
        assert_eq!(
            filter.apply(&unlisted),
            Outcome::UnlistedFields(vec!["tty", "uid"])
        );
        let mismatch = event(&[("tty", "a"), ("line", "failed")], &path);
        assert_eq!(filter.apply(&mismatch), Outcome::NotExpected);
        let other_file = event(&[("tty", "a"), ("line", "ok")], &[("path", "/tmp/x")]);
        assert_eq!(filter.apply(&other_file), Outcome::NotExpected);
        // A field is no value for a metadata matcher of its name
        let path_is_field = event(&[("line", "ok"), ("path", "/var/log/app.log")], &[]);
        assert_eq!(filter.apply(&path_is_field), Outcome::NotExpected);
        let both = event(&[("line", "ok"), ("path", "/tmp/x")], &path);
        assert_eq!(filter.apply(&both), Outcome::UnlistedFields(vec!["path"]));
    }

    #[test]
    fn nested_tables_give_dotted_names() {
        let filter = filter(
            r#"
            [field]
            "PATH.name" = '/etc/hosts'
            [field.SYSCALL]
            exe = '/usr/bin/cat'
            "#,
        )
        .unwrap();

        let matching = event(
            &[("SYSCALL.exe", "/usr/bin/cat"), ("PATH.name", "/etc/hosts")],
            &[],
        );
        assert_eq!(filter.apply(&matching), Outcome::Expected(vec![]));
    }

    #[test]
    fn omits_groups_that_did_not_participate() {
        let filter = filter("[field]\nline = 'login(?: by (?P<user>\\w+))?'").unwrap();

        assert_eq!(
            filter.apply(&event(&[("line", "login")], &[])),
            Outcome::Expected(vec![])
        );
    }

    #[test]
    fn rejects_invalid_filters() {
        let cases = [
            ("[field]\nline = '('", "invalid regex for field 'line'"),
            // Unbalanced on its own, although valid once anchored
            ("[field]\nline = 'a)|(b'", "invalid regex for field 'line'"),
            ("[field]\n[metadata]", "no matchers"),
            ("field = ['a']", "field must be a table"),
            (
                "metadata = 'b'\n[field]\nline = 'a'",
                "metadata must be a table",
            ),
            (
                "[field]\nline = 'a'\n[metadata]\nline = 'b'",
                "both a field and a metadata matcher for 'line'",
            ),
            (
                "[field]\nline = 'a'\n[metadata]\npath = '('",
                "invalid regex for metadata 'path'",
            ),
            (
                "[field]\nline = '(?P<g>a)'\n[metadata]\npath = '(?P<g>b)'",
                "capture group name 'g' more than once",
            ),
            ("[field]\nline = 1", "must be a regex string, not integer"),
            (
                "[field]\n\"A.b\" = 'x'\n[field.A]\nb = 'y'",
                "more than one field matcher for 'A.b'",
            ),
            (
                "[field]\na = '(?P<g>x)'\nb = '(?P<g>y)'",
                "capture group name 'g' more than once",
            ),
            (
                "[field]\nline = 'a'\n[thresholds]\nmax_per_hour = 2",
                "not supported yet",
            ),
            (
                "[field]\nline = 'a'\n[thresholds]\nmax_per_day = 4",
                "not supported yet",
            ),
        ];
        for (body, expected) in cases {
            let err = format!("{:#}", filter(body).unwrap_err());
            assert!(err.contains(expected), "{err}");
        }

        let toml = "id = \"x\"\nsource = \"auth\"\nreason = \" \"\n[field]\nline = 'a'";
        let err = Filter::new(toml::from_str(toml).unwrap()).unwrap_err();
        assert!(err.to_string().contains("no reason"), "{err}");
    }

    #[test]
    fn rejects_unknown_threshold() {
        let toml = "id = \"x\"\nsource = \"auth\"\nreason = \"r\"\n[field]\nline = 'a'\n\
                    [thresholds]\nmax_per_minute = 1";

        let err = toml::from_str::<FilterConfig>(toml).unwrap_err();

        assert!(err.to_string().contains("max_per_minute"), "{err}");
    }
}
