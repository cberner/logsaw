use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};

use anyhow::{Result, ensure};
use serde::Deserialize;

use super::logfile::{self, Line, Lines, LogFiles};
use super::time::format_time;
use super::{Event, Events, Source};

/// Once a record is this much newer than an incomplete event, the event is taken to be complete.
/// auparse uses the same timeout for events whose end-of-event record is missing.
const COMPLETION_DELAY_MS: u64 = 2000;

/// Bound on the events that are held while waiting for their remaining records.
const MAX_PENDING: usize = 10_000;

/// Keys that are metadata in any record: ids that differ between otherwise identical events.
const METADATA_KEYS: &[&str] = &["pid", "ppid", "ses", "inode", "dev"];

/// Keys that are metadata in SYSCALL records: the raw argument registers.
const SYSCALL_METADATA_KEYS: &[&str] = &["a0", "a1", "a2", "a3"];

/// Keys whose values are untrusted strings. The kernel and the audit userspace write such a
/// value in quotes, or in hex if it contains a space, a quote or a control character.
const STRING_KEYS: &[&str] = &[
    "acct",
    "cmd",
    "comm",
    "cwd",
    "data",
    "dir",
    "exe",
    "file",
    "key",
    "name",
    "new-disk",
    "ocomm",
    "old-disk",
    "path",
    "proctitle",
    "root_dir",
    "vm",
    "watch",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Glob that matches the audit log along with its rotated copies.
    #[serde(default = "default_file_pattern")]
    file_pattern: String,
    /// More names, such as `SYSCALL.tty`, to treat as metadata.
    #[serde(default)]
    metadata_fields: Vec<String>,
}

fn default_file_pattern() -> String {
    "/var/log/audit/audit.log*".to_owned()
}

/// The log files of the Linux audit daemon. The records that make up one audit event, such as
/// the SYSCALL, CWD, PATH and PROCTITLE records of a system call, become one event, in which the
/// value of `key` in a record of type `TYPE` is named `TYPE.key`.
pub struct Auditd {
    files: LogFiles,
    metadata_fields: HashSet<String>,
}

impl Auditd {
    pub fn new(config: Config) -> Result<Self> {
        let Config {
            file_pattern,
            metadata_fields,
        } = config;
        for name in &metadata_fields {
            ensure!(
                name.contains('.'),
                "invalid metadata field name '{name}': use the full name, such as SYSCALL.tty"
            );
        }
        Ok(Self {
            files: LogFiles::new(file_pattern)?,
            metadata_fields: metadata_fields.into_iter().collect(),
        })
    }
}

impl Source for Auditd {
    fn events(&self, start: Option<&str>) -> Result<Box<dyn Events + '_>> {
        Ok(Box::new(AuditEvents::new(
            self.files.lines(start)?,
            &self.metadata_fields,
        )))
    }

    fn check_position(&self, position: &str) -> Result<()> {
        logfile::check_position(position)
    }
}

/// One line of the audit log:
/// `[node=<node> ]type=<type> msg=audit(<seconds>.<millis>:<serial>): <fields>`
struct Record<'a> {
    node: Option<&'a str>,
    record_type: &'a str,
    /// `<seconds>.<millis>:<serial>`, which identifies the event on its node.
    id: &'a str,
    seconds: u64,
    millis: u32,
    serial: &'a str,
    fields: &'a str,
}

fn parse_record(line: &str) -> Option<Record<'_>> {
    let (node, rest) = match line.strip_prefix("node=") {
        Some(rest) => {
            let (node, rest) = rest.split_once(' ')?;
            (Some(node), rest)
        }
        None => (None, line),
    };
    let (record_type, rest) = rest.strip_prefix("type=")?.split_once(' ')?;
    let (id, fields) = rest.strip_prefix("msg=audit(")?.split_once("):")?;
    let (time, serial) = id.split_once(':')?;
    let (seconds, millis) = time.split_once('.')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(seconds) || millis.len() != 3 || !digits(millis) || !digits(serial) {
        return None;
    }
    Some(Record {
        node,
        record_type,
        id,
        seconds: seconds.parse().ok()?,
        millis: millis.parse().ok()?,
        serial,
        fields,
    })
}

