# Faster, cheaper, more accurate session extraction — build

Status: complete
Contract: brief.md, plan.md
Branch: perf/faster-cheaper-extraction in /home/risan/code/context-knowledge/.claude/worktrees/faster-cheaper-extraction — base main @ 7fa71ed
Builder: implementer (Claude Opus; plan Risks name concurrency)
Tests: `cargo test -j 2 -- --test-threads=2` → 32 test binaries `test result: ok`, 1357 passed; 0 failed; 6 ignored (clippy `--all-targets -D warnings` and `cargo fmt --check` clean)

## Steps
- S1 — e0cc9dc — measurement example; keep = 0 baseline in measure.md
- S2 — b1a9d13 — `[jobs] workers` and `tool_result_keep`
- S3 — 487d92d — usage, answered flag and failure kind on step reports
- S4 — 1f351e2 — usage counted once per lease-validated report
- S5 — 81e6f90 — token totals in `ck status`
- S6 — cfb4c14 — server-owned provider pause on HTTP 402
- S7 — abe5325 — redo overflowing or truncated parts as smaller parts
- S8 — f0e4748 — ordered finalization, admission cap, claim window
- S9 — 8015514 — `workers` built-in worker slots; fake provider answers in parallel
- S10 — 25a1c30, 38e98fc — trimmed tool results behind `tool_result_keep` (38e98fc: doc comment fix from the final diff review)
- S11 — 0a6c29f — README and docs/json.md
- S12 — 831bb13 — quote-visibility audit example; keep 0/1000/2000 and audit results in measure.md

Progress: S1–S12 committed; final full suite green on 38e98fc.

## Deviations
- Existing tests changed, each mechanical (no assertion weakened):
  - tests/providers.rs: 23 `run_step(...)` calls read `.result` (S3: `run_step` returns `ProviderReply`).
  - src/cli/output.rs `jobs_text_lists_failed_running_and_pending`: the `JobsStatus` literal gained `tokens`, `paused_providers`, `waiting_for_earlier`, and the expected text the `tokens:` line (S5/S6/S8).
  - src/server/jobs.rs `failing_submit_errors_answer_500_store_error`, `a_forced_passage_miss_in_submit_is_recovered_without_a_failure`: pass a `StepResult` to `fail_on_store_error` instead of a lease (S4).
  - src/server/jobs.rs test helper `domain_snapshot` (used by `builtin_submit_store_error_rolls_back_and_fails_on_the_lease`, `http_submit_store_error_rolls_back_and_fails_on_the_lease`): compares progress without `$.admitted`, the queue flag every lease-validated report sets (S8, D10).
  - `StepResult`/`StepFailure` literals in src/server/jobs.rs tests, src/bench.rs, src/store/consolidation/tests.rs gained `None` fields (S3); `JobSettings` literals in src/store/portable.rs, src/store/jobs.rs, src/store/repo_checks/tests.rs, src/store/consolidation/tests.rs gained `workers: 4, tool_result_keep: 0` (S2).
  - S10: `PartTurn`/`PromptSession` literals gained `shown: None` / `tool_result_keep: 0`, including in `disabled_prompt_is_byte_for_byte_today`, `oversized_turn_is_split_into_lossless_pieces`, `piece_overlap_keeps_a_boundary_sentence_whole` and the output.rs quote-test turns. The plan names these "unmodified"; adding a struct field forces the literal lines, and their assertions are unchanged.
- No existing test needed `workers = 1` (S9) or a changed outcome for R6 blocking (S8); the S9 worker-related suites ran green twice.
- src/extract/trim.rs exposes `class_after`, `set_shown` and `marker` besides the plan's four functions: `load_claim_turns` classifies turn by turn during its budget walk, and the audit example reuses the classification.
- `escape_heavy_tool_result_at_minimum_budget_stays_in_budget` and the verification half of `quotes_from_trimmed_turns_verify_against_stored_text` passed before the change (they pin the piece fallback and unchanged verification); the trimming asserts in them failed first.
- S12 keep-0 rerun: every per-job digest, part count and total equals the S1 baseline; only the median claim time line differs (28.7 ms vs 27.2 ms).
- measure.md and this report live in the untracked work folder and are not committed.
