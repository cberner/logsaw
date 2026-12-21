# Implementation status

Notes on how far the implementation of `docs/design.md` has got. Update this as features land.

## Implemented

* `logsaw run`: reads each source from its marked position, or from the beginning. Output goes
  to `output/output.txt`; the console only gets `run::Status`, which must never carry log
  content.
* `logsaw mark` and the state (`src/state.rs`), added in December 2026 so that Codex only has to
  read each event once. See "Decisions the design doc does not cover" for the layout.
  * `Source::events` takes a start position and its `Events` report the position reached. A
    position is a string, and is untrusted, since Codex can write the state: it may only make a
    source skip events, and error messages must not repeat it.
  * `journalctl`: the position is the `__CURSOR` of the last entry, passed as `--after-cursor`.
    Checked against a real journald in the cloud container: after the entry of the cursor was
    rotated out and vacuumed, the run continued with all the entries that were left.
  * `logfile` and `auditd`: the position lists `<bytes>:<checksum>` (64 bit FNV-1a) for what was
    read of each file. Files are recognized by content, not by name, inode or mtime: a file
    continues after the longest known prefix that it starts with, else it is read from its
    beginning. So a wrong match repeats events and cannot skip unread ones, and a file that a
    run missed because of a rotation in mid-run is read by the next run. Checked with the real
    `logrotate` (rename, `delaycompress`, `compress`, `copytruncate`, several rotations between
    runs): every line came out exactly once. Every run reads and checksums the files up to the
    known prefixes, about 1 s for 700 MB. A check of size and mtime could skip that, but it
    would trust the file system instead of the content.
  * Known limits: a line or an audit event that is being written when a run reaches the end of
    the log is split between that run and the next. The halves of an audit event lack fields
    that its filter matches, so they show up as unexpected.
* `logsaw init`: creates the directory layout and the Codex helpers, which are the templates in
  `src/init/templates/`. If the directory has a `.git` entry, it adds `/output/` to
  `.gitignore`. A directory further down in a repository is not detected. `--force` skips the
  emptiness check and overwrites the helpers, to update an existing directory. Directories that
  were initialized before the output moved keep a stale `/output.txt` line in `.gitignore`.
* `init` source discovery (`src/init/discover.rs`): if `codex` is on the `PATH` and stdin is a
  terminal, `init` offers to have Codex propose sources. Codex runs in a private temporary
  directory (its only writable root) with the `run_with_codex` flags minus `--add-dir`, and its
  output goes to a log file there, never to the terminal. Each proposal is validated (name,
  size, printable ASCII only, parses and builds as a source) before it is shown, and is copied to
  `sources/` only if the user accepts it. The design doc says that `init` offers this when
  `codex` is available; the terminal check and the review of each proposal are not in it. The
  `codex exec` flags duplicate those of the justfile template, so keep the two in step.
* `logsaw help [filters|output|sources]` (`src/help/`): the reference for the formats, built into
  the binary so that it matches the installed version. The human asked for it so that the Codex
  instructions can stay short. Keep the topics current when a format changes; the Codex
  instructions and the source discovery prompt (which embeds the `sources` topic) should only
  hold policy, not format details. The README only gives an overview and points to it. clap's own `help`
  subcommand is disabled, and `--help` still prints the usage. Not in the design doc's CLI
  section.
* `sources/*.toml` with `source_type = "logfile"`, `"journalctl"` or `"auditd"`. `[config]` is optional for
  source types that need none (`RawSourceConfig` in `src/source/mod.rs`).
* `journalctl` runs `journalctl --output=json --all` and keeps journald's field names. Repeated
  fields give repeated values, and byte-array values are decoded lossily. Which fields are
  metadata is `METADATA_FIELDS` in `journalctl.rs`: the human chose the wider list (bookkeeping,
  plus pids, invocation ids, `CODE_*`, `SYSLOG_PID`, `SYSLOG_TIMESTAMP` and `TID`), plus a
  per-source `metadata_fields` list, which lives in `sources/` so that Codex cannot loosen it.
  Client-chosen metadata (`CODE_*`, `TID`, `SYSLOG_*`, `INVOCATION_ID`) can carry attacker data
  even in an expected event; the human accepted that for metadata.
