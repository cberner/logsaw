# logsaw

Log analysis tool designed to be used by an AI security agent. The design is described in
[docs/design.md](docs/design.md).

## Usage

`logsaw init` turns the current directory, which must be empty apart from hidden files, into a
logsaw directory. It creates `sources/`, `expected/`, `hosts/` and `reports/`, along with the
helpers that run the Codex CLI as the AI security analyst:

* `justfile`: `just run_with_codex` runs `logsaw run`, checks that the sandbox of Codex works
  (`codex sandbox -- true`), and then has Codex triage the output.
* `codex_instructions.md`: the instructions that Codex is given.

If the directory is a git repository, `init` also adds `output.txt` to its `.gitignore`.

Codex runs in its own sandbox, configured by the flags in the `justfile`: the commands that it
runs have no network access, and can only write to `expected/` and `reports/`. They can still
read every file that your user can read. Web search and ChatGPT apps are turned off, and your
own Codex configuration is ignored, apart from your login. To choose a model, add `--model` to
the `justfile`.

The helpers need `just`, the Codex CLI, and either a Codex login (`codex login`) or
`CODEX_API_KEY`. Review what Codex changed in `expected/` before you commit it: a filter that is
too broad hides future events.

`logsaw run` reads the configuration in the current directory and writes its output to
`output.txt` in that directory, replacing the output of the previous run. The output is every log
event that no expected filter matches, followed by a summary: the number of events read from each
source, the number matched by each filter, and the most common values of each named capture
group. Log content is untrusted, so none of it is printed to the console. The console only shows
the number of unexpected events and the path of the output file.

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
* A `logfile` source produces one event per line. Matching files are read least recently
  modified first, and files ending in `.gz` are decompressed.
* An event is expected if any regex in the `match` list of any filter of its source matches it.
  Regexes are not anchored, and are matched against the whole line.

## License

Licensed under either of

* [Apache License, Version 2.0](LICENSE-APACHE)
* [MIT License](LICENSE-MIT)

at your option.
