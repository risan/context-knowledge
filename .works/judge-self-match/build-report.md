# Build report — judge answers match a finding with its own copy

Status: complete

## What changed

- `src/extract/prompt.rs`
  - `JUDGE_SYSTEM` gains, directly before "Give exactly one decision for
    every finding in the input.", the AC1 sentence: "A finding of the input
    can also appear as a candidate of a later finding. Never answer that a
    finding is the same as, or changed by, its own copy: compare each finding
    only with the candidates listed under it."
  - New test `judge_system_forbids_matching_a_finding_with_its_own_copy`
    pins the exact sentence and its position (the only text between it and
    the "Give exactly one decision..." sentence is the newline).
- `src/store/jobs.rs`
  - New test `self_copy_handle_under_another_finding_stays_invalid` covers
    AC2 with job 11's shape: finding 0 lists only `R` candidates, finding 1
    lists finding 0's copy as `S1` with target `Finding(0)`. Answering
    finding 0 `same`/`S1` leaves finding 0 undecided, increments its invalid
    count to 1, keeps finding 1's valid `new`, adds no rejudge and no
    failure event, and re-asks finding 0 alone.

## Tests added

- `extract::prompt::tests::judge_system_forbids_matching_a_finding_with_its_own_copy`
  (fails before the prompt change: "the self-copy sentence is missing").
- `store::jobs::tests::self_copy_handle_under_another_finding_stays_invalid`
  (passes before and after; it pins #16's invalid-handle behaviour, which
  AC2 keeps).

Both were run red/green: AC1 red before the change, green after; AC2 green
throughout.

## Existing tests changed

None. `judge_budget_keeps_a_batch_bound` already derives its expectation from
`JUDGE_SYSTEM.chars().count()`, so AC3 needs no update for the new length.

## Final suite

Command:
`CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 -- --test-threads=2`

Result: 1273 passed, 0 failed, 6 ignored (899 passed / 4 ignored in the lib
target; the rest across the integration targets).

## Clippy and fmt

- `cargo clippy --all-targets -j 2 -- -D warnings`: clean (exit 0).
- `cargo fmt --check`: clean after formatting the new prompt test (exit 0).

## Check (orchestrator)
Quick-change check: independent full suite rerun in the sandbox, 1273 passed, 0 failed; clippy `-D warnings` and fmt clean. Codex sol check gate and final diff review in one pass (`codex/final-diff-review.md`): no findings, VERDICT merge.
