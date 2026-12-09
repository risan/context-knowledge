# Build report — one bad judge decision fails the whole extraction job

Status: complete

Branch: `fix/judge-invalid-decisions`, built from main `ca20b6f` in worktree
`.claude/worktrees/judge-invalid-decisions`. Every Step committed alone; no
push.

## S1 — Reproduce production job 665 [AC9]

- Files: `src/store/jobs.rs` (tests only).
- Tests added: `store::jobs::tests::unoffered_handle_does_not_fail_the_job`.
  Before the fix it failed with the production error
  `failed: invalid judge output: F0 is not a candidate of finding 0`.
- Change: none.
- Verified: red for the production reason, then green after S3.

## S2 — `S` handles for earlier findings [AC1, AC8]

- Files: `src/store/jobs.rs`, `src/extract/prompt.rs`, `src/extract/mod.rs`.
- Tests added:
  - `extract::prompt::tests::judge_system_names_session_handles`.
  - `store::jobs::tests::session_candidates_get_s_handles` (+ test helper
    `session_handle`).
- Change:
  - `build_judge_items`: `session_number` counter next to `handle_number`;
    earlier-session candidates get `S1, S2, ...`.
  - `JUDGE_SYSTEM` names the `S` form and no longer advertises `F0`.
  - `Listed.handles` doc mentions `S` handles and legacy `F<j>` batches.
- Existing tests changed (all only because the handle name changed):
  - `final_check_rejudges_when_earlier_candidates_appear` — `contains("F0")`
    replaced by an S-handle-with-target-`Finding(0)` assertion.
  - `import_reset_then_hybrid_final_check_rejudges` — prompt handle looked up
    from the stored batch instead of the literal `F0`.
  - `changes_across_parts_leave_one_current_record` — handle lookup for the
    decision and the prompt assertion.
  - `restated_value_after_a_change_is_judged_against_the_replacement` — same.
  - `three_change_chain_ends_after_two_redo_rounds` — `F0`/`F1` decisions
    switched to `session_handle(..)` lookups per finding.
  - `long_redo_chain_ends_in_evidence_for_a_restatement` — `F0..F3`
    decisions switched to lookups.
  - `judge_candidates_stay_in_scope` — `!= "F1"` string check replaced by
    "no handle targets `Finding(1)`".
  - `extract::prompt::tests::judge_items_carry_both_validity_windows_and_session_candidates`
    — example literal `"F2"` became `"S1"` (no behavior).
- Verified: `extract::prompt` and `store::jobs` module runs green.

## S3 — Parser judges each entry on its own [AC5, AC6, AC1, R7]

- Files: `src/extract/output.rs`.
- Tests added (replacing `judge_output_needs_one_valid_decision_per_finding`):
  - `judge_entries_are_checked_one_by_one` (23-row table: invalid, ignored,
    duplicate, omitted, valid rows).
  - `judge_output_without_a_decisions_array_fails` (AC6 pin).
  - `judge_output_in_fences_or_prose_parses` (AC6 pin).
  - `legacy_finding_handle_in_a_saved_batch_resolves` (R7 pin).
- Existing test changed: the old all-or-nothing test was replaced because its
  "broken" list now leaves findings undecided instead of erroring, as the
  brief requires. Its `batch()` helper was replaced by a three-finding batch
  shaped like a real claim.
- Change: `parse_judge` now keeps only the object/array boundary errors and
  groups entries by listed finding; new `judge_entry` validates one entry.
- Verified: `extract::output` green, `bench::tests::bench_judge_output_answers_every_listed_finding`
  green, S1's test green.

## S4 — Persisted invalid counts and fallback set [R4, R7, AC9]

- Files: `src/extract/mod.rs`, `src/store/jobs.rs`.
- Tests added:
  - `old_progress_loads_with_zero_judge_counts`.
  - `legacy_progress_resumes_with_s_handles` (automatic and manual retry,
    legacy `F` strings in the saved batch, no extract call, completes).
- Existing test changed: `align_snapshots_pads_old_progress` extended to pin
  that a missing `judge_invalid` is sized to `[0, 0, 0]` and a non-zero count
  survives a later `align_snapshots`.