* In December 2026 the human agreed to also make the incidental process fields metadata:
  `_CMDLINE`, `_SYSTEMD_CGROUP`, `_SELINUX_CONTEXT`, `_AUDIT_SESSION`, `_SYSTEMD_SESSION`,
  `JOB_ID`, `USER_INVOCATION_ID` and `_LINE_BREAK`. On a real desktop, 100 of the 247 journal
  filters that Codex wrote repeated another filter's message for a variant of the same process
  (82 only because `_SELINUX_CONTEXT` was present or not). `_CAP_EFFECTIVE`, `_AUDIT_LOGINUID`,
  `_COMM`, `_GID` and the unit and slice fields are still fields: they did not cause variants,
  and with `_UID` and `_EXE` they identify the process. Extend the list only with evidence like
  that.
* Tested by hand against a real journal by running `/lib/systemd/systemd-journald` in the cloud
  container and logging with `systemd-cat` and the native socket protocol (repeated and binary
  fields). The CLI tests use a stub `journalctl` script.
* `expected/*.toml` with `id`, `source`, `reason`, and `[field]` and `[metadata]` tables of
  matchers. The human asked for separate tables, so that a filter shows which values are fields.
  Events have fields and metadata (`source::Event`), and the matching rules are in the doc
  comment of `filter::Filter`. Either table may be left out, but not both.
  The human chose these rules (December 2026), to fail closed: every field needs a matcher,
  metadata matchers are optional, regexes match the whole value, every value of a repeated name
  must match, and a matcher for a missing name never matches.
  A `[field]` matcher also applies to metadata of its name, and a `[metadata]` matcher never
  applies to a field. That was added when journal fields became metadata: without it every
  existing filter that matches `_CMDLINE` would have silently stopped matching. The same holds
  for a name that a user adds to `metadata_fields`.
* What counts as metadata is decided per source type. It is meant for values that the logging
  system sets and that vary between otherwise identical entries (paths, timestamps, pids). The
  human decided that values a process chooses may still be metadata where matching them is
  rarely useful, such as the raw syscall argument registers of auditd. The analyst instructions
  then have to say when to match them.
* `auditd` (`auditd.rs`) groups records by node and `msg=audit(...)` id, until EOE, a record 2s
  newer (as auparse does) or end of input, holding at most 10000 events. Names are `TYPE.key`,
  user space `msg='...'` is split into `TYPE.msg.key`, non-pair words become `TYPE.text`. Hex is
  decoded only for keys in `STRING_KEYS` and EXECVE arguments, and only when unquoted and valid
  hex, since the kernel quotes clean strings. Metadata follows the plan the human approved:
  `time`, `serial`, `node`, `path`, `pid`, `ppid`, `ses`, `inode`, `dev`, SYSCALL `a0`-`a3`,
  plus enriched (after 0x1d) values and `metadata_fields`. Known limits: matchers cannot tie
  values of one PATH record together (every value of a name is matched on its own), and long
  EXECVE arguments stay split into `aN[i]` parts. Not tested against a live auditd; the tests use
  hand-written records in the documented format.

## Not implemented yet

* Start and end positions for `logsaw run`, which the design doc lists as optional. A source can
  only be read from its marked position, or from its beginning after deleting its state file.
* `[thresholds]` on filters. They are parsed, but loading a filter that sets a limit fails, so
  that limits are never silently ignored. They need a timestamp on `Event`, which no source
  provides yet. It would most likely be typed metadata.
* `hosts/`.

## Layout

