use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::filter::Filter;
use crate::source::Source;

/// Directory, in the configuration directory, that holds the output of a run. It is kept apart
/// from the configuration so that the Codex sandbox can make it writable, which lets Codex run
/// logsaw itself.
pub const OUTPUT_DIR: &str = "output";

/// Name of the file, in the output directory, that a run writes its output to.
pub const OUTPUT_FILE: &str = "output.txt";

/// Number of values listed in the summary for each named capture group.
const TOP_CAPTURES: usize = 5;

/// What a run reports on the console. Log content is untrusted and is only ever written to the
/// output file, so this must not hold anything that is derived from it.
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

/// Writes the events that no filter expects, followed by a summary of every source, to the
/// output file. Each run replaces the output of the previous one.
pub fn run(config_dir: &Path) -> Result<Status> {
    let config = Config::load(config_dir)?;

    let output_dir = config_dir.join(OUTPUT_DIR);
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;
    let output_path = output_dir.join(OUTPUT_FILE);
    let file = File::create(&output_path)
        .with_context(|| format!("failed to create {}", output_path.display()))?;
    let mut out = BufWriter::new(file);

    let mut summaries = Vec::new();
    for (name, source) in &config.sources {
        let filters = config
            .filters
            .iter()
            .filter(|filter| filter.source() == name)
            .collect();
        summaries.push(process(name, source.as_ref(), filters, &mut out)?);
    }

    writeln!(out, "=== Summary ===")?;
    for summary in &summaries {
        summary.write(&mut out)?;
    }
    out.flush()?;

    Ok(Status {
        events: summaries.iter().map(|summary| summary.events).sum(),
        unexpected: summaries.iter().map(|summary| summary.unexpected).sum(),
        output_path,
    })
}

/// Writes the unexpected events of a source as they are read, rather than collecting them, since
/// a log can be large.
fn process<'a>(
    name: &'a str,
    source: &dyn Source,
    filters: Vec<&'a Filter>,
    out: &mut dyn Write,
) -> Result<SourceSummary<'a>> {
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
    for event in source.events().with_context(context)? {
        let event = event.with_context(context)?;
        summary.events += 1;
        // Every filter is tried, so that each filter's statistics cover all the events it matches
        let mut expected = false;
        for (filter, stats) in &mut summary.filters {
            if let Some(captures) = filter.captures(&event.message) {
                expected = true;
                stats.record(&captures);
            }
        }
        if !expected {
            if summary.unexpected == 0 {
                writeln!(out, "=== {name}: unexpected events ===")?;
            }
            summary.unexpected += 1;
            writeln!(out, "{}", sanitize(&event.message))?;
        }
    }
    if summary.unexpected > 0 {
        writeln!(out)?;
    }
    Ok(summary)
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
                let mut values: Vec<_> = values.iter().collect();
                values.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
                let mut top: Vec<_> = values
                    .iter()
                    .take(TOP_CAPTURES)
                    .map(|(value, count)| format!("{} ({count})", sanitize(value)))
                    .collect();
                if values.len() > TOP_CAPTURES {
                    top.push(format!("{} more", values.len() - TOP_CAPTURES));
                }
                writeln!(out, "    {group}: {}", top.join(", "))?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct FilterStats {
    events: u64,
    /// Number of times that each value was captured, keyed by the name of the capture group.
    captures: BTreeMap<String, HashMap<String, u64>>,
}

impl FilterStats {
    fn record(&mut self, captures: &[(&str, &str)]) {
        self.events += 1;
        for &(group, value) in captures {
            let values = self.captures.entry(group.to_owned()).or_default();
            *values.entry(value.to_owned()).or_default() += 1;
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
/// output file is rendered when it is viewed in a terminal.
fn sanitize(text: &str) -> String {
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
        write(
            &dir,
            "expected/ssh.toml",
            "id = \"ssh-publickey\"\n\
             source = \"auth\"\n\
             reason = \"Key based logins from the internal network\"\n\
             match = ['\\.log: sshd: Accepted publickey for (?P<user>\\w+) from (?P<ip>10\\.[\\d.]+)$']\n",
        );
        write(
            &dir,
            "expected/cron.toml",
            "id = \"cron-session\"\n\
             source = \"auth\"\n\
             reason = \"Scheduled jobs\"\n\
             match = ['\\.log: CRON: session (opened|closed) for user root$']\n",
        );
        write(
            &dir,
            "expected/web.toml",
            "id = \"web-index\"\n\
             source = \"web\"\n\
             reason = \"Public page\"\n\
             match = ['\\.log: GET /$']\n",
        );

        assert_eq!(
            run_to_string(&dir),
            "=== auth: unexpected events ===\n\
             logs/auth.log: sshd: Failed password for root from 203.0.113.9\n\
             logs/auth.log: sudo: mallory : command not allowed\n\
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
        write(
            &dir,
            "expected/hello.toml",
            "id = \"hello\"\nsource = \"web\"\nreason = \"Greeting\"\nmatch = ['\\.log: hello$']\n",
        );

        assert_eq!(
            run_to_string(&dir),
            "=== auth: unexpected events ===\n\
             logs/auth.log: hello\n\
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
        write(
            &dir,
            "expected/id.toml",
            "id = \"ids\"\nsource = \"app\"\nreason = \"Identifiers\"\nmatch = ['\\.log: id (?P<id>\\d)$']\n",
        );

        assert_eq!(
            run_to_string(&dir),
            "=== Summary ===\n\
             app: 8 events, 0 unexpected\n\
             \x20 ids: 8 events\n\
             \x20   id: 7 (2), 1 (1), 2 (1), 3 (1), 4 (1), 2 more\n"
        );
    }

    #[test]
    fn escapes_control_characters() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "a\x1b[2Kb\rc\td\n");

        let output = run_to_string(&dir);

        assert!(
            output.contains("\nlogs/app.log: a\\u{1b}[2Kb\\rc\td\n"),
            "{output}"
        );
    }

    #[test]
    fn reports_status_and_replaces_previous_output() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app", "ok\nsurprise\x1b[2K\nok\n");
        write(
            &dir,
            "expected/ok.toml",
            "id = \"ok\"\nsource = \"app\"\nreason = \"Heartbeat\"\nmatch = ['\\.log: ok$']\n",
        );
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
            fs::read_to_string(output_path).unwrap(),
            format!(
                "=== app: unexpected events ===\n\
                 {}/logs/app.log: surprise\\u{{1b}}[2K\n\
             \n\
             === Summary ===\n\
                 app: 3 events, 1 unexpected\n\
                 \x20 ok: 2 events\n",
                dir.path().display()
            )
        );
    }

    #[test]
    fn invalid_configuration_leaves_previous_output() {
        let dir = TempDir::new().unwrap();
        write(&dir, "sources/app.toml", "source_type = \"telepathy\"\n");
        write(&dir, "output/output.txt", "output of an earlier run\n");

        assert!(run(dir.path()).is_err());

        assert_eq!(
            fs::read_to_string(dir.path().join("output/output.txt")).unwrap(),
            "output of an earlier run\n"
        );
    }
}
