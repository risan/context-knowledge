# Record repo scope — check

Status: fixed
Diff: main...6550dddb03a4e63493e88cece040598d4abeb187
Contract: brief.md 6c79e19a5401178c2b915ce3c3f7d56f90657ea4, plan.md 7f6d1dfe5313488226c546cedce3eee25cf69a77
Suite: `timeout 75m systemd-run --user --scope ... env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc cargo test -j 2 -- --test-threads=2` → 1252 passed, 0 failed, 6 ignored (sum of the 33 `test result: ok` lines; first run on fe9e830: 1250 passed); `cargo clippy --all-targets -j 2 -- -D warnings` clean; `cargo fmt --check` clean
Run: `ck collect --history` through a recording proxy against a local test server (`cargo test --test collect touched_repos_per_harness`, plus the whole `tests/collect.rs` and `tests/extraction.rs` in the suite) → one `touched_repos` list per upload body, stored as the server union; backfill, exclusion and bound tests pass
Verify: 2 rounds, Claude Sonnet (qa-verifier lens) + Codex sol (high) — "The implementation faithfully delivers the plan within this review's scope, with the accepted test deviation."

## Fixed
- c79a269 — `similar::job_candidates`: the keyword `limit` counts same-scope rows before the `seen` check (plan D12), so a single-scope session keeps today's keyword window (own lens).
- 3d5d786 — `RepoFinder::identity`: exclusions are rechecked on the existing ancestor directory and on the git toplevel. A candidate such as `<repo>/link/missing/../f` (a symlink into an excluded repository, then a missing component and `..`) hid the excluded path from the written, lexical and resolved forms and returned the excluded repository's identity (R2 privacy leak). Regression cases added; the new assertions failed before the fix (Codex Major 1, confirmed).
- b9ffbc4 — `offered_prefix` measured `json_chars` of the already rendered prompt string, which double-escaped the turns: once the part filled the provider budget every k failed and all repository choices were dropped (`k == 0`). It now measures `system + prompt` characters. New test `offered_prefix_keeps_all_choices_when_escaped_turns_fill_the_budget` (returned 0 before); the control-character claim test accepts progress by `next_char` (Codex Major 2, confirmed).
- 6550ddd — tests: `final_check_ignores_new_records_of_other_scopes` (fails when `candidate_records` ignores the finding scope) and `scoped_titles_come_from_earlier_parts_and_completed_jobs` now seeds a done job, a stored summary and two stored records with different scopes (Codex Minor 3 and half of 4).

## Pushed back
- Cross-part test "same-scope record keeps quotes from both parts" (Codex Minor 4, second half) — the build report already lists S12 coverage as a deviation; the scope filters are pinned by `job_candidates_stay_in_the_finding_scope` and `findings_match_only_records_of_their_scope`, and earlier-part findings are the same `progress.findings` list `job_candidates` filters — conceded by Codex in round 2.

## Notes
- `build-report.md` gained `Status: complete`; its S10 "first budget load" deviation bullet was wrong (the code uses `repos = Some(vec![])` as planned) and is corrected.
- R10 (rollout order) remains operational and unexecuted, as the build report says.
- Cosmetic leftovers not changed: `let _ = session_seq;` in `src/store/portable.rs` and an unused `RecordCalls.end` read in `count_source`.
