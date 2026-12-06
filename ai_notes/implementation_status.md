# Implementation status

Notes on how far the implementation of `docs/design.md` has got. Update this as features land.

## Implemented

* `logsaw run`, without state: every run reads each source from the beginning. Output goes to
  `output.txt`; the console only gets `run::Status`, which must never carry log content.
* `sources/*.toml` with `source_type = "logfile"`.
* `expected/*.toml` with `id`, `source`, `reason` and `match`.

## Not implemented yet

* State files, positions and `logsaw mark`. `Source::events` will need to accept a start/end
  position and report the position that it reached.
* `[thresholds]` on filters. They are parsed, but loading a filter that sets a limit fails, so
  that limits are never silently ignored. They need a timestamp on `Event`, which no source
  provides yet.
* `source_type = "journalctl"` and `hosts/`.

## Layout

* `src/source/`: the `Source` trait and `Event`. Each source type is a module, plus a variant of
  `SourceConfig` (which maps `source_type` and `[config]` onto the module's config struct).
* `src/filter.rs`: one expected filter. `src/config.rs`: loads and cross-checks a config directory.
* `src/run.rs`: the `run` command and its report.

## Decisions the design doc does not cover

* The `expected/` section of the design doc labels its example `filters/apt.toml`. The code
  reads `expected/`.
* One filter per file. An event is expected if any `match` regex of any filter of its source
  matches. Regexes are unanchored, and for `logfile` are matched against the whole line.
* `logfile` reads matching files in order of modification time and decompresses `.gz` files.
* The design doc does not name the output file. The code writes `output.txt` in the
  configuration directory and overwrites it on every run.
* Control characters in log content are escaped in the output file, since the content is
  untrusted and the file may be viewed in a terminal.
