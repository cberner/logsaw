# logsaw

Log analysis tool designed to be used by an AI security agent. The design is described in
[docs/design.md](docs/design.md).

## Usage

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
