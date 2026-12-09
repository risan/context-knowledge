# One bad judge decision fails the whole extraction job — check

Status: fixed
Diff: main...503f85b
Contract: brief.md 555d8b2aee1f594ef75697a8120542150c801ed2, plan.md 5e0424fe789fd14aedf87620a8c0cf7f256af4f2
Suite: `timeout 75m systemd-run --user --scope ... unshare -Urpf --mount-proc cargo test -j 2 -- --test-threads=2` → 1271 passed; 0 failed; 6 ignored (33 result lines, exit 0); clippy --all-targets -D warnings and fmt clean
Run: nothing runnable (a real server owns port 7878; the claim/submit/retry/restart flow is driven end to end through Store in the AC3/AC9 tests)
Verify: 2 rounds, Claude Sonnet (own lens) + Codex sol high — "Verdict: PASS — both fixes close the reported coverage gaps."

## Fixed
- c06c633 — session_candidates_get_s_handles pins S-handle uniqueness across a prompt and that another finding's S handle resolves to nothing (Codex Minor 1)
- 1787ede — invalid_answer_keeps_retarget_and_fallback_clears_it uses a non-empty retarget offer (Codex Minor 2)
- 503f85b — plan.md "Changes after build" lines for the two fixes; build-report.md gets Status: complete

## Pushed back
None. Own review found nothing beyond the two test gaps: freshness precedence (R5), rejudge accounting (R6), counts persisted through retry/manual retry/restart (R4, only rejudges is reset by retry_job), retarget kept on invalid and cleared on accept/fallback (AC8), legacy progress via progress_of/align_snapshots (R7) all verified against whole functions.
