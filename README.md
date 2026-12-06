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
match = ['sshd\[\d+\]: Accepted publickey for (?P<user>\w+) from 10\.']
```

* The name of a source is the name of its file, without the `.toml` extension.
* A `logfile` source produces one event per line, prefixed with the path of its file:
  `/var/log/auth.log.1: Dec  6 01:17:01 host CRON[4242]: ...`. Matching files are read least
  recently modified first, and files ending in `.gz` are decompressed.
* An event is expected if any regex in the `match` list of any filter of its source matches it.
  Regexes are not anchored, and are matched against the whole event, including any prefix.

A `journalctl` source reads the systemd journal with `journalctl`. Its `[config]` is optional:

```toml
# sources/ssh.toml

source_type = "journalctl"

[config]
# Optional: read the journal files in this directory instead of the journal of this machine
directory = "/var/log/journal"
# Optional: journalctl matches that limit the entries that are read. "+" separates alternatives
matches = ["_SYSTEMD_UNIT=ssh.service"]
```

Each journal entry is one event, formatted as
`<time> <_SYSTEMD_UNIT> <_UID> <SYSLOG_IDENTIFIER>[<_PID>]: <MESSAGE>`, with the time in UTC and
`-` for a missing field:

```text
2026-12-06T01:17:01Z ssh.service 0 sshd[4242]: Accepted publickey for alice from 10.0.0.1 port 51822
```

Any process can log with any identifier and message, but journald sets the time, the unit and the
uid itself, and those never contain a space. A filter that anchors them, such as
`'^\S+ ssh\.service 0 sshd\[\d+\]: Accepted publickey '`, cannot be matched by an entry that
another unit or user forged. logsaw needs permission to read the whole journal, for example
through membership of the `systemd-journal` or `adm` group. Otherwise `journalctl` only shows the
entries of your own user, and says so on the console.

An `auditd` source reads the log files of the Linux audit daemon. Its `[config]` is optional:

```toml
# sources/audit.toml

source_type = "auditd"

[config]
# Optional, this is the default
file_pattern = "/var/log/audit/audit.log*"
```

The audit log describes one event, such as a system call, with several records that share an id.
logsaw joins them into one event: the time in UTC, the serial number of the event, and then each
record with its fields, separated by ` | `. The end-of-event records are left out.

```text
2026-12-06T01:17:01.243Z 24287: type=SYSCALL syscall=59 uid=0 exe="/usr/bin/cat" key="exec" | type=EXECVE argc=2 a0="cat" a1="/etc/shadow" | type=CWD cwd="/root"
```

The kernel writes untrusted values, such as names, paths and command lines, in hex when they
contain a space, a quote or a control character, so they cannot contain ` | ` or imitate another
field or record. Hex values, such as most `proctitle` fields, are not decoded. Records of remote nodes keep their node,
as in `2026-12-06T01:17:01.243Z 24287 node=web1: ...`. auditd only lets root read its logs by
default. To run logsaw as another user, set `log_group` in `/etc/audit/auditd.conf` to a group of
that user.

## License

Licensed under either of

* [Apache License, Version 2.0](LICENSE-APACHE)
* [MIT License](LICENSE-MIT)

at your option.
