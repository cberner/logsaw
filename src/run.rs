use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::filter::{Filter, Outcome};
use crate::source::{Event, Source};
use crate::state;

/// Directory, in the configuration directory, that holds the output of a run. It is kept apart
/// from the configuration so that the Codex sandbox can make it writable, which lets Codex run
/// logsaw itself.
pub const OUTPUT_DIR: &str = "output";

/// Name of the file, in the output directory, that a run writes its output to.
pub const OUTPUT_FILE: &str = "output.txt";

/// Number of values listed in the summary for each named capture group, and of unlisted fields.
const TOP_VALUES: usize = 5;

/// What a run reports on the console. Log content is untrusted and is only ever written to the
/// output file, so this must not hold anything that is derived from it. The `run_with_codex`
/// helper reads the number of unexpected events from the first line.
pub struct Status {
    events: u64,
    unexpected: u64,
    output_path: PathBuf,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Unexpected events: {} of {}",
            self.unexpected, self.events
        )?;
        write!(f, "Output written to {}", self.output_path.display())
    }
}

/// Reads the events of every source that follow its marked position, and writes those that no
/// filter expects, followed by a summary of every source, to the output file. Each run replaces
/// the output of the previous one, along with the positions that it reached, so that
/// `logsaw mark` always marks what the output file covers.
pub fn run(config_dir: &Path) -> Result<Status> {
    let config = Config::load(config_dir)?;
    let mut starts = Vec::new();
    for (name, source) in &config.sources {
        starts.push(state::marked(config_dir, name, source.as_ref())?);
    }

    let output_dir = config_dir.join(OUTPUT_DIR);
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;
    for name in config.sources.keys() {
        state::clear_pending(config_dir, name)?;
    }
    let output_path = output_dir.join(OUTPUT_FILE);
    let file = create_output_file(&output_path)
        .with_context(|| format!("failed to create {}", output_path.display()))?;
    let mut out = BufWriter::new(file);

    let mut summaries = Vec::new();
    let mut positions = Vec::new();
    for ((name, source), start) in config.sources.iter().zip(&starts) {
        let filters = config
            .filters
            .iter()
            .filter(|filter| filter.source() == name)
            .collect();
        let (summary, position) =
            process(name, source.as_ref(), start.as_deref(), filters, &mut out)?;
        summaries.push(summary);
        positions.push((name, position));
    }

    writeln!(out, "=== Summary ===")?;
    for summary in &summaries {
        summary.write(&mut out)?;
    }
    out.flush()?;
    for (name, position) in positions {
        if let Some(position) = position {
            state::write_pending(config_dir, name, &position)?;
        }
    }

    Ok(Status {
        events: summaries.iter().map(|summary| summary.events).sum(),
        unexpected: summaries.iter().map(|summary| summary.unexpected).sum(),
        output_path,
    })
}

/// Replaces the output file with a new one. Codex can write to the output directory, but logsaw
/// also runs outside its sandbox, so an existing entry is removed rather than written through: it
/// may be a link to a file elsewhere.
fn create_output_file(path: &Path) -> io::Result<File> {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(err);
    }
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Writes the unexpected events of a source as they are read, rather than collecting them, since
/// a log can be large. Also returns the position that the source was read up to.
fn process<'a>(
    name: &'a str,
    source: &dyn Source,
    start: Option<&str>,
    filters: Vec<&'a Filter>,
    out: &mut dyn Write,
) -> Result<(SourceSummary<'a>, Option<String>)> {
    let mut summary = SourceSummary {
        name,
        events: 0,
        unexpected: 0,
        filters: filters
            .into_iter()
            .map(|filter| (filter, FilterStats::default()))
            .collect(),
    };
    let context = || format!("failed to read source '{name}'");
    let mut events = source.events(start).with_context(context)?;
    for event in events.by_ref() {
        let event = event.with_context(context)?;
        summary.events += 1;
        // Every filter is tried, so that each filter's statistics cover all the events it matches
        let mut expected = false;
        let mut near_misses = Vec::new();
        for (index, (filter, stats)) in summary.filters.iter_mut().enumerate() {
            match filter.apply(&event) {
                Outcome::Expected(captures) => {
                    expected = true;
                    stats.record(&captures);
                }
                Outcome::UnlistedFields(names) => near_misses.push((index, names)),
                Outcome::NotExpected => {}
            }
        }
        if !expected {
            if summary.unexpected == 0 {
                writeln!(out, "=== {name}: unexpected events ===")?;
            }
            summary.unexpected += 1;
            write_event(&event, out)?;
            for (index, names) in near_misses {
                summary.filters[index].1.record_near_miss(&names);
            }
        }
    }
    if summary.unexpected > 0 {
        writeln!(out)?;
    }
    Ok((summary, events.reached()))
}