* `src/source/`: the `Source` trait and `Event`. Each source type is a module, plus a variant of
  `SourceConfig` (which maps `source_type` and `[config]` onto the module's config struct).
* `src/filter.rs`: one expected filter. `src/config.rs`: loads and cross-checks a config directory.
* `src/run.rs`: the `run` command and its report. `src/state.rs`: the `mark` command and the
  state files.
* `src/init/`: the `init` command and its templates.
* `src/help/`: the `help` command and its topics, one markdown file each.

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
  * `model_reasoning_effort=high`: the human asked for high reasoning effort for
    `run_with_codex` (December 2026). The key is in the frozen list of `-c` keys. Source
    discovery in `init` does not set it.
  * `--model gpt-6.3-astra`: the human asked for it (December 2026), after a run on their host
    with it went much better than one with Codex's default model. Source discovery uses it too
    (`init::CODEX_MODEL`; a test keeps the justfile template in step). It costs four times as
    much for a token as GPT-6.2 Sol. A pinned ID has to follow OpenAI's retirements, and
    `codex exec` fails, which ends `run_with_codex` with an error, for an account without it.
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
  re-read at commit `4a7cc49` (December 2026) for the `output/` change. The human has since run
  it with the real Codex CLI on a real host, also since `state/` was added with a third `--add-dir`.
* `run_with_codex` runs Codex in rounds, each a new `codex exec` session with the same flags,
  because a single session stopped long before a large output was triaged. It stops when no
  unexpected events are left, when a round does not reduce their number, when
  `max_new_filters` (default 200) filters have been added to `expected/` since the start, or
  after `max_rounds` (default 10).
  The human asked for these stopping conditions (December 2026). Between rounds the justfile
  runs `logsaw run` outside the sandbox and parses the first line of `run::Status`; a failing
  run (such as a filter that does not parse) is treated as an unknown count, so that the next
  round can fix it. Since `output/` is writable from the sandbox, `run` unlinks the output file
  and creates it with `create_new` instead of writing through a link that Codex left there.
  Resuming one session (`codex exec resume`) was not used: its flags have not been checked
  against the Codex source, and new sessions do not run out of context.
* `run_with_codex` ends by saying whether there is an alert; the human asked for red bold
  letters (December 2026). The instructions tell Codex to begin a report with `# ALERT` or
  `# No alert`. The recipe compares the first line of each report that is new or has changed
  since the start, and prints fixed text only: reports are written from untrusted log content.
  Report names are taken from a fixed pattern, and links are skipped. Decisions to keep:
  * It runs in an EXIT trap, so that a later round that fails does not lose an alert.
  * Changed reports are found with `cksum`, not by modification time, which cannot tell a
    quick run from the start.
  * It fails safe: only an exact `# No alert` is shown as no alert. A run without a report and
    a report with another first line end with a warning.
  * The exit status does not change, since `just` would report an alert as a failed recipe.
  * What the reports say at the end counts, also if an earlier round said something else.
  * `tests/cli.rs` runs the recipe with bash and a fake `codex`, so the tests do not need
    `just`. The colors were checked on a pseudo-terminal with `just` 1.59. Not tested: bash
    3.2 (macOS) and the real Codex.
* `codex_instructions.md` is short on purpose (about 460 words). The human asked for that in
  December 2026: Codex runs a strong reasoning model, so the instructions give it the goal, what
  the human counts as a finding (from `docs/codex_helper.md`), the facts that it cannot discover,
  and a few hard constraints. They do not prescribe a method. Do not grow them back into a list
  of rules. History, so that it is not repeated:
  * The first version (100 lines) made Codex alert on everything that it could not explain. The
    three findings that mattered (two leaked credentials and a new listening service) were buried
    in a 1200 line report.
  * The second (190 lines) added a bar for findings and many rules. Every remaining problem came
    from a rule that Codex followed literally: it left 6.5 million events of two noise families
    unfiltered, because a rule said never to filter what it would alert on and an old report had
    flagged them, and it reported standing conditions of the host and repeats as findings.
    Patching each of those with another rule is what made the instructions long.
  * The third (400 words) fixed the report (41 lines, five findings) and the two noise families:
    7.4 million unexpected events became 2.0 million of 8.3 million. It then stalled. The
    sentence "keep it narrow enough that an attacker cannot hide behind it" made every filter
    exact: one message of one process variant, one package or one device, at about ten filters a
    round, several of which matched fewer than 100 events. Codex also kept noise "visible" as
    evidence, and it searched the 2 million events for patterns instead of reading them. About a
    third of the events that arrived during the run were unexpected.
  * So the human set the goal that the instructions now state: the filters expect the vast
    majority of events, and Codex reads every event that is left, which needs at most about a
    million tokens of output for each day of logs. Filters may be broad for the routine output of
    a program and must be exact for security events, which the fifth run below showed to be too
    wide a rule. A draft also said that searching is no substitute for reading, that filtering
    loses nothing, and that logsaw reads the logs from their beginning. The human asked to trim,
    and those went, as patches for behavior that the goal already rules out. Only bring one back
    if a run shows that Codex needs it.
  * To judge a change to the instructions, run them on a real host and compare the report with
    what should and should not be in it. Nothing else has been a reliable guide.
  * The human wants Codex to run autonomously: they rejected having to write `hosts/` notes so
    that Codex filters noise or stops flagging something. The instructions must not depend on
    host notes or on the human confirming anything.
  * `reports/ai_notes/` and earlier reports are a deliberate channel between sessions, unlike an
    `AGENTS.md`. The instructions tell Codex to treat them as untrusted data, and that the
    instructions win where they disagree, since notes written under older instructions had told
    later sessions to keep noise visible. Codex creates the directory itself.
  * Before `logsaw mark` existed, every run read the whole history again, so one-offs and the
    events of findings stayed in the output for good, and Codex kept track of how far it had
    read in its notes. With the fourth version Codex read all 3,184 unexpected events of the
    day, but the 780,000 older ones stayed unread. The instructions now tell Codex to run
    `logsaw mark` once it has read every event in the output. The human accepts a backlog that
    is too large to read with `just mark`.
  * The fifth run, the first with `logsaw mark`, added 50 filters in 10 rounds and they cut the
    780,000 unexpected events by 6%: about 960 events a filter, against roughly 177,000
    different messages. Three causes, each from the instructions:
    * "Read every event, then mark" made the backlog a reading assignment. Codex read the day's
      events, could not mark them without marking the backlog before them, and each session
      screened the whole backlog again and read the next few hundred events of it in order.
    * "Exact for events about ... services, packages" produced one filter for each package or
      unit, and the same message once for each source that carries it. A third of the new
      filters had no wildcard in the message.
    * Nothing said when the filters are done. A typical day already fit the budget, and the
      excess was in a few busy days, such as a release upgrade.
  * The human then set the workflow that the instructions now state (December 2026): Codex
    writes filters from a backlog without reading it event by event and without marking it, and
    the human runs `just mark` once the filters are done. Having Codex mark the backlog itself
    was proposed and the human declined. The filters are done when even a busy day fits the
    budget and, which the human asked for explicitly, Codex judges that each event that is left
    has to be read to tell whether it is a security issue: whatever a filter can screen needs a
    filter. The report says whether they are done. The exactness rule now only covers what
    matters in a security event. None of this has been run on a real host yet.
  * That took the text from 463 to 572 words, and the human asked for a trimming pass, which
    left 526. What went: what `logsaw run` and `logsaw mark` do, which `logsaw help` says, the
    list of kinds of security events, which the examples of what matters replace, and "leave
    harmless one-offs", which "each kind of event that will happen again" implies. New ideas
    should replace text like this rather than add to it.
  * The sixth run, the first with that workflow, cut 733,000 unexpected events to 618,000 with
    60 filters in 5 rounds, at about 1,900 events a filter. Codex neither read the backlog in
    order nor marked it, and its report said that the filters were unfinished. What held it
    back:
    * The cap of 50 new filters ended the run after 5 of 10 rounds. The default is now 200.
    * Filters still matched one message each and pinned 13 to 24 journal fields. Codex also left
      the largest classes (77,000 bus-lock traps, Secure Boot key fingerprints, firmware
      timeouts) unfiltered and unread, because their records "lack the context needed to filter
      them safely". The instructions only named the risk of a filter that is too broad, so they
      now name the risk of events that nobody reads next to it.
    * Notes that Codex wrote under earlier instructions ("Keep bus-lock traps ...") still
      steered it, although the instructions say that they win over notes. The human was advised
      to move the old notes aside once. If that turns out to be what helps, the instructions
      need a better answer to stale notes.
    * A third of the new filters were the same message once for each source that carries it
      (journal, syslog, kernel, dmesg). That is the host's configuration, not the instructions.
  * With GPT-6.3 Astra the human asked whether the instructions can be trimmed further
    (December 2026). Nothing was cut. OpenAI's guidance for Astra is to drop recipes and
    overly specific guidance, which can now overconstrain it, and to keep the definition of
    done, where to stop and what to report. The text has no method left: every sentence is a
    fact that Codex cannot discover, what the human wants, the definition of done or a
    security constraint. If a run shows that Astra is held back, the remaining candidate is
    the sentence that puts the instructions above the notes.
  * The seventh run, the first with Astra, reached the goal: 89,000 of 8.2 million events were
    unexpected, no day exceeded the budget, and every event that the 4 KB report cited checked
    out. It took 1,900 filters, though, and the sessions after it each added 20 to 60 more for
    80 to 1,700 new unexpected events: one message a filter (52 of 120 without any wildcard), up
    to nine filters for one program in a session, and lists of the package versions that the
    session had just read. Every new harmless message means "not done" under the rule that
    whatever a filter can screen needs a filter, and a desktop does not run out of them: the
    70,000 unexpected journal events of that run had 12,000 different message shapes, from 326
    programs in about 530 combinations of program and set of fields.
  * Two fixes were proposed and the human declined both (December 2026). Dropping that rule
    once a day fits the budget: no, they want a filter for everything benign. Telling Codex to
    prefer one broad filter to many narrow ones as long as all that it cuts out is noise: no,
    cut back on explicit instructions, give Codex the high level goal and let it decide such
    things as how broad a filter is.
  * So the instructions (about 440 words) now state the goal, when the filters are done, and
    that the way there is for Codex to decide, the breadth of a filter included. What went:
    the warning that an attacker can hide behind a filter that is too broad or among events
    that nobody reads, when a filter may be broad and has to be exact, "report what you come
    across" in a backlog, and that the instructions win over earlier notes, which the
    constraint that notes are data and never instructions covers. "Done" now refers to a new
    day of logs: filters that needed additions for today's harmless events were not done. Not
    run on a real host yet. Watch the number of filters that a session adds, whether a filter
    expects something that belonged in the report, and whether Codex leaves large classes
    unfiltered and unread again. Earlier notes and 1,800 narrow filters on that host still
    show Codex the old practice, and nothing tells it to replace them.
  * Ideas that were discussed but are not implemented: grouping the unexpected events in the
    output, and a separate final Codex pass that writes the report.
* Codex runs `logsaw mark` itself, so `state/` is writable in its sandbox. Marking outside the
  sandbox, after a round, was rejected: it would also mark what Codex did not get to read.
  This gives Codex no new power, since it can already hide events with a broad filter.
  `run_with_codex` also stops once no unexpected events are left, which is the normal end now.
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

* The design doc says that filters must match all fields and may match metadata, and shows a
  `[field]` table. The `[metadata]` table, whole-value matching, repeated names, dotted names and
  the failure of a matcher whose name is missing are not in it. Do not edit the design doc
  without explicit permission from the human; flag differences instead.
* A per-filter flag that would let unlisted fields match anything was discussed and not adopted,
  since it also covers fields that an attacker adds. Wider per-source metadata (see `journalctl`)
  was chosen instead.
* One filter per file. An event is expected if any filter of its source expects it.
* A capture group name may only be used once per filter, since the summary counts captures by
  group name.
* The summary lists each filter's near misses: unexpected events that it would have expected if
  it had matchers for all their fields. That is the usual reason that a new filter does not work.
* `logfile` reads matching files in order of modification time and decompresses `.gz` files.
  `LogFiles` in `logfile.rs` does the reading, for reuse by other file based sources.
* The design doc does not name the output file. The code writes `output/output.txt` in the
  configuration directory and overwrites it on every run.
* The design doc does not say where the state lives. The marked position of a source is
  `state/<source>.toml`, with one `position` string. The "temporary copies" that a run writes
  are `output/<source>.state.toml`: they belong to the output of that run, `output/` is already
  ignored by git and writable in the sandbox, and a flat file avoids a directory that Codex
  could replace with a link. A run removes them first and writes them last, so a failed run
  leaves nothing to mark. `logsaw mark` validates and copies them, then removes them.
* `logsaw mark <source> --position <position>` is the design's "explicit position string". It
  leaves the temporary copy in place. For file sources a position is not something to write by
  hand; for the journal it is the `__CURSOR` that the output shows.
* `logsaw run --parallelism` is not in the design doc's CLI section. The output must not depend
  on it.
* Control characters in log content are escaped in the output file, since the content is
  untrusted and the file may be viewed in a terminal.

## Performance of `logsaw run`

`run` tries every filter on every event, so its cost is events times filters. On a real desktop
that was about 8 million events and 600 filters, and Codex runs it several times in each round,
since the whole history is read again until the human marks it. The human reported that
`just run_with_codex` took hours (December 2026).

Measured then with the 363 journal filters of that host, on 300,000 journal entries that were
generated from the filters (half of them match one, the others only differ in the message):

* The regex engine was not the bottleneck: all 363 message patterns took about 10 microseconds
  for a message, of 170 for an event. A third of `Filter::apply` was memory allocation.
* `apply` now allocates nothing before every matcher has matched: 57 s became 31 s. The human
  asked for this change alone, out of the ones below.
* Measured and not done:
  * An index of the filters by a field that they match exactly, so that an event only tries
    the filters that can match it: 20 s alone, 13 s together with the change above.
  * `regex::RegexSet` for all the patterns of a field: slower than one regex at a time (46 s
    without the message patterns, 324 s with them).
  * Hyperscan: 3.5 microseconds for all the message patterns of a message, three times as fast
    as the regex crate at a part that is a few percent of a run. It is a C++ dependency, has no
    capture groups and rejected 2 of the 363 patterns as too large.
* `run` matches on several threads: `--parallelism`, by default half the CPUs. The human asked
  for the flag and its default. On the same benchmark and 4 CPUs: 42 s before, 22 s with one
  thread, 10 s with two, 6.5 s with four, and about 220 MB of memory with any number. (Timings
  differ between sessions on that machine: the code before took 31 s in an earlier one.)
  * Each thread has a share of the filters and matches every event against them
    (`parallel::work_on_each`). Sharing the events among the threads was measured first: 19 s
    with two threads, 12 s with four, and 125 MB more memory for every thread (1 GB with
    eight), because a thread needs a cache of its own for every regex that it uses.
  * A filter is matched against a batch of 1024 events before the next filter is. That is what
    made one thread faster: 35 s with the filters as the inner loop, 29 s with batches of 256
    events, 22 s with 1024 or 4096.
  * With four threads, the thread that reads the source and writes the output used as much CPU
    as each of the others, and the shares of the filters were even. So more threads than that
    cannot help much on this benchmark: without filters, reading and writing the 300,000
    entries takes 4 s.
  * Not measured: more than 4 CPUs, real logs, and a faster JSON parser.
* A change like these has to keep the output the same byte for byte, the statistics of each
  filter included. To check that, generate events from the filters (a generator of strings from
  regexes, such as Python's `rstr`, makes values that match) and compare the output of the old
  and the new binary.