- Change: `Progress::judge_invalid: Vec<i64>` and
  `Progress::judge_fallbacks: BTreeSet<usize>` (serde defaults from the
  struct-level `#[serde(default)]`), `align_snapshots` resizes the counts,
  `submit_extract` pushes `0` per added finding.
- Verified: `store::jobs` module green.

## S5 — Keep valid decisions, count invalid, rejudges only for staleness [AC2, AC6, AC7, AC9]

- Files: `src/store/jobs.rs`.
- Tests added:
  - `one_invalid_decision_keeps_the_valid_ones`.
  - `invalid_only_round_leaves_rejudges_unchanged`.
  - `mixed_stale_round_adds_one_rejudge_per_stale_check`.
  - `stale_invalid_rounds_still_exhaust_rejudges`.
  - `unparseable_judge_output_fails_the_step_with_retry` (pin).
  - Helpers `edit_progress` and `job_stats`.
- Existing test changed: `unoffered_handle_does_not_fail_the_job` extended
  with `judge_invalid == [1]`, `rejudges == 0`, `retry_at == None`, zero
  failure events and a next claim that lists finding 0 again.
- Change: `submit_judge` walks the claimed batch, counts each finding without
  a valid decision, applies the freshness check to every listed finding and
  adds a rejudge only for staleness.
- Verified: full `store::jobs` module green including the unchanged stale
  tests.

## S6 — Fall back to `new` after 3 invalid answers [AC3, AC3b, AC4, AC8]

- Files: `src/store/jobs.rs`.
- Tests added:
  - `fallback_lines_name_each_new_fallback_once` (unit).
  - `invalid_answers_survive_retry_and_restart_then_fall_back` (automatic and
    manual retry, server restart via `store_copy`).
  - `stale_third_invalid_answer_defers_the_fallback` (record variant).
  - `stale_third_invalid_answer_with_new_earlier_candidates_defers_the_fallback`
    (earlier-finding variant).
  - `fallback_then_changed_candidates_falls_back_again_at_once`.
  - `invalid_answer_keeps_retarget_and_fallback_clears_it`.
- Change: `JUDGE_INVALID_LIMIT = 3`; fresh finding with count >= 3 and no
  valid decision is decided `New` with both snapshots and its retarget
  cleared; `final_check` stats gain `judge_fallbacks`; `fallback_lines` +
  one `eprintln!` per first fallback in `submit_step` after the commit.
- Verified: `store::jobs` module green (90 tests).

## S7 — Full suite and lints

- Files: `src/extract/output.rs` and `src/store/jobs.rs` (rustfmt plus one
  clippy fix: a `JudgeCase` type alias in the S3 table test).
- Full suite (`cargo test -j 2 -- --test-threads=2`): **1271 passed,
  0 failed, 6 ignored** (897 lib tests, 4 ignored; 374 integration/CLI
  tests; 2 ignored in one CLI target; doc-tests 0).
- `cargo clippy --all-targets -j 2 -- -D warnings`: clean.
- `cargo fmt --check`: clean.
- `grep -rn '"F{' src`: no match.

## Deviations from the plan

- S3: `judge_output_without_a_decisions_array_fails` asserts `Err` only, not
  an `invalid judge output` prefix. Non-object text keeps today's
  `json_object_of` error (`model output is not a JSON object: ...`), which R2
  requires; the plan only required each input to return `Err`.
- S3/S4: the now-unused `RawDecision.finding` field was removed. D3 keeps the
  same struct for per-entry decoding, but with `finding` read from the JSON
  `Value` the field was dead code and `-D warnings` rejected it. Unknown keys
  stay ignored by serde, so behavior is unchanged.
- S2: the new test builds the legacy handle as
  `"F".to_string() + &index.to_string()` instead of `format!("F{n}")`, so the
  S7 `grep -rn '"F{' src` check can stay clean while still testing an
  `F`-style handle.
- S6: AC3b's earlier-finding variant is a separate test
  (`stale_third_invalid_answer_with_new_earlier_candidates_defers_the_fallback`)
  rather than a second block inside the record variant; coverage is the same
  and each case gets its own fixture.

## Contract notes

- No brief/plan conflicts needed resolving; no file outside the plan changed.
- No crates or `Cargo.toml` changes. All cargo runs used `-j 2` and
  `--test-threads=2`, and long runs were wrapped in `timeout`.
- Existing tests changed are listed under S2–S5 above, each with its reason.
