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
metadata_fields = ["_AUDIT_SESSION"]
```

* Reads the systemd journal with `journalctl`. logsaw needs permission to read the whole journal,
  for example through membership of the `systemd-journal` or `adm` group.
* Each journal entry is one event, with the journal's own field names, such as `MESSAGE`,
  `SYSLOG_IDENTIFIER`, `_UID` and `_SYSTEMD_UNIT`. A field that an entry has more than once gives
  one value per occurrence. Values that are not valid UTF-8 are decoded lossily.
* These fields are metadata, and every other field is a field:
  * journald's bookkeeping: `__CURSOR`, `__REALTIME_TIMESTAMP`, `__MONOTONIC_TIMESTAMP`,
    `__SEQNUM`, `__SEQNUM_ID`, `_BOOT_ID`, `_MACHINE_ID`, `_HOSTNAME`,
    `_SOURCE_REALTIME_TIMESTAMP`, `_SOURCE_MONOTONIC_TIMESTAMP` and `_SOURCE_BOOTTIME_TIMESTAMP`.
  * ids and source locations: `_PID`, `_STREAM_ID`, `_SYSTEMD_INVOCATION_ID`, `INVOCATION_ID`,
    `CODE_FILE`, `CODE_LINE`, `CODE_FUNC`, `SYSLOG_PID`, `SYSLOG_TIMESTAMP` and `TID`.
  * the names in `metadata_fields`.
* Any process can log any field whose name does not start with `_`, such as `MESSAGE` and
  `SYSLOG_IDENTIFIER`. journald sets the fields that start with `_`, such as `_UID`, `_EXE` and
  `_SYSTEMD_UNIT`, itself, so a filter that matches them narrowly cannot be matched by an entry
  that another program or user forged. Metadata that a process chooses, such as `CODE_FILE`, can
  hold anything, even in an expected event.
