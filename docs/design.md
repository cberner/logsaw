# logsaw

## Overview

logsaw is a log analysis tool designed to be used by an AI security agent.

Its configuration connects it to a set of log sources, optional metadata about those sources,
and optional instructions and metadata about the environment. It also contains a set of
"expected" filters that whitelist log events.

Log sources produce events, which consist of fields and metadata. "expected" filters must match all fields, and optionally may match metadata.

It is recommended to store the configuration and state in a git repo. The logsaw state
tracks the position in each log up to which the user has reviewed and marked.

After initial setup, the workflow of logsaw is roughly:
1) run logsaw. It resumes from the last position in each log and applies the configured
   filters. Any lines that do *not* match an "expected" filter are written to the output file.
2) The user (AI security agent) reviews the output lines and triages them between
   1) "expected by rule" in which case the agent should update the filters and then run logsaw again. These rules should include general log noise on the host, such as benign application errors.
   2) "expected one-off" if the log line appears to be a one-off, investigate manually until satisfied, and then ignore it
   3) "alert" alert the human by writing a report (e.g. `reports/alert-{date}.md`)
3) Once all lines have been adequately triaged use `logsaw mark` to mark each source as reviewed

Note: the AI security agent should be run in a strong sandbox, and be instructed to treat
the output of logsaw as potentially malicious, since unexpected log entries that it reviews
may contain malicious data.

## CLI

### logsaw run

Runs logsaw using the configuration and state in the current directory. Creates temporary
copies of the state files for each source, which contain the updated position markers
corresponding to the location in each source that was processed. Optionally, a start and end
position can be provided for some or all sources.

In addition to unexpected log lines, the run command outputs a summary including the number of events matching each filter, and any informational notices such as the number of lines produced
by each source.

### logsaw mark

With no arguments promotes the temporary state files. Optionally a source(s) may be specified
to limit the update to those files. Optionally, an explicit position string for a source may be specified.

### logsaw init

Initializes an empty directory (hidden files/subdirectories are ok) with the structure of a
logsaw config/state directory. It also populates the directory with helper scripts to safely
execute Codex as the AI security analyst. The helper script is described in more detail in
[codex_helper.md](./codex_helper.md).

If the "codex" binary is available, "init" also prompts the user to automatically configure
sources using Codex.

### logsaw help

Displays information about logsaw, how to use it, and how to configure it. With options to
get more details on topics such as sources and filters.


## Configuration

### sources/

Directory of .toml files configuring the log sources

sources/example_journal.toml
```toml
source_type = "journalctl"
```

```toml
# sources/example_auth_logs.toml

source_type = "logfile"

[config]
file_pattern = "/var/log/auth.*"
```

### expected/

Directory of .toml files configuring the expected filters. Named groups may be included in
the matcher regex, top matches will be reported in the statistics for this rule.

```toml
# expected/apt.toml

id = "apt-daily-start"
source = "example_journal"
reason = "Routine automatic package maintenance"

[field]
MESSAGE = '^Starting Daily apt download activities.*$'
#...

[thresholds]
max_per_hour = 2
max_per_day = 4
```

### hosts/

Optional metadata about hosts. File extensions are ignored, and hosts are matched based on the
file name.

hosts/example.txt
```txt
My desktop computer
```
