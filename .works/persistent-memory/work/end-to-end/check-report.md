# End-to-end check — check

Status: fixed
Diff: main...e73b8b5
Contract: brief.md ac9f9eef6cfc6d581010ac9ef0afed99906491a3
Suite: `timeout 50m systemd-run --user --scope --unit=ck-check-e2e-4 -p MemoryMax=6G -p MemorySwapMax=0 env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s (summed over every target: 1094 passed, 0 failed, 3 ignored; fmt and clippy clean; green at e358e3f, 8913731 and b0f5120)
Run: `cargo test -j 2 --test end_to_end -- --test-threads=2` (drives the ck binary, a real server, the client worker, the web view, 2 s schedules, git push and offline import) x3 on b0f5120 → 3/3 ok, 5.97 s, 6.11 s, 6.09 s (suite runs: 6.17 s, 5.73 s, 6.03 s)
Verify: 3 rounds, Claude Sonnet + Codex sol (high) — "The D2/D5 finding is addressed; this re-verify passes." Then the orchestrator's final Codex sol diff review at b0f5120 (1 Major, fixed in e73b8b5) and its re-verify at e73b8b5 — "Verdict: this diff is safe to merge." Suite at e73b8b5: 1094 passed, 0 failed, fmt and clippy clean.

## Fixed
- e73b8b5 — `CollectHome::git` (tests/common/sessions.rs) kept the host's `GIT_CONFIG_GLOBAL`/`XDG_CONFIG_HOME` and had no timeout, so the owner's Git config (signing, hooks) could reach fixture commits. It now uses `base_command` and `run_with_timeout(20 s)`. Final Codex diff review, Major.
- 8913731 — D8 recovery compared against the pre-outage record, version and session-source baseline; exact turn text and author; exact quote text; D4 session sources unchanged across corrections and flagged record current_version 2; D5 run id captured from the first status, report run id and trigger "schedule" asserted instead of the transient "queued run" message; dropped assert_ne on the restarted URL; item_handles moved private into tests/end_to_end.rs (consolidation.rs identical to main); no_network faults only on exit 1 with stderr starting "unshare:"
- b0f5120 — drain_jobs enforces the 60 s stage deadline before each worker run and before accepting a settled state

## Pushed back
- Deadline enforcement (Codex finding 5) — first pushed back (worker runs are bounded by CollectHome::ck's 20 s timeout, whole scenario about 6 s) — conceded by Codex on the bound but re-argued the late-completion path; accepted and fixed in b0f5120. Not argued: a separate 5-minute scenario deadline and export slot identity (export schedule starts off, so the first ok result is the only slot; stage waits are individually bounded, scenario takes about 6 s).
