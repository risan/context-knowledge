# Hybrid search, evaluation and usage signals — check

Status: fixed
Diff: main...921a0b866ae7b0fdf923e15930dd3e721b319af7
Contract: brief.md 02cd21b1ea5000e9146b6f1403ae0dc92818221b, plan.md 0d8e43f7d094bad2371a725b95a144f5dc72f1b2
Suite: `timeout 40m systemd-run --user --scope --unit=ck-suite-hybrid-3 -p MemoryMax=6G -p MemorySwapMax=0 env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0 at adbd270 (orchestrator rerun; 921a0b8 changes only plan.md); fmt and clippy clean; all binaries 820 passed, 0 failed, 3 ignored. R8 re-measured at 921a0b8 without strace: `--findings 10` p95 45.2 ms, peak 261.3 MB, target met, R8 conditions met (build-report.md).
Run: release `ck` in temp HOME/XDG dirs: `ck model install --from` (both files sha256 verified), `ck serve`, 4 records added, embedding ready 4/0; `ck search "pada hari apa rilis ke produksi"` → "Widgets deploys run on Mondays" (exit 0); `ck search --json "which weekday do we ship to prod"` → `fallback: false`, keyword + semantic hits; `ck search zzqqxx` → exit 1; `ck status` → e5 ready, zero-result "zzqqxx", server memory 193.0 MB resident, peak 243.8 MB; server exited 0 on TERM. After the ranking fixes, `ck eval` (debug build, real model) → result: pass, output identical to the build report (overall hybrid@5 0.97, paraphrased 0.93).
Verify: 4 rounds, Claude Opus + Codex sol; round 4 is a focused orchestrator round on the two escalations it decided (#18 fixed in adbd270, #15 kept as a recorded exception in 921a0b8) — "Verdict: these two commits faithfully deliver the focused corrections and accepted exception; no further change is required within this review’s scope."

All code findings are fixed and Codex has re-checked them. The orchestrator decided the two Minor escalations: #18 is fixed (the bench filler now uses the fixture's words, and R8 was re-measured on that corpus), and #15 is kept as an exception recorded in the plan (D20 freezes the measured v1 question set; a v2 set is a follow-up). The five interfaces the stacked branches use have not changed.

## Fixed
- 849ea89 — `Semantic::nearest` read the engine lock a second time while already holding it, which deadlocks once a writer is waiting (Codex r1 #1, Major)
- 9f5ef2d — job-candidate fusion dropped the vector score of findings also matched by keyword (#2, Major)
- 4479685 — the OR tier needed two remaining terms; it now runs on one rare term (#3, Major)
- 1c7867a — AND and OR keyword candidates together are capped at `FUSED_CANDIDATES` (#9, first half)
- 0264d20 — the preparation deadline started inside `spawn_blocking`; it now starts when the request arrives (#4, Major)
- 124fb37 — the bench counted `503 preparing` as worker errors, reused finding texts across runs, and treated a peak of 0 as meeting R8 (#5, #6, #7, Major; own review found #5 too)
- 2dfbf6f — background and deadline session admission now recover a poisoned session and stop at the deadline (#8 Major, #10)
- 6d4fde3 — restored zero-result queries now stay within the 1 000 bound (#11)
- 47182ea — `EmbedRun::Panicked` carried record text; it now carries the panic message (#12; own review found it too)
- d5d2fbf — `passage_panic_fails_the_engine` now runs on a ready engine (#14)
- 9c6cb6d — the eval gates moved into `gate_results`, tested on failing scores (#14)
- 5379f74 — eval questions now reject unknown keys (#16)
- 4cb7f45 — the test tokenizer wrote an 8-byte charsmap header; it is now 4 bytes, and a new test normalizes through it (#17)
- f807d2d — all-repos zero-result searches were shown as "in <repo>" (#19)
- 0d7ff3e — added the missing S8/S13 tests: `import_reset_then_hybrid_final_check_rejudges`, `judge_submit_with_changed_earlier_candidates_stays_undecided`, `old_judge_batch_resumes_to_done`, `claim_prepares_only_the_selected_job` (#13)
- 22b2554 — seen and exact ids no longer use up the keyword and vector budgets; the queries refill past them (#9, second half; Codex contested our push-back, so we fixed it)
- e4e29c1 — `resend_while_preparing` sent once more after a stop during its wait (new in r2, #20)
- 76c0860 — the passage-equivalence tests now compare with an unguarded store copy, and a new test covers the extract `Again` path (#13 rest)
- c6f5a0f, c06b881 — one line per fix under the plan's `## Changes after build`

- adbd270 — bench filler vocabulary includes the fixture's titles, bodies and aliases (C10); the body cut lands on a char boundary and ignores trailing whitespace (#18, orchestrator)
- 921a0b8 — plan `## Changes after build`: the C10 fix and the C9 exception (#15, orchestrator)

## Pushed back
- #9 second half (seen ids use up the budgets) — we said it would change the measured ranking — contested by Codex (C5 promises new records); conceded and fixed in 22b2554. The eval rerun gave identical output.
- #15 (fixture: 5 cross-language paraphrases, not 6; some paraphrases keep title words) — D20 forbids changing the measured v1 questions — Codex accepted this as a deferral only, so it stays under Open.
- #18 (bench filler leaves out fixture vocabulary) — fixing it invalidates the R8 measurement, and the 50k rerun is out of scope — Codex accepted this as a deferral only, so it stays under Open.

## Open
- Minor — #15 C9 fixture coverage: 5 cross-language paraphrases instead of 6, and some paraphrases reuse title words. Kept as built by an orchestrator decision (D20 freezes the measured v1 set) and recorded in plan.md; a v2 question set with its own R6 run is a follow-up for the owner.
- Minor — 124fb37 changed bench finding titles to use run-based claim numbers (millis × 1 000). D39's text shape is otherwise unchanged, so the existing R8 run still stands. This is recorded in Changes after build.
- Carried from the plan: R8 on the owner's server host over the LAN is still a manual run; HOLD 12/15 = 0.80, so expect about 0.80 on new paraphrases; the owner's host needs an AVX2 check; R8 memory headroom is about 34–39 MB (peak 261.3 MB with findings, 266.6 MB baseline, against 300 MB).