/// A `key=value` pair of a record, or a word that is not one, such as `denied` in an AVC record.
enum Token<'a> {
    Pair(&'a str, &'a str),
    Word(&'a str),
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = token_end(rest);
        let token = &rest[..end];
        tokens.push(match token.split_once('=') {
            Some((key, value)) if !key.is_empty() => Token::Pair(key, value),
            _ => Token::Word(token),
        });
        rest = rest[end..].trim_start();
    }
    tokens
}

/// The length of the token at the start of `text`. A value in single quotes, as in the `msg='...'`
/// of the records of user space programs, may contain spaces.
fn token_end(text: &str) -> usize {
    let space = text.find(char::is_whitespace).unwrap_or(text.len());
    match text[..space].find("='") {
        Some(start) => {
            let value = start + 2;
            text[value..]
                .find('\'')
                .map_or(text.len(), |end| value + end + 1)
        }
        None => space,
    }
}

/// Returns the value of `key`, without its quotes, and decoded from hex if it is an untrusted
/// string.
fn decode_value(record_type: &str, key: &str, raw: &str) -> String {
    if let Some(text) = raw.strip_prefix('"').and_then(|raw| raw.strip_suffix('"')) {
        return text.to_owned();
    }
    let is_string =
        STRING_KEYS.contains(&key) || (record_type == "EXECVE" && is_execve_argument(key));
    match decode_hex(raw).filter(|_| is_string) {
        Some(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            if key == "proctitle" {
                // The arguments of the command line are separated by NULs
                text.replace('\0', " ")
            } else {
                text.into_owned()
            }
        }
        None => raw.to_owned(),
    }
}