/// Writes an event as a line `event`, followed by one indented line per value: the metadata,
/// marked as such, and then the fields. Sanitizing keeps every value on its own line.
fn write_event(event: &Event, out: &mut dyn Write) -> Result<()> {
    writeln!(out, "event")?;
    for (name, value) in &event.metadata {
        writeln!(out, "  {} [metadata]: {}", sanitize(name), sanitize(value))?;
    }
    for (name, value) in &event.fields {
        writeln!(out, "  {}: {}", sanitize(name), sanitize(value))?;
    }
    Ok(())
}

struct SourceSummary<'a> {
    name: &'a str,
    events: u64,
    unexpected: u64,
    filters: Vec<(&'a Filter, FilterStats)>,
}

impl SourceSummary<'_> {
    fn write(&self, out: &mut dyn Write) -> Result<()> {
        writeln!(
            out,
            "{}: {}, {} unexpected",
            self.name,
            count_events(self.events),
            self.unexpected
        )?;
        for (filter, stats) in &self.filters {
            writeln!(out, "  {}: {}", filter.id(), count_events(stats.events))?;
            for (group, values) in &stats.captures {
                writeln!(out, "    {group}: {}", top_values(values))?;
            }
            if stats.near_misses > 0 {
                writeln!(
                    out,
                    "    near misses: {}, with fields that it has no matcher for: {}",
                    count_events(stats.near_misses),
                    top_values(&stats.unlisted)
                )?;
            }
        }
        Ok(())
    }
}

/// Lists the most frequent values, with their counts.
fn top_values(values: &HashMap<String, u64>) -> String {
    let mut values: Vec<_> = values.iter().collect();
    values.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let mut top: Vec<_> = values
        .iter()
        .take(TOP_VALUES)
        .map(|(value, count)| format!("{} ({count})", sanitize(value)))
        .collect();
    if values.len() > TOP_VALUES {
        top.push(format!("{} more", values.len() - TOP_VALUES));
    }
    top.join(", ")
}

#[derive(Default)]
struct FilterStats {
    events: u64,
    /// Number of times that each value was captured, keyed by the name of the capture group.
    captures: BTreeMap<String, HashMap<String, u64>>,
    /// Unexpected events that the filter would have matched, but for fields that it lacks a
    /// matcher for.
    near_misses: u64,
    /// Number of near misses that had each of those fields.
    unlisted: HashMap<String, u64>,
}

impl FilterStats {
    fn record(&mut self, captures: &[(&str, &str)]) {
        self.events += 1;
        for &(group, value) in captures {
            let values = self.captures.entry(group.to_owned()).or_default();
            *values.entry(value.to_owned()).or_default() += 1;
        }
    }

    fn record_near_miss(&mut self, unlisted: &[&str]) {
        self.near_misses += 1;
        for &name in unlisted {
            *self.unlisted.entry(name.to_owned()).or_default() += 1;
        }
    }
}

fn count_events(count: u64) -> String {
    if count == 1 {
        "1 event".to_owned()
    } else {
        format!("{count} events")
    }
}

