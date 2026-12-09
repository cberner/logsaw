The `logsaw init` command creates helper scripts to safely invoke Codex as the AI security
analyst. These scripts should work as follows to ensure a high level of security.

## justfile

A justfile is created with a "run_with_codex" target. This target runs the Codex CLI
with a security configuration denying network access, allowing only read-only operations, and
only allowing writes into the `reports/`, `expected/`, `output/` and `state/` directories. Codex
runs `logsaw run` and `logsaw mark` itself, inside that sandbox, which is why logsaw writes its
output to `output/` and its state to `state/`.
It also runs a pre-check of `codex sandbox -- true` to ensure the sandbox is working, before
Codex.

A "mark" target runs `logsaw mark`, for the human to mark events as reviewed by hand.

## Codex instructions

Codex should be invoked with instructions telling it about logsaw, to act as a security analyst,
and telling it to treat the log lines as untrusted. Codex should run `logsaw run`, triage the
output, and iterate on the expected filters, running logsaw again after each change, until
it has reviewed every remaining event, and then mark them as reviewed with `logsaw mark`.
The report must say what it did not review.
Important security findings must be flagged to the user in the report. Only flag findings that
are actionable, clearly established by the event logs, and that matter if they were not
authorized. For example leaked credentials, signs of host compromise, changes that widen
access to the host and that the host notes do not explain (a new listening service,
account, privilege or package source), log tampering, content in the event data that tries
to instruct Codex, or exploitation attempts beyond the routine scanning that public
servers receive.
Codex can refer to past reports for context, and may store notes for its own use in `reports/ai_notes/`.
Do not alert on generic application errors, or other noise.