/// Whether `key` names a command line argument of an EXECVE record, such as `a1`, or `a1[0]` for
/// a part of a long argument.
fn is_execve_argument(key: &str) -> bool {
    let Some(rest) = key.strip_prefix('a') else {
        return false;
    };
    let (index, part) = match rest.split_once('[') {
        Some((index, part)) => match part.strip_suffix(']') {
            Some(part) => (index, Some(part)),
            None => return false,
        },
        None => (rest, None),
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    digits(index) && part.is_none_or(digits)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

/// Adds the values of a record to an event.
fn add_record(
    event: &mut Event,
    record_type: &str,
    fields: &str,
    metadata_fields: &HashSet<String>,
) {
    // Enriched logs append the interpretations of auditd after a group separator, such as
    // `UID="root"` for `uid=0`. They repeat the fields, so they are metadata
    let (fields, enriched) = fields.split_once('\x1d').unwrap_or((fields, ""));
    add_values(event, record_type, "", fields, metadata_fields);
    for token in tokens(enriched) {
        if let Token::Pair(key, value) = token {
            let value = value.trim_matches('"').to_owned();
            event
                .metadata
                .push((Cow::Owned(format!("{record_type}.{key}")), value));
        }
    }
}

/// Adds `key=value` pairs to an event, as `<record_type>.<prefix><key>`. The words that are not
/// pairs are joined into one `<record_type>.<prefix>text` value.
fn add_values(
    event: &mut Event,
    record_type: &str,
    prefix: &str,
    text: &str,
    metadata_fields: &HashSet<String>,
) {
    let mut words = Vec::new();
    for token in tokens(text) {
        let (key, value) = match token {
            Token::Word(word) => {
                words.push(word);
                continue;
            }
            Token::Pair(key, value) => (key, value),
        };
        if prefix.is_empty()
            && key == "msg"
            && let Some(inner) = value
                .strip_prefix('\'')
                .map(|inner| inner.strip_suffix('\'').unwrap_or(inner))
        {
            add_values(event, record_type, "msg.", inner, metadata_fields);
            continue;
        }
        let name = format!("{record_type}.{prefix}{key}");
        let is_metadata = METADATA_KEYS.contains(&key)
            || (record_type == "SYSCALL"
                && prefix.is_empty()
                && SYSCALL_METADATA_KEYS.contains(&key))
            || metadata_fields.contains(&name);
        let value = decode_value(record_type, key, value);
        let values = if is_metadata {
            &mut event.metadata
        } else {
            &mut event.fields
        };
        values.push((Cow::Owned(name), value));
    }
    if !words.is_empty() {
        let name = format!("{record_type}.{prefix}text");
        let values = if metadata_fields.contains(&name) {
            &mut event.metadata
        } else {
            &mut event.fields
        };
        values.push((Cow::Owned(name), words.join(" ")));
    }
}

struct PendingEvent {
    /// The node and id of the event, or `None` for a line that is not an audit record.
    key: Option<(Option<String>, String)>,
    time_ms: u64,
    event: Event,
    complete: bool,
}

/// Groups the records of the audit log into events. Records of different events can interleave,
/// so events are held until they are complete, and are returned in the order of their first
/// record.
struct AuditEvents<'a, I> {
    lines: I,
    metadata_fields: &'a HashSet<String>,
    pending: VecDeque<PendingEvent>,
    newest_ms: u64,
    finished: bool,
}

impl<'a, I: Iterator<Item = Result<Line>>> AuditEvents<'a, I> {
    fn new(lines: I, metadata_fields: &'a HashSet<String>) -> Self {
        Self {
            lines,
            metadata_fields,
            pending: VecDeque::new(),
            newest_ms: 0,
            finished: false,
        }
    }

    fn add(&mut self, line: Line) {
        let Some(record) = parse_record(&line.text) else {
            self.pending.push_back(PendingEvent {
                key: None,
                time_ms: 0,
                event: Event {
                    fields: vec![(Cow::Borrowed("line"), line.text.clone())],
                    metadata: vec![(Cow::Borrowed("path"), line.path.to_string())],
                },
                complete: true,
            });
            return;
        };
        let time_ms = record.seconds * 1000 + u64::from(record.millis);
        self.newest_ms = self.newest_ms.max(time_ms);
        let key = (record.node.map(str::to_owned), record.id.to_owned());
        // The records of an event are usually adjacent, so the search starts at the back
        let index = self
            .pending
            .iter()
            .rposition(|event| !event.complete && event.key.as_ref() == Some(&key));
        if record.record_type == "EOE" {
            // Marks the end of an event, and carries no fields
            if let Some(index) = index {
                self.pending[index].complete = true;
            }
            return;
        }
        let index = index.unwrap_or_else(|| {
            let mut metadata = vec![
                (
                    Cow::Borrowed("time"),
                    format_time(record.seconds, Some(record.millis)),
                ),
                (Cow::Borrowed("serial"), record.serial.to_owned()),
            ];
            if let Some(node) = record.node {
                metadata.push((Cow::Borrowed("node"), node.to_owned()));
            }
            metadata.push((Cow::Borrowed("path"), line.path.to_string()));
            self.pending.push_back(PendingEvent {
                key: Some(key),
                time_ms,
                event: Event {
                    fields: Vec::new(),
                    metadata,
                },
                complete: false,
            });
            self.pending.len() - 1
        });
        add_record(
            &mut self.pending[index].event,
            record.record_type,
            record.fields,
            self.metadata_fields,
        );
    }

    /// Whether the oldest held event can be returned.
    fn front_is_ready(&self) -> bool {
        self.pending.front().is_some_and(|event| {
            event.complete
                || self.finished
                || self.pending.len() > MAX_PENDING
                || event.time_ms + COMPLETION_DELAY_MS < self.newest_ms
        })
    }
}

impl<I: Iterator<Item = Result<Line>>> Iterator for AuditEvents<'_, I> {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.front_is_ready() {
                return self.pending.pop_front().map(|pending| Ok(pending.event));
            }
            if self.finished {
                return None;
            }
            match self.lines.next() {
                Some(Ok(line)) => self.add(line),
                Some(Err(err)) => {
                    self.finished = true;
                    self.pending.clear();
                    return Some(Err(err));
                }
                None => self.finished = true,
            }
        }
    }
}

