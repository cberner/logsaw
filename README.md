# logsaw

Log analysis tool designed to be used by an AI security agent. The design is described in
[docs/design.md](docs/design.md).

## Usage

`logsaw init` turns the current directory, which must be empty apart from hidden files, into a
logsaw directory. It creates `sources/`, `expected/`, `hosts/`, `reports/`, `output/` and
`state/`, along with the helpers that run the Codex CLI as the AI security analyst:

* `justfile`: `just run_with_codex` checks that the sandbox of Codex works
  (`codex sandbox -- true`), and then has Codex run `logsaw run`, triage the output, and refine
  the filters in `expected/`, running logsaw again until it has reviewed the remaining events.
  Once it has read every event of the output, it marks them as reviewed with `logsaw mark`.
  Since Codex tends to stop early on a large output, it is started again for more rounds, until
  no unexpected events are left, a round no longer reduces their number, 200 filters have been
  added, or 10 rounds have run. `just run_with_codex 5 20` sets the limits to 5 rounds and 20
  filters. A backlog that is too large for Codex to read, such as the history of a new host, is
  different: Codex only writes the filters from it, and its report says whether they are done.
  Run `just run_with_codex` until they are, and then accept the backlog with `just mark`, which
  runs `logsaw mark` by hand. The last lines of a run say whether Codex reported an alert: in
  bold red, with the terminal bell, if a report that it wrote in this run begins with the line
  `# ALERT`. A report without a finding begins with `# No alert`. A run without a report, or
  with one that begins with neither line, ends with a warning. Set `NO_COLOR` for no colors.
* `codex_instructions.md`: the instructions that Codex is given. They are short on purpose: they
  give Codex the goal and leave the method to it, including how broad a filter is. The filters
  are meant to expect everything benign, so that Codex can read every remaining event itself.
  They are done when a new day of logs, even a busy one, leaves only events that Codex has to
  read to tell whether they are a security issue, and at most about a million tokens of them.
  Codex writes a report to `reports/alert-YYYY-MM-DD.md` that only holds the important
  security findings, such as leaked credentials or a new listening service, what it did not
  review, and whether the filters are done. Noise, such as benign application errors, is
  filtered or left without being reported.
  Codex keeps its own notes in `reports/ai_notes/`, and decides on its own what is normal for a
  host. Notes in `hosts/` are optional context for it.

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
runs, `logsaw run` and `logsaw mark` included, have no network access, and can only write to
`expected/`, `reports/`, `output/` and `state/`. They can still read every file that your user
can read. Web search and
ChatGPT apps are turned off, and your own Codex configuration is ignored, apart from your login.
Codex runs GPT-6.3 Astra with high reasoning effort. To choose another model or reasoning effort,
change `--model` and `model_reasoning_effort` in the `justfile`. `logsaw` has to be on the `PATH`
that Codex runs commands with.

The helpers need `just`, the Codex CLI, and either a Codex login (`codex login`) or
`CODEX_API_KEY`. Review what Codex changed in `expected/` before you commit it: a filter that is
too broad hides future events.

`logsaw run` reads the configuration in the current directory and writes every log event that no
expected filter matches, followed by a summary, to `output/output.txt`. Log content is untrusted,
so none of it is printed to the console, which only shows the number of unexpected events and the
path of the output file. Events are matched against the filters on several threads: half as many
as the host has CPUs, or the number given with `--parallelism`.

`logsaw mark` marks the events that the last run read as reviewed, and later runs start after
them. The position that each source has been reviewed up to is stored in `state/`, which belongs
in the repository along with the configuration. Until something is marked, every run reads the
logs from their beginning. To do that again for a source, delete its file in `state/`.

## Configuration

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

Each file in `sources/` configures a log source, and each file in `expected/` an expected filter.
A source turns each log entry into an event, made of named fields and metadata. A filter has to
match every field of the events that it expects, and may match their metadata. The source types
are `logfile` (text log files), `journalctl` (the systemd journal) and `auditd` (the log of the
Linux audit daemon).

The formats are described by logsaw itself, for the version that is installed:

* `logsaw help filters`: the format of expected filters, and how they match events.
* `logsaw help output`: the format of `output/output.txt`, including the near misses of the
  summary, which show why a filter does not match, and how events are marked as reviewed.
* `logsaw help sources`: the source types, their settings, and the fields and metadata of their
  events, including which fields a program can forge.

The Codex instructions send Codex to the same guide, and source discovery in `init` includes the
guide to the source types in its prompt.

## License

Licensed under either of

* [Apache License, Version 2.0](LICENSE-APACHE)
* [MIT License](LICENSE-MIT)

at your option.
