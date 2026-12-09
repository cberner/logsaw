# Sources

A source is a file in `sources/`. The name of the source is the name of its file, without
`.toml`. `source_type` selects the source type, and the `[config]` table holds its settings. It
can be left out if the source type needs none.

## logfile

```toml
# sources/auth.toml

source_type = "logfile"

[config]
file_pattern = "/var/log/auth.*"
```

* Reads text log files. `file_pattern` is a glob, in the syntax of the Rust `glob` crate, that
  matches the log file along with its rotated copies. Matching files are read least recently
  modified first, and files ending in `.gz` are decompressed.
* Each line is one event, with the line as its `line` field and the path of the file as its
  `path` metadata.
* Its position lists, for each file, the number of bytes that have been read and a checksum of
  them, as `<bytes>:<checksum>`, separated by commas. A file is recognized by its content, so
  rotation may rename, copy or compress it. A run continues each file after what has been read
  of it, and reads a file that it does not recognize, such as a log that was truncated and
  written again, from its beginning.

## journalctl

```toml
# sources/journal.toml

source_type = "journalctl"

[config]
# Optional: read the journal files in this directory instead of the journal of this machine
directory = "/var/log/journal"
# Optional: journalctl matches that limit the entries that are read. "+" separates alternatives
matches = ["_SYSTEMD_UNIT=ssh.service"]
# Optional: more journal fields to treat as metadata
metadata_fields = ["_AUDIT_LOGINUID"]
```

* Reads the systemd journal with `journalctl`. logsaw needs permission to read the whole journal,
  for example through membership of the `systemd-journal` or `adm` group.
* Each journal entry is one event, with the journal's own field names, such as `MESSAGE`,
  `SYSLOG_IDENTIFIER`, `_UID` and `_SYSTEMD_UNIT`. A field that an entry has more than once gives
  one value per occurrence. Values that are not valid UTF-8 are decoded lossily.
* These fields are metadata, and every other field is a field:
  * journald's bookkeeping: `__CURSOR`, `__REALTIME_TIMESTAMP`, `__MONOTONIC_TIMESTAMP`,
    `__SEQNUM`, `__SEQNUM_ID`, `_BOOT_ID`, `_MACHINE_ID`, `_HOSTNAME`,
    `_SOURCE_REALTIME_TIMESTAMP`, `_SOURCE_MONOTONIC_TIMESTAMP`, `_SOURCE_BOOTTIME_TIMESTAMP`,
    `_STREAM_ID` and `_LINE_BREAK`.
  * ids and source locations: `_PID`, `_AUDIT_SESSION`, `_SYSTEMD_SESSION`,
    `_SYSTEMD_INVOCATION_ID`, `INVOCATION_ID`, `USER_INVOCATION_ID`, `JOB_ID`, `CODE_FILE`,
    `CODE_LINE`, `CODE_FUNC`, `SYSLOG_PID`, `SYSLOG_TIMESTAMP` and `TID`.
  * details of the logging process that journald does not always record, and that vary between
    runs of one program: `_CMDLINE`, `_SYSTEMD_CGROUP` and `_SELINUX_CONTEXT` (the security
    label, such as an AppArmor profile).
  * the names in `metadata_fields`.
* Because those details are metadata, one filter covers a message from a program however it was
  started. `_UID`, `_EXE`, `_COMM` and the unit fields still identify the program. Match the
  details where they are what tells programs apart, such as the `_CMDLINE` of a script, whose
  `_EXE` is its interpreter.
* Its position is the cursor of the last entry that has been read, which is the `__CURSOR` of
  that entry. If the entry is gone from the journal, a run continues with the entries that
  followed it.
* Any process can log any field whose name does not start with `_`, such as `MESSAGE` and
  `SYSLOG_IDENTIFIER`. journald sets the fields that start with `_`, such as `_UID`, `_EXE` and
  `_SYSTEMD_UNIT`, itself, so a filter that matches them narrowly cannot be matched by an entry
  that another program or user forged. Metadata that a process chooses, such as `CODE_FILE`, can
  hold anything, even in an expected event.

## auditd

```toml
# sources/audit.toml

source_type = "auditd"

[config]
# Optional, this is the default
file_pattern = "/var/log/audit/audit.log*"
# Optional: more names to treat as metadata
metadata_fields = ["SYSCALL.tty"]
```

* Reads the log files of the Linux audit daemon, like a `logfile` source. auditd only lets root
  read them by default. To run logsaw as another user, set `log_group` in
  `/etc/audit/auditd.conf` to a group of that user.
* The audit log describes one audit event, such as a system call, with several records that
  share an id, such as SYSCALL, EXECVE, CWD, PATH and PROCTITLE records. All the records of an
  event become one event. End-of-event (EOE) records are left out.
* The value of `key` in a record of type `TYPE` is named `TYPE.key`, such as `SYSCALL.exe` or
  `PATH.name`, so `[field.SYSCALL]` followed by `exe = '...'` matches it. An event with several
  records of a type, such as several PATH records, has several values of each of their names,
  and every value has to match.
* The `msg='...'` of the records that user space programs write, such as USER_AUTH and
  USER_LOGIN, is split into its own values, named `TYPE.msg.key`, such as `USER_AUTH.msg.acct`.
* Words of a record that are not `key=value` pairs, such as `avc: denied { read } for` in an AVC
  record, are joined into one `TYPE.text` value (or `TYPE.msg.text`).
* Quotes are removed. The kernel writes untrusted strings, such as names, paths, command names
  and command line arguments, in hex when they contain a space, a quote or a control character.
  Such values are decoded, and the NULs between the arguments of `PROCTITLE.proctitle` become
  spaces.
* Metadata:
  * `time` (in UTC, as `2026-12-06T01:17:01.243Z`) and `serial`, which identify the event,
    `node` for the events of remote nodes, and `path`, the log file of its first record.
  * In every record: `pid`, `ppid`, `ses`, `inode` and `dev`.
  * In SYSCALL records: the raw argument registers `a0` to `a3`, in hex. For most system calls
    they are pointers and carry no meaning, but for some they say what the call did. Match them
    where they do, such as the ids of `setuid` and its kin, the domain and type of `socket`, the
    signal and target of `kill` and `ptrace`, the protection of `mprotect` and `mmap`, the mode of
    `chmod`, and the option of `prctl` and `personality`.
  * The interpretations that auditd adds in its enriched log format, such as `SYSCALL.UID` and
    `SYSCALL.SYSCALL`, which repeat the values of other fields.
  * The names in `metadata_fields`, which are full names such as `SYSCALL.tty`.
* Lines that are not audit records become events of their own, with the line as their `line`
  field and the path of the file as their `path` metadata.
* An event without an end-of-event record ends once a record of an event two seconds newer
  arrives. Records of it that arrive later become a separate event.
* Its position is that of a `logfile` source. Records that are written after a run ended belong
  to the next run, so an event that was being written at that moment is split in two.
