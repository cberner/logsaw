# Expected filters

An expected filter is a file in `expected/`, one filter per file. An event that a filter of its
source expects is left out of the output.

```toml
# expected/sshd-publickey.toml

id = "sshd-publickey"
source = "auth"
reason = "Key based logins from the internal network"

[field]
line = '\w+ +\d+ [\d:]+ \S+ sshd\[\d+\]: Accepted publickey for (?P<user>\w+) from (?P<ip>10\.\S+) port \d+ ssh2'

[metadata]
path = '/var/log/auth\.log(\.\d+)?'
```

* `id` is unique among all filters. `source` is the name of the source that the filter applies
  to: the name of its file in `sources/`, without `.toml`. `reason` says why the events are
  expected.
* A source turns each log entry into an event, made of named **fields** and **metadata**. Fields
  are what the entry says. Metadata is about how it was logged, such as a file path, a timestamp
  or a process id. A name can occur more than once in an event. `logsaw help sources` lists the
  fields and metadata of each source type.
* The `[field]` table maps field names, and the `[metadata]` table maps metadata names, to
  regular expressions in the syntax of the Rust `regex` crate. Each regular expression has to
  match the whole value, as if it started with `^` and ended with `$`. Nested tables give dotted
  names: `[field.SYSCALL]` followed by `exe = '...'` matches the field `SYSCALL.exe`. Quote a
  name that contains other characters than letters, digits, `_` and `-`, such as `"a1[0]"`.
* A filter expects an event only if:
  1. it has a field matcher for every field of the event,
  2. every matcher matches every value of its name in the event, and
  3. every matcher has at least one value in the event.
* So a filter has to spell out every field of the events that it expects, and an event with a
  field that the filter does not list is not expected. Metadata needs no matcher, and matches
  anything without one.
* The output marks metadata with `[metadata]`. Put its matchers in the `[metadata]` table: a
  matcher there never matches a field. A matcher in `[field]` also applies to metadata of the
  same name, so that a filter keeps working when a source starts to treat one of its fields as
  metadata.
* Either table may be left out, but not both.
* Named capture groups, such as `(?P<user>\w+)`, are counted in the summary of the output. A group
  name can only be used once per filter.
* `[thresholds]` with `max_per_hour` and `max_per_day` are not supported yet. A filter that sets
  them fails to load.