/// Escapes control characters. Log content is untrusted, and must not be able to change how the
/// output file is rendered when it is viewed in a terminal. The same holds for the files that
/// Codex writes, which error messages quote.
pub fn sanitize(text: &str) -> String {
    let mut sanitized = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() && c != '\t' {
            sanitized.extend(c.escape_default());
        } else {
            sanitized.push(c);
        }
    }
    sanitized
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn write(dir: &TempDir, name: &str, contents: &str) {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn logfile_source(dir: &TempDir, name: &str, log: &str) {
        let log_path = dir.path().join("logs").join(format!("{name}.log"));
        write(dir, &format!("logs/{name}.log"), log);
        write(
            dir,
            &format!("sources/{name}.toml"),
            &format!(
                "source_type = \"logfile\"\n[config]\nfile_pattern = '{}'\n",
                log_path.display()
            ),
        );
    }

    fn filter(dir: &TempDir, id: &str, source: &str, line: &str) {
        write(
            dir,
            &format!("expected/{id}.toml"),
            &format!(
                "id = \"{id}\"\nsource = \"{source}\"\nreason = \"r\"\n[field]\nline = '{line}'\n"
            ),
        );
    }

    /// Returns the output, with the directory removed from the paths of the log files.
    fn run_to_string(dir: &TempDir) -> String {
        let status = run(dir.path()).unwrap();
        let output = fs::read_to_string(status.output_path).unwrap();
        output.replace(&format!("{}/", dir.path().display()), "")
    }

    #[test]
    fn prints_unexpected_events_and_summary() {
        let dir = TempDir::new().unwrap();
        logfile_source(
            &dir,
            "auth",
            "sshd: Accepted publickey for alice from 10.0.0.1\n\
             sshd: Failed password for root from 203.0.113.9\n\
             sshd: Accepted publickey for bob from 10.0.0.1\n\
             CRON: session opened for user root\n\
             sshd: Accepted publickey for alice from 10.0.0.2\n\
             sudo: mallory : command not allowed\n",
        );
        logfile_source(&dir, "web", "GET /\n");
        filter(
            &dir,
            "ssh-publickey",
            "auth",
            r"sshd: Accepted publickey for (?P<user>\w+) from (?P<ip>10\.[\d.]+)",
        );
        filter(
            &dir,
            "cron-session",
            "auth",
            "CRON: session (opened|closed) for user root",
        );
        filter(&dir, "web-index", "web", "GET /");

        assert_eq!(
            run_to_string(&dir),
            "=== auth: unexpected events ===\n\
             event\n\
             \x20 path [metadata]: logs/auth.log\n\
             \x20 line: sshd: Failed password for root from 203.0.113.9\n\
             event\n\
             \x20 path [metadata]: logs/auth.log\n\
             \x20 line: sudo: mallory : command not allowed\n\
             \n\
             === Summary ===\n\
             auth: 6 events, 2 unexpected\n\
             \x20 cron-session: 1 event\n\
             \x20 ssh-publickey: 3 events\n\
             \x20   ip: 10.0.0.1 (2), 10.0.0.2 (1)\n\
             \x20   user: alice (2), bob (1)\n\
             web: 1 event, 0 unexpected\n\
             \x20 web-index: 1 event\n"
        );
    }

    #[test]
    fn filters_only_apply_to_their_source() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "auth", "hello\n");
        logfile_source(&dir, "web", "hello\n");
        filter(&dir, "hello", "web", "hello");

        assert_eq!(
            run_to_string(&dir),
            "=== auth: unexpected events ===\n\
             event\n\
             \x20 path [metadata]: logs/auth.log\n\
             \x20 line: hello\n\
             \n\
             === Summary ===\n\
             auth: 1 event, 1 unexpected\n\
             web: 1 event, 0 unexpected\n\
             \x20 hello: 1 event\n"
        );
    }

    #[test]
    fn limits_reported_capture_values() {
        let dir = TempDir::new().unwrap();
        logfile_source(
            &dir,
            "app",
            "id 1\nid 2\nid 3\nid 4\nid 5\nid 6\nid 7\nid 7\n",
        );
        filter(&dir, "ids", "app", r"id (?P<id>\d)");

        assert_eq!(
            run_to_string(&dir),
            "=== Summary ===\n\
             app: 8 events, 0 unexpected\n\
             \x20 ids: 8 events\n\
             \x20   id: 7 (2), 1 (1), 2 (1), 3 (1), 4 (1), 2 more\n"
        );
    }

    #[test]
    fn filter_can_match_metadata() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\n");
        write(
            &dir,
            "expected/elsewhere.toml",
            "id = \"elsewhere\"\nsource = \"app\"\nreason = \"r\"\n\
             [field]\nline = 'ok'\n[metadata]\npath = '/var/log/app\\.log'\n",
        );

        let output = run_to_string(&dir);

        assert!(output.contains("app: 1 event, 1 unexpected\n"), "{output}");
    }

    #[test]
    fn reports_filters_that_lack_matchers_for_fields() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\n");
        write(
            &dir,
            "expected/narrow.toml",
            "id = \"narrow\"\nsource = \"app\"\nreason = \"r\"\n[field]\n[metadata]\npath = '.*'\n",
        );

        let output = run_to_string(&dir);

        assert!(
            output.ends_with(
                "app: 1 event, 1 unexpected\n\
                 \x20 narrow: 0 events\n\
                 \x20   near misses: 1 event, with fields that it has no matcher for: line (1)\n"
            ),
            "{output}"
        );
    }

    #[test]
    fn escapes_control_characters() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "a\x1b[2Kb\rc\td\n");

        let output = run_to_string(&dir);

        assert!(
            output.contains("\n  line: a\\u{1b}[2Kb\\rc\td\n"),
            "{output}"
        );
    }

    #[test]
    fn reports_status_and_replaces_previous_output() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\nsurprise\x1b[2K\nok\n");
        filter(&dir, "ok", "app", "ok");
        write(
            &dir,
            "output/output.txt",
            &"output of an earlier run\n".repeat(100),
        );
        let output_path = dir.path().join("output/output.txt");

        let status = run(dir.path()).unwrap();

        assert_eq!(
            status.to_string(),
            format!(
                "Unexpected events: 1 of 3\nOutput written to {}",
                output_path.display()
            )
        );
        assert_eq!(
            run_to_string(&dir),
            "=== app: unexpected events ===\n\
             event\n\
             \x20 path [metadata]: logs/app.log\n\
             \x20 line: surprise\\u{1b}[2K\n\
             \n\
             === Summary ===\n\
             app: 3 events, 1 unexpected\n\
             \x20 ok: 2 events\n"
        );
    }

    #[test]
    fn invalid_configuration_leaves_previous_output() {
        let dir = TempDir::new().unwrap();
        write(&dir, "sources/app.toml", "source_type = \"telepathy\"\n");
        write(&dir, "output/output.txt", "output of an earlier run\n");

        write(
            &dir,
            "output/app.state.toml",
            "position of an earlier run\n",
        );

        assert!(run(dir.path()).is_err());

        assert_eq!(
            fs::read_to_string(dir.path().join("output/output.txt")).unwrap(),
            "output of an earlier run\n"
        );
        assert!(dir.path().join("output/app.state.toml").exists());
    }

    #[test]
    fn starts_after_marked_position() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\nsurprise\n");
        filter(&dir, "ok", "app", "ok");
        run(dir.path()).unwrap();

        // Nothing is marked yet, so the next run reads the same events
        let status = run(dir.path()).unwrap();
        assert!(
            status
                .to_string()
                .starts_with("Unexpected events: 1 of 2\n")
        );
        state::mark(dir.path(), &[], None).unwrap();
        write(&dir, "logs/app.log", "ok\nsurprise\nok\nanother\n");

        assert_eq!(
            run_to_string(&dir),
            "=== app: unexpected events ===\n\
             event\n\
             \x20 path [metadata]: logs/app.log\n\
             \x20 line: another\n\
             \n\
             === Summary ===\n\
             app: 2 events, 1 unexpected\n\
             \x20 ok: 1 event\n"
        );
    }

    #[test]
    fn failed_run_leaves_nothing_to_mark() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\n");
        run(dir.path()).unwrap();
        assert!(dir.path().join("output/app.state.toml").exists());

        // Not a gzip file, so reading it fails
        let log_path = dir.path().join("logs/app.log.gz");
        write(&dir, "logs/app.log.gz", "ok\n");
        write(
            &dir,
            "sources/app.toml",
            &format!(
                "source_type = \"logfile\"\n[config]\nfile_pattern = '{}'\n",
                log_path.display()
            ),
        );
        assert!(run(dir.path()).is_err());

        assert!(!dir.path().join("output/app.state.toml").exists());
        assert!(state::mark(dir.path(), &[], None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn replaces_link_instead_of_writing_through_it() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "surprise\n");
        write(&dir, "elsewhere.txt", "keep me\n");
        fs::create_dir(dir.path().join("output")).unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("elsewhere.txt"),
            dir.path().join("output/output.txt"),
        )
        .unwrap();

        run(dir.path()).unwrap();

        let output_path = dir.path().join("output/output.txt");
        assert!(!output_path.is_symlink());
        assert!(
            fs::read_to_string(output_path)
                .unwrap()
                .contains("surprise")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("elsewhere.txt")).unwrap(),
            "keep me\n"
        );
    }
}
