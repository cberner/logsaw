# logsaw

Log analysis tool designed to be used by an AI security agent. The design is described in
[docs/design.md](docs/design.md).

## Usage

`logsaw init` turns the current directory, which must be empty apart from hidden files, into a
logsaw directory. It creates `sources/`, `expected/`, `hosts/`, `reports/` and `output/`, along
with the helpers that run the Codex CLI as the AI security analyst:

* `justfile`: `just run_with_codex` checks that the sandbox of Codex works
  (`codex sandbox -- true`), and then has Codex run `logsaw run`, triage the output, and refine
  the filters in `expected/`, running logsaw again until only one-offs and alerts remain.
* `codex_instructions.md`: the instructions that Codex is given.

If the directory is a git repository, `init` also adds `output/` to its `.gitignore`.

If the Codex CLI is on the `PATH` and `init` runs in a terminal, it finally offers to have Codex
propose log sources. Codex looks for the logs on the host that `sources/` does not cover yet, and
writes a source file for each into a temporary directory. `init` then shows each valid proposal
and asks whether to add it to `sources/`. Codex runs with the same sandbox flags as
`run_with_codex`, except that the temporary directory is the only directory that it can write to.
Its output goes to a log file in the temporary directory rather than to the terminal, and the
directory is kept if Codex fails.

`logsaw init --force` also runs in a directory that is not empty. Use it to update the helpers in
an existing logsaw directory: it overwrites `justfile` and `codex_instructions.md`, creates any
directory that is missing, and keeps every other file.

Codex runs in its own sandbox, configured by the flags in the `justfile`: the commands that it
runs, `logsaw run` included, have no network access, and can only write to `expected/`,
`reports/` and `output/`. They can still read every file that your user can read. Web search and
ChatGPT apps are turned off, and your own Codex configuration is ignored, apart from your login.
To choose a model, add `--model` to the `justfile`. `logsaw` has to be on the `PATH` that Codex
runs commands with.

The helpers need `just`, the Codex CLI, and either a Codex login (`codex login`) or
`CODEX_API_KEY`. Review what Codex changed in `expected/` before you commit it: a filter that is
too broad hides future events.

`logsaw run` reads the configuration in the current directory and writes its output to
`output/output.txt`, replacing the output of the previous run. The output is every log event that
no expected filter matches, followed by a summary: the number of events read from each source,
the number matched by each filter, and the most common values of each named capture group. Log
content is untrusted, so none of it is printed to the console. The console only shows the number
of unexpected events and the path of the output file.

`logsaw help` lists the commands, and `logsaw help <topic>` prints the guide to the format of
filters (`filters`), of the output (`output`) and of each source type (`sources`), as built into
the installed version of logsaw. The Codex instructions send Codex there, rather than repeating
the formats, and source discovery in `init` includes the guide to the source types in its prompt.

```toml
# sources/auth.toml

source_type = "logfile"

[config]
file_pattern = "/var/log/auth.*"
```

```toml
# expected/sshd-publickey.toml

id = "sshd-publickey"
source = "auth"
reason = "Key based logins from the internal network"

[field]
line = '.* sshd\[\d+\]: Accepted publickey for (?P<user>\w+) from (?P<ip>10\.\S+) port \d+ ssh2'
```

* The name of a source is the name of its file, without the `.toml` extension.
* A source turns each log entry into an event, made of named **fields** and **metadata**. Fields
  are what the entry says. Metadata is where and when it was logged, and varies between otherwise
  identical entries. A name can occur more than once in an event.
* A `logfile` source produces one event per line, with the line as its `line` field and the path
  of the file as its `path` metadata. Matching files are read least recently modified first, and
  files ending in `.gz` are decompressed.
* The `[field]` table of a filter maps field names to regexes, and the `[metadata]` table maps
  metadata names to regexes. Each regex has to match the whole value. Nested tables give dotted
  names: `[field.SYSCALL]` followed by `exe = '...'` matches the field `SYSCALL.exe`.
* An event is expected by a filter if every field of the event has a field matcher, every
  matcher matches every value of its name, and every matcher has at least one value in the
  event. Metadata needs no matcher, but a filter can add one, such as `[metadata]` followed by
  `path = '/var/log/auth\.log'`. An event that no filter expects is unexpected, including an
  event with a field that a filter did not foresee.
