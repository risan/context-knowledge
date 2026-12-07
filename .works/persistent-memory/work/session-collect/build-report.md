# Session collection — build

Status: building
Contract: brief.md, plan.md
Branch: feat/session-collect in /home/risan/code/context-knowledge/.claude/worktrees/session-collect — base main @ 8fe0d0e
Builder: DeepSeek V4.1 Flash (DeepSeek worker)
Tests: `cargo test -j 2 -- --test-threads=2` → pending

## Steps
- S1 — 7817bce — Server schema and session store (model Harness/Turn, migration 2, store/sessions.rs)
- S2 — d64fabf — Session routes, client methods and status collection section
- S3 — 02bfb22 — Privacy filter (private blocks, private keys, secret redaction, lossless split)
- S4 — e696a84 — Local paths, collect config and local SQLite state
- S5 — d31fd8c — JSONL reader and the Claude Code, Codex and OMP readers
- S6 — f131144 — OpenCode reader (read-only, WAL-safe, part ordering)
- S7 — 82e023d — Scope rules (paths in both forms, include roots, ancestry, repo walk)
- S8 — 8e3f875 — `ck collect`: run loop, exactly-once chunks, gaps, dry run, status local run, CLI and tests
- S9 — pending — `ck setup`: credentials, instruction blocks, systemd user timer, status after collection

## Deviations
