# Output

`logsaw run` writes its output to `output/output.txt` in the logsaw directory, and replaces the
output of the previous run. The console only shows the number of unexpected events and the path of
the output file, since log content is untrusted.

For each source that has unexpected events, the output has a heading
`=== <source>: unexpected events ===`, followed by its events in the order that they were read:

```text
event
  path [metadata]: /var/log/auth.log
  line: Dec  6 01:20:13 host sshd[4250]: Invalid user admin from 203.0.113.9 port 51822
```

Each event is a line `event`, followed by one indented line per value: `<name> [metadata]: <value>`
for metadata, and then `<name>: <value>` for fields. Control characters in values are escaped, as
in `\u{1b}`, `\n` and `\r`.

The output ends with a summary, under `=== Summary ===`. For each source it gives the number of
events and of unexpected events, and for each filter of the source:

* the number of events that it expected,
* the most common values of each of its named capture groups, with their counts, and
* its near misses: unexpected events that the filter would have expected if it had matchers for
  all of their fields, with the names of the fields that it lacks matchers for. They are the
  usual reason that a new filter does not work.

## Marking events as reviewed

A run reads each source from the position that it was marked up to, which is stored in
`state/<source>.toml`, or from its beginning if there is none. It also writes the position that it
reached in each source to `output/<source>.state.toml`.

`logsaw mark` makes those the marked positions. It marks every event that the last run read, both
the events in the output and those that a filter expected, so run it once every event in the
output has been reviewed. Later runs start after them.

* `logsaw mark <source>...` only marks the named sources.
* `logsaw mark <source> --position <position>` marks a source up to another position, such as the
  `__CURSOR` of the last journal entry that has been reviewed. `logsaw help sources` describes
  the positions of each source type.
* To read a source from its beginning again, delete its file in `state/`.
