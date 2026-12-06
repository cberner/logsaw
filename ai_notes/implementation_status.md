# Implementation status

Notes on how far the implementation of `docs/design.md` has got. Update this as features land.

## Implemented

* `logsaw run`, without state: every run reads each source from the beginning. Output goes to
  `output/output.txt`; the console only gets `run::Status`, which must never carry log content.
* `logsaw init`: creates the directory layout and the Codex helpers, which are the templates in
  `src/init/templates/`. If the directory has a `.git` entry, it adds `/output/` to
  `.gitignore`. A directory further down in a repository is not detected. `--force` skips the
  emptiness check and overwrites the helpers, to update an existing directory. Directories that
  were initialized before the output moved keep a stale `/output.txt` line in `.gitignore`.
* `sources/*.toml` with `source_type = "logfile"`, `"journalctl"` or `"auditd"`. `[config]` is
  optional, and `src/source/mod.rs` converts it per source type, because serde's adjacent
  tagging requires it.
* `journalctl` runs `journalctl --output=json --all` and formats each entry as one line, trusted
  fields first (see the doc comment of `Journalctl`). Without positions it reads the whole
  journal on every run. Positions should use journal cursors (`--after-cursor`). It works in the
  Codex sandbox, since journalctl reads the journal files directly.
* `auditd` reads the audit log files with `LogFiles` and groups records by `msg=audit(...)` id
  (and node). An event is complete at its EOE record, or once a record 2 s newer arrives (the
  same timeout as auparse), or at the end of the input. Events are returned in order of their
  first record. Hex encoded values, such as `proctitle`, are not decoded: decoding would put
  attacker chosen spaces into the line and weaken the field boundaries that filters rely on.
* `expected/*.toml` with `id`, `source`, `reason` and `match`.

## Not implemented yet

* State files, positions and `logsaw mark`. `Source::events` will need to accept a start/end
  position and report the position that it reached.
* `[thresholds]` on filters. They are parsed, but loading a filter that sets a limit fails, so
  that limits are never silently ignored. They need a timestamp on `Event`, which no source
  provides yet.
* `hosts/`.

## Layout

* `src/source/`: the `Source` trait and `Event`. Each source type is a module, plus a variant of
  `SourceConfig` (which maps `source_type` and `[config]` onto the module's config struct).
* `src/filter.rs`: one expected filter. `src/config.rs`: loads and cross-checks a config directory.
* `src/run.rs`: the `run` command and its report.
* `src/init/`: the `init` command and its templates.

## Codex helpers (`src/init/templates/`)

* The sandbox is Codex's own (bubblewrap on Linux), configured by the `codex exec` flags in the
  generated justfile. An earlier version ran Codex in a podman container behind an allowlisting
  proxy; the human replaced that design in `docs/codex_helper.md`.
* Why each flag is there, from reading the Codex source at commit `edb73c8` (December 2026):
  * `--sandbox workspace-write` always makes the working directory writable, so Codex is started
    in `reports/` and `expected/` is added with `--add-dir`. `--sandbox` takes precedence over
    any `default_permissions` profile.
  * `-c` overrides are deprecated in Codex, but the keys used here are in its frozen list of
    accepted keys (`utils/cli/src/legacy_fields.rs`). Named permission profiles could express
    the policy without changing directory, but their syntax is newer and still changing.
  * `--ignore-user-config` drops the user's MCP servers, which run outside the sandbox, and
    `--ignore-rules` drops execpolicy `allow` rules, which exempt commands from the sandbox.
  * `web_search=disabled` and `features.apps=false`: both are on by default (apps only with a
    ChatGPT login) and are executed by Codex itself, outside the sandbox.
  * `project_doc_max_bytes=0`: otherwise an `AGENTS.md` written into `reports/` by one run
    would be loaded as instructions by the next.
  * `approval_policy=never`: `codex exec` rejects every approval request anyway. This tells the
    model that it cannot ask to leave the sandbox.
* Codex has no flag to refuse to start when its sandbox is broken. It only warns, and then each
  sandboxed command fails instead of running unsandboxed. Hence the `codex sandbox -- true`
  pre-check. That command defaults to a read-only policy, unless the user's config selects a
  permission profile with `default_permissions`.
* Not covered by the sandbox: reads (Codex can read everything that the user can), and the
  environment variables that its commands inherit.
* Verification so far: the justfile was run with `just`, the real `logsaw` and a stub `codex`,
  which checks the arguments, working directory and stdin that Codex gets. The Codex source was
  re-read at commit `4a7cc49` (December 2026) for the `output/` change. Nothing has been run
  with the real Codex CLI, so treat its flags as unverified until someone does.
* `init` does not create a state directory, because the design does not define the state layout
  yet.
* Codex runs `logsaw run` itself, inside the sandbox, and iterates on the filters. That is why the
  output lives in its own `output/` directory, which the justfile adds with `--add-dir`.
  Alternatives that were rejected:
  * An execpolicy `allow` rule (`prefix_rule` in `.codex/rules/` or `~/.codex/rules/`). Such a
    rule runs the command outside the sandbox, and `--ignore-rules` drops the rules of both the
    user and project layers, which is the only place that a rule could be put
    (`core/src/exec_policy.rs`, `policy_files`). `--ignore-user-config` alone still loads
    `~/.codex/rules`, because the user layer keeps its folder.
  * A writable root that is a single file (`output.txt`). Codex adds read-only carve-outs such as
    `.codex` under each writable root, which assumes a directory.

## Decisions the design doc does not cover

* The design doc's example filter for a journal source matches `^Starting Daily apt ...`, as if
  the event were the bare `MESSAGE`. The code puts the time, unit, uid and identifier in front of
  it, so that filters can tell which unit and user logged an entry. Flagged to the human.

* The `expected/` section of the design doc labels its example `filters/apt.toml`. The code
  reads `expected/`.
* One filter per file. An event is expected if any `match` regex of any filter of its source
  matches. Regexes are unanchored, and are matched against the whole event text.
* `logfile` reads matching files in order of modification time and decompresses `.gz` files.
  Each event is `<path>: <line>`, with the path as the glob produced it, so that triage can tell
  which file a line came from. `LogFiles` in `logfile.rs` does the reading, for reuse by other
  file based sources.
* The design doc does not name the output file. The code writes `output/output.txt` in the
  configuration directory and overwrites it on every run.
* Control characters in log content are escaped in the output file, since the content is
  untrusted and the file may be viewed in a terminal.