/// The position is that of the log files. Every record that was read has been returned by then,
/// so an event whose records were still being written is split between this run and the next.
impl Events for AuditEvents<'_, Lines> {
    fn reached(&self) -> Option<String> {
        self.lines.reached()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    type Values = Vec<(String, String)>;

    fn lines(lines: &[&str]) -> impl Iterator<Item = Result<Line>> + use<> {
        let path: Rc<str> = "audit.log".into();
        let lines: Vec<_> = lines.iter().map(|text| (*text).to_owned()).collect();
        lines.into_iter().map(move |text| {
            Ok(Line {
                path: Rc::clone(&path),
                text,
            })
        })
    }

    fn values(values: Vec<(Cow<'static, str>, String)>) -> Values {
        values
            .into_iter()
            .map(|(name, value)| (name.into_owned(), value))
            .collect()
    }

    fn group_with(input: &[&str], metadata_fields: &[&str]) -> Vec<(Values, Values)> {
        let metadata_fields = metadata_fields
            .iter()
            .map(|name| name.to_string())
            .collect();
        AuditEvents::new(lines(input), &metadata_fields)
            .map(|event| {
                let event = event.unwrap();
                (values(event.fields), values(event.metadata))
            })
            .collect()
    }

    fn group(input: &[&str]) -> Vec<(Values, Values)> {
        group_with(input, &[])
    }

    fn pairs(pairs: &[(&str, &str)]) -> Values {
        pairs
            .iter()
            .map(|&(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    /// The metadata that every event of `audit.log` starts with.
    fn header(time: &str, serial: &str) -> Vec<(&'static str, String)> {
        vec![
            ("time", time.to_owned()),
            ("serial", serial.to_owned()),
            ("path", "audit.log".to_owned()),
        ]
    }

    fn with_header(time: &str, serial: &str, rest: &[(&str, &str)]) -> Values {
        let mut values: Values = header(time, serial)
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        values.extend(pairs(rest));
        values
    }

    #[test]
    fn groups_records_of_a_system_call() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.243:24287): arch=c000003e syscall=257 success=no \
             exit=-13 a0=ffffff9c a1=7ffd1c a2=0 a3=0 items=1 ppid=4100 pid=4242 auid=1000 \
             uid=1000 ses=3 comm=\"cat\" exe=\"/usr/bin/cat\" key=\"sshd_config\"",
            "type=CWD msg=audit(1796519821.243:24287): cwd=\"/home/alice\"",
            "type=PATH msg=audit(1796519821.243:24287): item=0 name=\"/etc/ssh/sshd_config\" \
             inode=1234 dev=fd:01 nametype=NORMAL",
            "type=PROCTITLE msg=audit(1796519821.243:24287): \
             proctitle=636174002F6574632F7373682F737368645F636F6E666967",
            "type=EOE msg=audit(1796519821.243:24287): ",
        ]);

        assert_eq!(
            events,
            [(
                pairs(&[
                    ("SYSCALL.arch", "c000003e"),
                    ("SYSCALL.syscall", "257"),
                    ("SYSCALL.success", "no"),
                    ("SYSCALL.exit", "-13"),
                    ("SYSCALL.items", "1"),
                    ("SYSCALL.auid", "1000"),
                    ("SYSCALL.uid", "1000"),
                    ("SYSCALL.comm", "cat"),
                    ("SYSCALL.exe", "/usr/bin/cat"),
                    ("SYSCALL.key", "sshd_config"),
                    ("CWD.cwd", "/home/alice"),
                    ("PATH.item", "0"),
                    ("PATH.name", "/etc/ssh/sshd_config"),
                    ("PATH.nametype", "NORMAL"),
                    ("PROCTITLE.proctitle", "cat /etc/ssh/sshd_config"),
                ]),
                with_header(
                    "2026-12-06T01:17:01.243Z",
                    "24287",
                    &[
                        ("SYSCALL.a0", "ffffff9c"),
                        ("SYSCALL.a1", "7ffd1c"),
                        ("SYSCALL.a2", "0"),
                        ("SYSCALL.a3", "0"),
                        ("SYSCALL.ppid", "4100"),
                        ("SYSCALL.pid", "4242"),
                        ("SYSCALL.ses", "3"),
                        ("PATH.inode", "1234"),
                        ("PATH.dev", "fd:01"),
                    ]
                ),
            )]
        );
    }

    #[test]
    fn decodes_untrusted_strings() {
        let events = group(&[
            // A name with a space, written in hex, and the arguments of a command
            "type=SYSCALL msg=audit(1796519821.000:1): comm=6D7920636174 exe=\"/usr/bin/cat\" \
             key=(null)",
            "type=EXECVE msg=audit(1796519821.000:1): argc=3 a0=\"cat\" a1=2D6E20 a2[0]=41 \
             a2_len=2",
            "type=PATH msg=audit(1796519821.000:1): name=414",
        ]);

        let (fields, _) = &events[0];
        assert_eq!(
            fields,
            &pairs(&[
                ("SYSCALL.comm", "my cat"),
                ("SYSCALL.exe", "/usr/bin/cat"),
                ("SYSCALL.key", "(null)"),
                ("EXECVE.argc", "3"),
                ("EXECVE.a0", "cat"),
                ("EXECVE.a1", "-n "),
                ("EXECVE.a2[0]", "A"),
                ("EXECVE.a2_len", "2"),
                // Not valid hex, so kept as it is
                ("PATH.name", "414"),
            ])
        );
    }

    #[test]
    fn splits_message_of_user_space_records() {
        let events = group(&[
            "type=USER_AUTH msg=audit(1796519821.000:9): pid=7 uid=0 auid=4294967295 \
             ses=4294967295 msg='op=PAM:authentication grantors=pam_unix acct=\"alice\" \
             exe=\"/usr/sbin/sshd\" hostname=203.0.113.9 addr=203.0.113.9 terminal=ssh \
             res=success'\x1dUID=\"root\" AUID=\"unset\"",
        ]);

        assert_eq!(
            events,
            [(
                pairs(&[
                    ("USER_AUTH.uid", "0"),
                    ("USER_AUTH.auid", "4294967295"),
                    ("USER_AUTH.msg.op", "PAM:authentication"),
                    ("USER_AUTH.msg.grantors", "pam_unix"),
                    ("USER_AUTH.msg.acct", "alice"),
                    ("USER_AUTH.msg.exe", "/usr/sbin/sshd"),
                    ("USER_AUTH.msg.hostname", "203.0.113.9"),
                    ("USER_AUTH.msg.addr", "203.0.113.9"),
                    ("USER_AUTH.msg.terminal", "ssh"),
                    ("USER_AUTH.msg.res", "success"),
                ]),
                with_header(
                    "2026-12-06T01:17:01.000Z",
                    "9",
                    &[
                        ("USER_AUTH.pid", "7"),
                        ("USER_AUTH.ses", "4294967295"),
                        ("USER_AUTH.UID", "root"),
                        ("USER_AUTH.AUID", "unset"),
                    ]
                ),
            )]
        );
    }

    #[test]
    fn joins_words_that_are_not_pairs() {
        let events = group(&[
            "type=AVC msg=audit(1796519821.000:3): avc:  denied  { read } for  pid=7 \
             comm=\"cat\" permissive=0",
        ]);

        let (fields, _) = &events[0];
        assert_eq!(
            fields,
            &pairs(&[
                ("AVC.comm", "cat"),
                ("AVC.permissive", "0"),
                ("AVC.text", "avc: denied { read } for"),
            ])
        );
    }

    #[test]
    fn config_adds_metadata_fields() {
        let events = group_with(
            &["type=SYSCALL msg=audit(1796519821.000:1): syscall=59 tty=pts0"],
            &["SYSCALL.tty"],
        );

        assert_eq!(
            events,
            [(
                pairs(&[("SYSCALL.syscall", "59")]),
                with_header("2026-12-06T01:17:01.000Z", "1", &[("SYSCALL.tty", "pts0")]),
            )]
        );
        let config = Config {
            file_pattern: default_file_pattern(),
            metadata_fields: vec!["tty".to_owned()],
        };
        assert!(Auditd::new(config).is_err());
    }

    #[test]
    fn separates_interleaved_events_in_order_of_first_record() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.243:1): syscall=59",
            "type=USER_LOGIN msg=audit(1796519821.244:2): res=success",
            "type=SYSCALL msg=audit(1796519821.245:3): syscall=2",
            "type=EXECVE msg=audit(1796519821.243:1): argc=1 a0=\"ls\"",
            "type=EOE msg=audit(1796519821.245:3): ",
            "type=EOE msg=audit(1796519821.243:1): ",
        ]);

        let fields: Vec<_> = events.into_iter().map(|(fields, _)| fields).collect();
        assert_eq!(
            fields,
            [
                pairs(&[
                    ("SYSCALL.syscall", "59"),
                    ("EXECVE.argc", "1"),
                    ("EXECVE.a0", "ls")
                ]),
                pairs(&[("USER_LOGIN.res", "success")]),
                pairs(&[("SYSCALL.syscall", "2")]),
            ]
        );
    }

    #[test]
    fn completes_event_without_end_of_event_record_after_delay() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.000:1): syscall=59",
            "type=SYSCALL msg=audit(1796519822.000:2): syscall=2",
            "type=SYSCALL msg=audit(1796519823.001:3): syscall=3",
            "type=EXECVE msg=audit(1796519821.000:1): argc=1",
        ]);

        // The late record of event 1 arrives after event 1 has been returned
        let fields: Vec<_> = events.into_iter().map(|(fields, _)| fields).collect();
        assert_eq!(
            fields,
            [
                pairs(&[("SYSCALL.syscall", "59")]),
                pairs(&[("SYSCALL.syscall", "2")]),
                pairs(&[("SYSCALL.syscall", "3")]),
                pairs(&[("EXECVE.argc", "1")]),
            ]
        );
    }

    #[test]
    fn keeps_nodes_apart() {
        let events = group(&[
            "node=web1 type=SYSCALL msg=audit(1796519821.000:5): syscall=59",
            "node=web2 type=SYSCALL msg=audit(1796519821.000:5): syscall=2",
            "node=web1 type=EOE msg=audit(1796519821.000:5): ",
            "node=web2 type=EOE msg=audit(1796519821.000:5): ",
        ]);

        let nodes: Vec<_> = events
            .iter()
            .map(|(fields, metadata)| (fields[0].1.as_str(), metadata[2].clone()))
            .collect();
        assert_eq!(
            nodes,
            [
                ("59", ("node".to_owned(), "web1".to_owned())),
                ("2", ("node".to_owned(), "web2".to_owned())),
            ]
        );
    }

    #[test]
    fn passes_through_lines_that_are_not_records() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.000:1): syscall=59",
            "garbage",
            "type=SYSCALL msg=audit(bad): syscall=1",
            "type=EOE msg=audit(1796519821.000:1): ",
        ]);

        let line = |text: &str| (pairs(&[("line", text)]), pairs(&[("path", "audit.log")]));
        assert_eq!(events.len(), 3);
        assert_eq!(events[1], line("garbage"));
        assert_eq!(events[2], line("type=SYSCALL msg=audit(bad): syscall=1"));
    }

    #[test]
    fn stops_at_read_error() {
        let path: Rc<str> = "audit.log".into();
        let lines = vec![
            Ok(Line {
                path,
                text: "type=SYSCALL msg=audit(1796519821.000:1): syscall=59".to_owned(),
            }),
            Err(anyhow::anyhow!("disk on fire")),
        ];
        let metadata_fields = HashSet::new();

        let mut events = AuditEvents::new(lines.into_iter(), &metadata_fields);

        assert!(events.next().unwrap().is_err());
        assert!(events.next().is_none());
    }

    #[test]
    fn continues_after_position() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("audit.log");
        let config = Config {
            file_pattern: path.to_str().unwrap().to_owned(),
            metadata_fields: Vec::new(),
        };
        let source = Auditd::new(config).unwrap();
        let first = "type=USER_AUTH msg=audit(1796519821.000:1): pid=7 uid=0 msg='op=PAM:authentication acct=\"root\"'\n";
        let second = "type=USER_END msg=audit(1796519822.000:2): pid=8 uid=0 msg='op=PAM:session_close acct=\"root\"'\n";

        std::fs::write(&path, first).unwrap();
        let mut events = source.events(None).unwrap();
        assert_eq!(events.by_ref().count(), 1);
        let position = events.reached().unwrap();
        assert!(source.check_position(&position).is_ok());

        std::fs::write(&path, format!("{first}{second}")).unwrap();
        let mut events = source.events(Some(&position)).unwrap();
        let event = events.next().unwrap().unwrap();
        assert!(
            event
                .metadata
                .contains(&(Cow::Borrowed("serial"), "2".to_owned())),
            "{event:?}"
        );
        assert!(events.next().is_none());
    }
}
