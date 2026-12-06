The `logsaw init` command creates helper scripts to safely invoke Codex as the AI security
analyst. These scripts should work as follows to ensure a high level of security.

## justfile

A justfile is created with a single "run_with_codex" target. This target first runs
`logsaw run` produces the output, then uses podman to invoke the Codex CLI (copying the
local credentials to the container) via a script

## sandbox.sh

A shell script that runs a podman container. The container should have no network access,
read-only access to the current directory where the config is stored, write access to a `reports/` directory and to the `expected/` directory, and no other access which could compromise the host.

## Codex instructions

Codex should be invoked with instructions telling it about logsaw, to act as a security analyst,
and telling it to treat the log lines as untrusted.
