The `logsaw init` command creates helper scripts to safely invoke Codex as the AI security
analyst. These scripts should work as follows to ensure a high level of security.

## justfile

A justfile is created with a single "run_with_codex" target. This target first runs
`logsaw run` produces the output, then runs the Codex CLI with a security configuration
denying network access, allowing only read-only operations, and only allowing writes into the
`reports/` and `expected/` directories. It also runs a pre-check of `codex sandbox -- true`
to ensure the sandbox is working, before Codex.

## Codex instructions

Codex should be invoked with instructions telling it about logsaw, to act as a security analyst,
and telling it to treat the log lines as untrusted.
