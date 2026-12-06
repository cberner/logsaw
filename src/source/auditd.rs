use std::collections::VecDeque;

use anyhow::Result;
use serde::Deserialize;

use super::logfile::{Line, LogFiles};
use super::time::format_time;
use super::{Event, Events, Source};

/// Once a record is this much newer than an incomplete event, the event is taken to be complete.
/// auparse uses the same timeout for events whose end-of-event record is missing.
const COMPLETION_DELAY_MS: u64 = 2000;

/// Bound on the events that are held while waiting for their remaining records.
const MAX_PENDING: usize = 10_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Glob that matches the audit log along with its rotated copies.
    #[serde(default = "default_file_pattern")]
    file_pattern: String,
}

fn default_file_pattern() -> String {
    "/var/log/audit/audit.log*".to_owned()
}

/// The log files of the Linux audit daemon.
///
/// The records that make up one audit event, such as the SYSCALL, CWD, PATH and PROCTITLE
/// records of a system call, become one event:
/// `<time> <serial>[ node=<node>]: type=<type> <fields> | type=<type> <fields> ...`. The kernel
/// writes untrusted values that contain a space or a quote in hex, so they cannot forge the
/// separators. Lines that are not audit records are passed through as events of their own.
pub struct Auditd {
    files: LogFiles,
}

impl Auditd {
    pub fn new(config: Config) -> Result<Self> {
        Ok(Self {
            files: LogFiles::new(config.file_pattern)?,
        })
    }
}

impl Source for Auditd {
    fn events(&self) -> Result<Events<'_>> {
        Ok(Box::new(AuditEvents::new(self.files.lines()?)))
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
    serial: u64,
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
        serial: serial.parse().ok()?,
        fields: fields.trim_start(),
    })
}

struct PendingEvent {
    /// The node and id of the event, or `None` for a line that is not an audit record.
    key: Option<(Option<String>, String)>,
    time_ms: u64,
    header: String,
    records: Vec<String>,
    complete: bool,
}

impl PendingEvent {
    fn into_event(self) -> Event {
        let message = if self.key.is_some() {
            format!("{}: {}", self.header, self.records.join(" | "))
        } else {
            self.records.concat()
        };
        Event { message }
    }
}

/// Groups the records of the audit log into events. Records of different events can interleave,
/// so events are held until they are complete, and are returned in the order of their first
/// record.
struct AuditEvents<I> {
    lines: I,
    pending: VecDeque<PendingEvent>,
    newest_ms: u64,
    finished: bool,
}

impl<I: Iterator<Item = Result<Line>>> AuditEvents<I> {
    fn new(lines: I) -> Self {
        Self {
            lines,
            pending: VecDeque::new(),
            newest_ms: 0,
            finished: false,
        }
    }

