use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Event, Events, Source};

/// Journal fields that are metadata. These are journald's bookkeeping, which differs between
/// otherwise identical entries, and routine values such as ids and source locations, which a
/// filter rarely needs to match. Every other field has to be matched.
///
/// The last group describes the logging process. journald does not always record these, and
/// their values vary between runs of one program, so as fields they would need one filter per
/// variant of a message. `_UID`, `_EXE`, `_COMM` and the unit names still identify the process.
const METADATA_FIELDS: &[&str] = &[
    "__CURSOR",
    "__REALTIME_TIMESTAMP",
    "__MONOTONIC_TIMESTAMP",
    "__SEQNUM",
    "__SEQNUM_ID",
    "_BOOT_ID",
    "_MACHINE_ID",
    "_HOSTNAME",
    "_SOURCE_REALTIME_TIMESTAMP",
    "_SOURCE_MONOTONIC_TIMESTAMP",
    "_SOURCE_BOOTTIME_TIMESTAMP",
    "_STREAM_ID",
    "_LINE_BREAK",
    "_PID",
    "_AUDIT_SESSION",
    "_SYSTEMD_SESSION",
    "_SYSTEMD_INVOCATION_ID",
    "INVOCATION_ID",
    "USER_INVOCATION_ID",
    "JOB_ID",
    "CODE_FILE",
    "CODE_LINE",
    "CODE_FUNC",
    "SYSLOG_PID",
    "SYSLOG_TIMESTAMP",
    "TID",
    "_CMDLINE",
    "_SYSTEMD_CGROUP",
    "_SELINUX_CONTEXT",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Journal directory to read instead of the journal of this machine.
    #[serde(default)]
    directory: Option<PathBuf>,
    /// journalctl matches, such as `_SYSTEMD_UNIT=ssh.service`, which limit the entries that are
    /// read. `+` separates alternatives.
    #[serde(default)]
    matches: Vec<String>,
    /// Fields to treat as metadata, in addition to `METADATA_FIELDS`.
    #[serde(default)]
    metadata_fields: Vec<String>,
}

/// The systemd journal, read with `journalctl`. Every entry is one event, with the journal's own
/// field names. A field that occurs more than once in an entry gives one value per occurrence.
pub struct Journalctl {
    directory: Option<PathBuf>,
    matches: Vec<String>,
    metadata_fields: HashSet<String>,
}

impl Journalctl {
    pub fn new(config: Config) -> Result<Self> {
        let Config {
            directory,
            matches,
            metadata_fields,
        } = config;
        for item in &matches {
            ensure!(is_match(item), "invalid match '{item}'");
        }
        for name in &metadata_fields {
            ensure!(
                is_field_name(name),
                "invalid metadata field name '{name}': journal field names consist of \
                 uppercase letters, digits and '_'"
            );
        }
        let metadata_fields = (METADATA_FIELDS.iter().map(|name| name.to_string()))
            .chain(metadata_fields)
            .collect();
        Ok(Self {
            directory,
            matches,
            metadata_fields,
        })
    }
}

fn is_field_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Whether `item` is a journalctl match, `FIELD=value` or `+`. This also keeps it from being
/// parsed as an option.
fn is_match(item: &str) -> bool {
    item == "+"
        || item
            .split_once('=')
            .is_some_and(|(field, _)| is_field_name(field))
}

impl Source for Journalctl {
    fn events(&self, start: Option<&str>) -> Result<Box<dyn Events + '_>> {
        let mut command = Command::new("journalctl");
        // --all keeps long and unprintable values, which would otherwise be hidden
        command.args(["--output=json", "--all", "--no-pager"]);
        if let Some(directory) = &self.directory {
            command.arg("--directory").arg(directory);
        }
        if let Some(cursor) = start {
            self.check_position(cursor)?;
            command.arg(format!("--after-cursor={cursor}"));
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
            metadata_fields: &self.metadata_fields,
            cursor: start.map(str::to_owned),
            finished: false,
        }))
    }

    /// The position is the cursor of the last entry that was read. journalctl continues with the
    /// entries that follow a cursor, also if the entry of the cursor is gone.
    fn check_position(&self, position: &str) -> Result<()> {
        // A cursor is a list of hex numbers, such as `s=...;i=...;b=...;m=...;t=...;x=...`. The
        // message does not repeat the position, which is untrusted
        let valid = !position.is_empty()
            && position
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'=' || byte == b';');
        ensure!(valid, "not a journal cursor");
        Ok(())
    }
}

struct JournalEvents<'a> {
    child: Child,
    stdout: BufReader<ChildStdout>,
    metadata_fields: &'a HashSet<String>,
    /// The cursor of the last entry that was read, or else the start position.
    cursor: Option<String>,
    finished: bool,
}

impl JournalEvents<'_> {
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
        if let Some(Value::String(cursor)) = entry.get("__CURSOR") {
            self.cursor = Some(cursor.clone());
        }
        Ok(Some(to_event(entry, self.metadata_fields)))
    }
}

impl Iterator for JournalEvents<'_> {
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

impl Events for JournalEvents<'_> {
    fn reached(&self) -> Option<String> {
        self.cursor.clone()
    }
}