* In the output, each unexpected event is a line `event` followed by its values, one per line,
  with metadata marked `[metadata]`. For each filter, the summary also counts the near misses:
  unexpected events that the filter would have expected, if it had matchers for all of their
  fields.

### journalctl sources

A `journalctl` source reads the systemd journal with `journalctl`. Its `[config]` is optional:

```toml
# sources/ssh.toml

source_type = "journalctl"

[config]
# Optional: read the journal files in this directory instead of the journal of this machine
directory = "/var/log/journal"
# Optional: journalctl matches that limit the entries that are read. "+" separates alternatives
matches = ["_SYSTEMD_UNIT=ssh.service"]
# Optional: more journal fields to treat as metadata
metadata_fields = ["_AUDIT_SESSION"]
```

Each journal entry is one event, with the journal's own field names, such as `MESSAGE`, `_UID`
and `_SYSTEMD_UNIT`. A field that an entry has more than once gives one value per occurrence, and
values that are not valid UTF-8 are decoded lossily. These fields are metadata, and every other
field has to be matched:

* journald's bookkeeping: `__CURSOR`, `__REALTIME_TIMESTAMP`, `__MONOTONIC_TIMESTAMP`,
  `__SEQNUM`, `__SEQNUM_ID`, `_BOOT_ID`, `_MACHINE_ID`, `_HOSTNAME`,
  `_SOURCE_REALTIME_TIMESTAMP`, `_SOURCE_MONOTONIC_TIMESTAMP` and `_SOURCE_BOOTTIME_TIMESTAMP`.
* Ids and source locations that differ between otherwise identical entries: `_PID`,
  `_STREAM_ID`, `_SYSTEMD_INVOCATION_ID`, `INVOCATION_ID`, `CODE_FILE`, `CODE_LINE`, `CODE_FUNC`,
  `SYSLOG_PID`, `SYSLOG_TIMESTAMP` and `TID`.
* The names in `metadata_fields`. Filters then no longer have to match these fields, so only
  list fields that no filter needs to check.

```toml
# expected/sshd-publickey.toml

id = "sshd-publickey"
source = "ssh"
reason = "Key based logins from the internal network"

[field]
MESSAGE = 'Accepted publickey for (?P<user>\w+) from (?P<ip>10\.\S+) port \d+ ssh2(: .*)?'
SYSLOG_IDENTIFIER = 'sshd'
_SYSTEMD_UNIT = 'ssh\.service'
_UID = '0'
# ...and a matcher for each of the other fields of the event, such as _EXE and _TRANSPORT
```

Any process can log any field whose name does not start with `_`, such as `MESSAGE` and
`SYSLOG_IDENTIFIER`. journald sets the fields that start with `_`, such as `_UID`, `_EXE` and
`_SYSTEMD_UNIT`, itself, so a filter that matches them narrowly cannot be matched by an entry
that another program or user forged. Metadata fields that a process chooses, such as
`CODE_FILE`, can hold anything, even in an expected event.

logsaw needs permission to read the whole journal, for example through membership of the
`systemd-journal` or `adm` group. Otherwise `journalctl` only shows the entries of your own user,
and says so on the console.

### auditd sources

An `auditd` source reads the log files of the Linux audit daemon, by default
`/var/log/audit/audit.log*`, so `source_type = "auditd"` alone is a complete source. The records
of one audit event, such as the SYSCALL, EXECVE, CWD, PATH and PROCTITLE records of a system call,
become one event, in which the value of `key` in a record of type `TYPE` is named `TYPE.key`:

```toml
# expected/cron-exec.toml

id = "cron-exec"
source = "audit"
reason = "cron starting its jobs"

[field.SYSCALL]
syscall = '59'
uid = '0'
exe = '/usr/sbin/cron'
key = 'exec'
# ...and a matcher for each of the other fields of the event, such as SYSCALL.success
```

Untrusted strings that the kernel writes in hex, such as names and command lines, are decoded.
Ids such as `pid` and `ses`, the raw argument registers `a0` to `a3` of SYSCALL records, and the
time and serial number of the event are metadata, and `metadata_fields` can add more.
`logsaw help sources` describes the details. auditd only lets root read its logs by default. To
run logsaw as another user, set `log_group` in `/etc/audit/auditd.conf` to a group of that user.

## License

Licensed under either of

* [Apache License, Version 2.0](LICENSE-APACHE)
* [MIT License](LICENSE-MIT)

at your option.
