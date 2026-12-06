use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Event, Events, Source};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Journal directory to read instead of the journal of this machine.
    #[serde(default)]
    directory: Option<PathBuf>,
    /// journalctl matches, such as `_SYSTEMD_UNIT=sshd.service`, which limit the entries that are
    /// read. `+` separates alternatives.
    #[serde(default)]
    matches: Vec<String>,
}

/// The systemd journal, read with `journalctl`.
///
/// Every entry becomes one event, formatted as
/// `<time> <_SYSTEMD_UNIT> <_UID> <SYSLOG_IDENTIFIER>[<_PID>]: <MESSAGE>`, with `-` for a
/// missing field. journald sets the time, unit and uid itself, and their values contain no
/// spaces, so a filter that anchors them cannot be satisfied by a process that forges the rest.
pub struct Journalctl {
    directory: Option<PathBuf>,
    matches: Vec<String>,
}

impl Journalctl {
    pub fn new(config: Config) -> Result<Self> {
        let Config { directory, matches } = config;
        for item in &matches {
            ensure!(is_match(item), "invalid match '{item}'");
        }
        Ok(Self { directory, matches })
    }
}

/// Whether `item` is a journalctl match, `FIELD=value` or `+`. This also keeps it from being
/// parsed as an option.
fn is_match(item: &str) -> bool {
    if item == "+" {
        return true;
    }
    item.split_once('=').is_some_and(|(field, _)| {
        !field.is_empty()
            && field
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

impl Source for Journalctl {
    fn events(&self) -> Result<Events<'_>> {
        let mut command = Command::new("journalctl");
        command.args(["--output=json", "--all", "--no-pager"]);
        if let Some(directory) = &self.directory {
            command.arg("--directory").arg(directory);
        }
        command.arg("--").args(&self.matches);
        // stderr is passed through, since it carries notices such as missing permissions
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("failed to run journalctl")?;
        let stdout = child.stdout.take().context("journalctl has no stdout")?;
        Ok(Box::new(JournalEvents {
            child,
            stdout: BufReader::new(stdout),
            finished: false,
        }))
    }
}

struct JournalEvents {
    child: Child,
    stdout: BufReader<ChildStdout>,
    finished: bool,
}

impl JournalEvents {
    fn read_event(&mut self) -> Result<Option<Event>> {
        let mut line = Vec::new();
        self.stdout
            .read_until(b'\n', &mut line)
            .context("failed to read the output of journalctl")?;
        if line.is_empty() {
            let status = self.child.wait().context("failed to wait for journalctl")?;
            ensure!(status.success(), "journalctl failed: {status}");
            return Ok(None);
        }
        let entry: Map<String, Value> =
            serde_json::from_slice(&line).context("journalctl printed an invalid entry")?;
        Ok(Some(Event {
            message: format_entry(&entry)?,
        }))
    }
}

impl Iterator for JournalEvents {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let event = self.read_event();
        if !matches!(event, Ok(Some(_))) {
            self.finished = true;
        }
        event.transpose()
    }
}

impl Drop for JournalEvents {
    fn drop(&mut self) {
        // Reading stopped early, so journalctl may still be running
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn format_entry(entry: &Map<String, Value>) -> Result<String> {
    let micros = field(entry, "__REALTIME_TIMESTAMP")
        .context("journal entry has no timestamp")?
        .parse::<u64>()
        .context("journal entry has an invalid timestamp")?;
    let unit = field(entry, "_SYSTEMD_UNIT");
    let uid = field(entry, "_UID");
    let identifier = field(entry, "SYSLOG_IDENTIFIER").or_else(|| field(entry, "_COMM"));
    let mut text = format!(
        "{} {} {} {}",
        format_time(micros / 1_000_000),
        unit.as_deref().unwrap_or("-"),
        uid.as_deref().unwrap_or("-"),
        identifier.as_deref().unwrap_or("-"),
    );
    if let Some(pid) = field(entry, "_PID") {
        text.push_str(&format!("[{pid}]"));
    }
    text.push_str(": ");
    text.push_str(field(entry, "MESSAGE").as_deref().unwrap_or(""));
    Ok(text)
}

/// Returns a field of a journal entry in the JSON output of journalctl. A field is a string, an
/// array of bytes if it is not valid UTF-8, or an array of those if the entry has it more than
/// once, in which case the values are joined with newlines.
fn field(entry: &Map<String, Value>, name: &str) -> Option<String> {
    fn bytes(value: &Value) -> Option<String> {
        let bytes = value
            .as_array()?
            .iter()
            .map(|byte| u8::try_from(byte.as_u64()?).ok())
            .collect::<Option<Vec<u8>>>()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
    fn single(value: &Value) -> Option<String> {
        match value {
            Value::String(text) => Some(text.clone()),
            _ => bytes(value),
        }
    }

    let value = entry.get(name)?;
    single(value).or_else(|| {
        let values = value
            .as_array()?
            .iter()
            .map(single)
            .collect::<Option<Vec<_>>>()?;
        Some(values.join("\n"))
    })
}

/// Formats seconds since the Unix epoch as an RFC 3339 time in UTC.
fn format_time(seconds: u64) -> String {
    let days = seconds / 86_400;
    let time = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

/// Converts days since 1970-01-01 to a proleptic Gregorian date, with the algorithm from Howard
/// Hinnant's "chrono-Compatible Low-Level Date Algorithms".
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn format(value: Value) -> String {
        format_entry(value.as_object().unwrap()).unwrap()
    }

    #[test]
    fn formats_entry() {
        let entry = json!({
            "__REALTIME_TIMESTAMP": "1796519821123456",
            "_SYSTEMD_UNIT": "ssh.service",
            "_UID": "0",
            "SYSLOG_IDENTIFIER": "sshd",
            "_COMM": "sshd",
            "_PID": "4250",
            "MESSAGE": "Invalid user admin from 203.0.113.9 port 51822",
            "_HOSTNAME": "host",
        });

        assert_eq!(
            format(entry),
            "2026-12-06T01:17:01Z ssh.service 0 sshd[4250]: \
             Invalid user admin from 203.0.113.9 port 51822"
        );
    }

    #[test]
    fn marks_missing_fields() {
        let entry = json!({
            "__REALTIME_TIMESTAMP": "0",
            "_COMM": "kworker",
        });

        assert_eq!(format(entry), "1970-01-01T00:00:00Z - - kworker: ");

        let entry = json!({"__REALTIME_TIMESTAMP": "0", "MESSAGE": "hi"});

        assert_eq!(format(entry), "1970-01-01T00:00:00Z - - -: hi");
    }

    #[test]
    fn decodes_binary_and_repeated_fields() {
        let entry = json!({
            "__REALTIME_TIMESTAMP": "0",
            "SYSLOG_IDENTIFIER": ["a", "b"],
            "MESSAGE": [98, 97, 100, 32, 255, 10, 110, 101, 120, 116],
        });

        assert_eq!(
            format(entry),
            "1970-01-01T00:00:00Z - - a\nb: bad \u{fffd}\nnext"
        );
    }

    #[test]
    fn rejects_entry_without_timestamp() {
        let entry = json!({"MESSAGE": "hi"});

        assert!(format_entry(entry.as_object().unwrap()).is_err());
    }

    #[test]
    fn formats_dates() {
        assert_eq!(format_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_time(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(format_time(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn validates_matches() {
        for valid in ["_SYSTEMD_UNIT=ssh.service", "+", "PRIORITY=", "_UID=0"] {
            assert!(is_match(valid), "{valid}");
        }
        for invalid in ["ssh.service", "--since=today", "=x", "unit=ssh", "-u"] {
            assert!(!is_match(invalid), "{invalid}");
        }
    }
}