impl Drop for JournalEvents<'_> {
    fn drop(&mut self) {
        // Reading stopped early, so journalctl may still be running
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn to_event(entry: Map<String, Value>, metadata_fields: &HashSet<String>) -> Event {
    let mut event = Event {
        fields: Vec::new(),
        metadata: Vec::new(),
    };
    for (name, value) in entry {
        let values = if metadata_fields.contains(&name) {
            &mut event.metadata
        } else {
            &mut event.fields
        };
        for value in decode(value) {
            values.push((Cow::Owned(name.clone()), value));
        }
    }
    event
}

/// Returns the values of a field in the JSON output of journalctl. A value is a string, or an
/// array of bytes if it is not valid UTF-8. A field that the entry has more than once is an
/// array of values.
fn decode(value: Value) -> Vec<String> {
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

    if let Some(value) = single(&value) {
        return vec![value];
    }
    if let Some(values) =
        (value.as_array()).and_then(|values| values.iter().map(single).collect::<Option<Vec<_>>>())
    {
        return values;
    }
    // Not a shape that journalctl prints. Kept as JSON, so that nothing is dropped
    vec![value.to_string()]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(entry: Value, metadata_fields: &[&str]) -> Event {
        let config = Config {
            directory: None,
            matches: Vec::new(),
            metadata_fields: metadata_fields
                .iter()
                .map(|name| name.to_string())
                .collect(),
        };
        let journal = Journalctl::new(config).unwrap();
        let Value::Object(entry) = entry else {
            panic!("not an object")
        };
        to_event(entry, &journal.metadata_fields)
    }

    fn values<'a>(values: &'a [(Cow<'static, str>, String)]) -> Vec<(&'a str, &'a str)> {
        values
            .iter()
            .map(|(name, value)| (name.as_ref(), value.as_str()))
            .collect()
    }

    #[test]
    fn splits_entry_into_fields_and_metadata() {
        let entry = json!({
            "__CURSOR": "s=1;i=2",
            "__REALTIME_TIMESTAMP": "1796519821123456",
            "_BOOT_ID": "b",
            "_PID": "4250",
            "CODE_LINE": "12",
            "_CMDLINE": "sshd: [accepted]",
            "_SELINUX_CONTEXT": "unconfined\n",
            "_SYSTEMD_UNIT": "ssh.service",
            "_UID": "0",
            "SYSLOG_IDENTIFIER": "sshd",
            "MESSAGE": "Invalid user admin from 203.0.113.9 port 51822",
        });

        let event = event(entry, &[]);

        assert_eq!(
            values(&event.fields),
            [
                ("MESSAGE", "Invalid user admin from 203.0.113.9 port 51822"),
                ("SYSLOG_IDENTIFIER", "sshd"),
                ("_SYSTEMD_UNIT", "ssh.service"),
                ("_UID", "0"),
            ]
        );
        assert_eq!(
            values(&event.metadata),
            [
                ("CODE_LINE", "12"),
                ("_BOOT_ID", "b"),
                ("_CMDLINE", "sshd: [accepted]"),
                ("_PID", "4250"),
                ("_SELINUX_CONTEXT", "unconfined\n"),
                ("__CURSOR", "s=1;i=2"),
                ("__REALTIME_TIMESTAMP", "1796519821123456"),
            ]
        );
    }

    #[test]
    fn config_adds_metadata_fields() {
        let entry = json!({"MESSAGE": "hi", "_AUDIT_LOGINUID": "1000"});

        let event = event(entry, &["_AUDIT_LOGINUID"]);

        assert_eq!(values(&event.fields), [("MESSAGE", "hi")]);
        assert_eq!(values(&event.metadata), [("_AUDIT_LOGINUID", "1000")]);
    }

    #[test]
    fn decodes_binary_and_repeated_fields() {
        let entry = json!({
            "SYSLOG_IDENTIFIER": ["a", [98]],
            "MESSAGE": [98, 97, 100, 32, 255, 10, 110],
            "ODD": {"x": 1},
        });

        let event = event(entry, &[]);

        assert_eq!(
            values(&event.fields),
            [
                ("MESSAGE", "bad \u{fffd}\nn"),
                ("ODD", "{\"x\":1}"),
                ("SYSLOG_IDENTIFIER", "a"),
                ("SYSLOG_IDENTIFIER", "b"),
            ]
        );
    }

    #[test]
    fn validates_config() {
        for valid in ["_SYSTEMD_UNIT=ssh.service", "+", "PRIORITY=", "_UID=0"] {
            assert!(is_match(valid), "{valid}");
        }
        for invalid in [
            "ssh.service",
            "--since=today",
            "=x",
            "unit=ssh",
            "-u",
            "1A=b",
        ] {
            assert!(!is_match(invalid), "{invalid}");
        }
        for invalid in ["", "message", "1A", "A-B"] {
            let config = Config {
                directory: None,
                matches: Vec::new(),
                metadata_fields: vec![invalid.to_owned()],
            };
            assert!(Journalctl::new(config).is_err(), "{invalid}");
        }
    }

    #[test]
    fn accepts_only_cursors_as_positions() {
        let config = Config {
            directory: None,
            matches: Vec::new(),
            metadata_fields: Vec::new(),
        };
        let journal = Journalctl::new(config).unwrap();

        let cursor = "s=5e00536b48a4439f9e783cb94ec7e446;i=17d;b=b1229bb56e0d49d3be7ebea0b297ff48;\
                      m=4d89745e;t=6623b21447155;x=7f7ea6a65481f2d8";
        assert!(journal.check_position(cursor).is_ok());
        // A position ends up in an argument of journalctl
        for position in [
            "",
            "s=1 --directory=/",
            "s=1\n",
            "s=1;i='2'",
            "4:0715adb46adb6c5f",
        ] {
            assert!(journal.check_position(position).is_err(), "{position}");
            assert!(journal.events(Some(position)).is_err(), "{position}");
        }
    }
}