    fn add(&mut self, line: &str) {
        let Some(record) = parse_record(line) else {
            self.pending.push_back(PendingEvent {
                key: None,
                time_ms: 0,
                header: String::new(),
                records: vec![line.to_owned()],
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
        // Enriched logs append interpreted fields after a group separator
        let fields = record.fields.replace('\x1d', " ");
        let text = if fields.is_empty() {
            format!("type={}", record.record_type)
        } else {
            format!("type={} {fields}", record.record_type)
        };
        match index {
            Some(index) => self.pending[index].records.push(text),
            None => {
                let mut header = format!(
                    "{} {}",
                    format_time(record.seconds, Some(record.millis)),
                    record.serial
                );
                if let Some(node) = record.node {
                    header.push_str(&format!(" node={node}"));
                }
                self.pending.push_back(PendingEvent {
                    key: Some(key),
                    time_ms,
                    header,
                    records: vec![text],
                    complete: false,
                });
            }
        }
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

impl<I: Iterator<Item = Result<Line>>> Iterator for AuditEvents<I> {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.front_is_ready() {
                return self.pending.pop_front().map(|event| Ok(event.into_event()));
            }
            if self.finished {
                return None;
            }
            match self.lines.next() {
                Some(Ok(line)) => self.add(&line.text),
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

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    fn group(lines: &[&str]) -> Vec<String> {
        let path: Rc<str> = "audit.log".into();
        let lines = lines.iter().map(|text| {
            Ok(Line {
                path: Rc::clone(&path),
                text: (*text).to_owned(),
            })
        });
        AuditEvents::new(lines)
            .map(|event| event.unwrap().message)
            .collect()
    }

    #[test]
    fn groups_records_of_an_event() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.243:24287): arch=c000003e syscall=257 success=no \
             exit=-13 auid=1000 uid=1000 comm=\"cat\" exe=\"/usr/bin/cat\" key=\"sshd_config\"",
            "type=CWD msg=audit(1796519821.243:24287):  cwd=\"/home/alice\"",
            "type=PATH msg=audit(1796519821.243:24287): item=0 name=\"/etc/ssh/sshd_config\"",
            "type=PROCTITLE msg=audit(1796519821.243:24287): proctitle=636174",
            "type=EOE msg=audit(1796519821.243:24287): ",
        ]);

        assert_eq!(
            events,
            [
                "2026-12-06T01:17:01.243Z 24287: type=SYSCALL arch=c000003e syscall=257 success=no \
              exit=-13 auid=1000 uid=1000 comm=\"cat\" exe=\"/usr/bin/cat\" key=\"sshd_config\" | \
              type=CWD cwd=\"/home/alice\" | type=PATH item=0 name=\"/etc/ssh/sshd_config\" | \
              type=PROCTITLE proctitle=636174"
            ]
        );
    }

    #[test]
    fn separates_interleaved_events_in_order_of_first_record() {
        let events = group(&[
            "type=SYSCALL msg=audit(1796519821.243:1): syscall=59",
            "type=USER_LOGIN msg=audit(1796519821.244:2): pid=7 res=success",
            "type=SYSCALL msg=audit(1796519821.245:3): syscall=2",
            "type=EXECVE msg=audit(1796519821.243:1): argc=1 a0=\"ls\"",
            "type=EOE msg=audit(1796519821.245:3): ",
            "type=EOE msg=audit(1796519821.243:1): ",
        ]);

        assert_eq!(
            events,
            [
                "2026-12-06T01:17:01.243Z 1: type=SYSCALL syscall=59 | type=EXECVE argc=1 a0=\"ls\"",
                "2026-12-06T01:17:01.244Z 2: type=USER_LOGIN pid=7 res=success",
                "2026-12-06T01:17:01.245Z 3: type=SYSCALL syscall=2",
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
        assert_eq!(
            events,
            [
                "2026-12-06T01:17:01.000Z 1: type=SYSCALL syscall=59",
                "2026-12-06T01:17:02.000Z 2: type=SYSCALL syscall=2",
                "2026-12-06T01:17:03.001Z 3: type=SYSCALL syscall=3",
                "2026-12-06T01:17:01.000Z 1: type=EXECVE argc=1",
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

        assert_eq!(
            events,
            [
                "2026-12-06T01:17:01.000Z 5 node=web1: type=SYSCALL syscall=59",
                "2026-12-06T01:17:01.000Z 5 node=web2: type=SYSCALL syscall=2",
            ]
        );
    }

    #[test]
    fn replaces_group_separator_of_enriched_logs() {
        let events = group(&[
            "type=USER_AUTH msg=audit(1796519821.000:9): pid=7 uid=0 res=success\x1dUID=\"root\"",
        ]);

        assert_eq!(
            events,
            ["2026-12-06T01:17:01.000Z 9: type=USER_AUTH pid=7 uid=0 res=success UID=\"root\""]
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

        assert_eq!(
            events,
            [
                "2026-12-06T01:17:01.000Z 1: type=SYSCALL syscall=59",
                "garbage",
                "type=SYSCALL msg=audit(bad): syscall=1",
            ]
        );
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

        let mut events = AuditEvents::new(lines.into_iter());

        assert!(events.next().unwrap().is_err());
        assert!(events.next().is_none());
    }
}
