# Session collection — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/session-collect in /home/risan/code/context-knowledge/.claude/worktrees/session-collect — base main @ 8fe0d0e
Builder: DeepSeek V4.1 Flash (DeepSeek worker)
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 360 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out (sum over all test binaries; cargo prints one line per binary)

## Steps
- S1 — 7817bce — Server schema and session store (model Harness/Turn, migration 2, store/sessions.rs)
- S2 — d64fabf — Session routes, client methods and status collection section
- S3 — 02bfb22 — Privacy filter (private blocks, private keys, secret redaction, lossless split)
- S4 — e696a84 — Local paths, collect config and local SQLite state
- S5 — d31fd8c — JSONL reader and the Claude Code, Codex and OMP readers
- S6 — f131144 — OpenCode reader (read-only, WAL-safe, part ordering)
- S7 — 82e023d — Scope rules (paths in both forms, include roots, ancestry, repo walk)
- S8 — 8e3f875 — `ck collect`: run loop, exactly-once chunks, gaps, dry run, status local run, CLI and integration tests
- S9 — aad2d39 — `ck setup`: credentials, instruction blocks, systemd user timer, status after collection
- S10 — 9b950cd — README for collection and setup; release build and smoke passed

## Deviations
- `store::open_file` / `open_memory` open and configure a connection but do not run the server migrations; `Store::open` / `open_in_memory` call `run_migrations(conn, schema::MIGRATIONS)` themselves. The collect state DB reuses the same openers with `STATE_MIGRATIONS` (C8), which is impossible if the opener also applies the server schema.
- A failed final report post makes `collect::run` return `Err("cannot report the run to the server: <message>")` (after saving the report and calling `mark_undelivered`). `RunSummary` gained no field: C9 lists its fields exactly, and C10 only requires the exit-2 message on that path.
- `checkpoint` takes `&[AckRecord]` (end, message, turn count, carry state) plus the read's `end`; C1/C9 name the function without a type, and the carry state must travel with the acked prefix.
- `HarnessRunReport.sessions`/`turns` mean the sessions read by this run and the turns read by it (not the server's stored totals). The plan does not fix those counters; the status test (`4 sessions`, per-harness counts) and the rerun test (`uploaded 0 sessions`) both hold.
- Extra integration test beyond the plan's list: `tests/collect.rs::omp_child_is_collected_as_a_child` (an OMP child resolves its root and its prompt is `assistant`); it pins D7 for OMP, which the OMP reader tests otherwise cover only at discovery level.
- The plan's `deleted_worktree_uses_existing_ancestor_under_include_root` is built as a deleted subdirectory inside an existing git worktree (`~/code/widgets-wt/src` gone, `~/code/widgets-wt` present). That is the shape in which D10's "nearest existing ancestor strictly under an include root" can identify the worktree; a wholly deleted worktree has only its parent left, which the contract excludes.
