## Style guide

* Comments should be brief and focus on important invariants, architectural details, or other
  long-term relevant information.
  They should not contain minor implementation details of the current commit.

## Git commits

Make one commit per feature / bug fix when opening a PR.
Multiple commits or "fixup" commits should not be merged to master.
Merge commits are not allowed. Always rebase.

## Design / architecture

The human authored design doc lives at `docs/design.md`. Do not edit it, unless explicitly
instructed to by a human. Treat it as authoritative. Flag inconsistencies between the design doc
and feature requests or the current implementation to your human.

## Other notes

* The repo enforces ASCII-only source: CI fails on non-ASCII characters in
  `*.rs` and `*.toml` files. Keep new code ASCII-only.
* `RUSTFLAGS=--deny warnings` is set in CI, so any new warning will break the
  build. Fix warnings rather than silencing them.
* `ai_notes/` is a folder for AI coding agent generated notes. Use this to store notes
  for yourself and future coding agent sessions to refer to. If they are stale or becoming
  too voluminous, clean them up.
