# Consolidation, repo checks and server schedules — check

Status: fixed
Diff: feat/web-view...1499cc5f3a628312312feb6678a55aae2c4ec752
Contract: brief.md 6855f01a9f75d45ab7bc858d1838a1d1b1bc1365, plan.md c4efa897e039bad3d4c38b2031a39f34e5ac0681
Suite: `timeout 40m systemd-run --user --scope --unit=ck-suite-consol-2 -p MemoryMax=6G -p MemorySwapMax=0 env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0 at 1499cc5 (orchestrator rerun); fmt and clippy clean; 1019 passed, 0 failed (last line: "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s", doc-tests)
Run: the built `ck` at 96b6971 against a local `ck serve` on a temp data dir with a temp HOME and config (removed afterwards): `ck consolidate` → "run 1 queued; a worker runs it (ck consolidate report 1)"; again → "run 1 is already pending"; `ck status` → "schedule consolidation: off", "schedule export: not configured (set [export] dir in server.toml)"; `ck consolidate revert 1` with no tty → exit 2, "needs the owner password typed at a terminal ... nothing changed"; run 1 set to failed with `redos` 3 in the temp db, then `ck jobs retry 1` → "job 1 queued", the job pending with `redos` 0; with a worker run (dummy provider at a dead localhost port, nothing to review, so no model call) → "change 1 ... \"Q3 freeze\" v1→v2: expire: the record's validity window has passed [...]"; `ck consolidate revert 1` with the password over a pty → "reverted <id> to version 3 (change 1)", and the report shows "(reverted at ...)"
Verify: 3 rounds (rerun from step 2 after the earlier findings-remain at 5b73588; an earlier check ran 3 rounds; round 3 is a focused orchestrator re-verify of the two decided open items), Claude Opus 5.5 + Codex sol — "Verdict: fixes 5 and 6 are correctly addressed; this focused re-verification passes."

## Fixed
This check (r1 = a full Codex pass at d15a190 covering the six commits no reviewer had seen; r2 = re-verify at 96b6971):
- 4abfdd3 — C4 settle: a loaded group counts against the share even when skipped (earlier r3 #1); confirmed by r1, its test catches the regression
- 18f783d — D18: `ck consolidate` on a failed run resets `redos` (builder; confirmed by r1)
- d443750 — D18: `ck jobs retry` (and the web retry action) on a failed run resets `redos` too; it reset `rejudges` and left one parse attempt (own review; confirmed by r1; driven in Run)
- 5fe5199 — D16: a refused per-change revert leaves the record's open repo checks open (builder; confirmed by r1)
- 7ffd845 — C4 replay: a replayed batch is checked against the claiming provider's `max_input_chars` and rewound when it does not fit (builder; confirmed by r1)
- f22f042 — D13: `query_candidate_lists` lets the test assert the per-search bound (builder; confirmed by r1)
- ea6068f — C4 settle: a side's stored status is read before it is loaded, so archived or outdated losers linked to a group are never loaded outside the share (r1 #1 Major)
- 7466db3 — C4 review packing: records are packed first and summaries take the room left, so a record that fits alone is never skipped (r1 #2 Major)
- 930d9bc — D6/D13: a recompute that rewinds `next_answer` drops the earlier answers and gaps of the re-asked queries, so a query cannot alias two records or be both aliased and a gap (r1 #3 Major)
- f9e8cba — D7/D16: consolidation and repo-check changes log the fingerprint of the stored (normalized) version, so a settle at a sub-second evidence time can be reverted (r1 #4 Major)
- a572828 — S3: tests for a record edited past `MAX_RECOMPUTES` (a conflict; the rest applies) and a source-only change (no recompute; the source kept) (r1 #7 Minor)
- d15a190, 96b6971 — the plan's `## Changes after build` lines for the above
Earlier check (kept):
- 9de8e2b — C5 verify: a contradicted check ending in `conflict` keeps `valid_until`; `outdated` cuts it to the earlier of the old window and the commit time (own review)
- 8bac1ba — C7: a schedule turned on (or export configured) after a start gets its next slot (r1 #4)
- febf2df — C3: each review and answer item is packed once (r1 #2)
- 95863cc, f5de1d1 — D13/C4: expand and answer batches are a prefix of the pending queries; the cursors move past packed queries only; every unanswered query is a gap (r1 #1, r2 #1)
- 6fa60ca, aa85a66 — C4: a record left out of a full review batch is reviewed in the next batch (r1 #3)
- 360ed5a — D8: settle groups hold current records only; archived or outdated sides never revive (r1 #5)
- 501756a — D6: a record changed between claim and review submit is reviewed again within `MAX_RECOMPUTES`, then reported as a conflict (r1 #6)
- 224672b — C3: check proposals may name a cut record (r1 #7)
- 980f407 — C9: web revert forms follow the store's guards (`Store::consolidation_revert_blocks`); revert notices are shown (r1 #8, #16)
- 5de50f2 — C4: unused and superseded sweep shares count examined records; superseded needs a superseder current in the run's working state (r1 #9 part, #11)
- 627a932, 29679a6 — D13: the query text and each phrasing are searched separately, each search bounded to ten records across scopes (r1 #10, r2 new #4)
- a8ff362 — R4: trivial and settle changes carry evidence (r1 #12)
- d5864ae — C4 step 9: answers may alias a `conflict` record; a non-current target becomes a gap with a note (r1 #17)
- 9610fb8, a716938 — C5 gather: an oversized blob is dropped as `binary`; no git call starts after the deadline (r1 #13, #14)
- 530cf29 — S6: the helper test gathers a crafted `gpgsig` default-branch commit (r1 #15)
- 71b2eae — C4 settle: frozen conflict records are left out before the scan limit and a full scan moves past its last id; a later group is explored only up to the share left (r1 #9 remainder, r2 #2, #3)
- 4abfdd3 — C4 settle: a loaded group counts against the share even when skipped because its representative is behind the cursor (earlier r3 #1; re-verified in this check's r1)
- f74b305, 90cb791, 31480fc, 5b73588 — formatting and the plan's `## Changes after build` lines

- 866bb9f — a supported or contradicted verify verdict with a missing or blank reason counts as unknown (r1 #6, decided by the orchestrator per R4)
- 5b315fd — `RunReportView.sweeps_unfinished` in the API, `ck consolidate report` (JSON and one text line) and the web run page (r1 #5, decided by the orchestrator per D21)
- 1499cc5 — test setup order in `repo_checks_confirm_only_the_default_branch` (the fake verify answer is registered before the worker runs)
- 02a5dd4 — the two decisions recorded in plan.md `## Changes after build`

## Pushed back
- Earlier r1 #9 (settle deferred groups and frozen IDs) — rarity and the plan's one-large-group allowance — conceded in the earlier r2; fixed in 71b2eae and 4abfdd3

## Open
- Minor — the answer packer cuts a later query's candidates to fit a partly full batch instead of deferring that query to the next batch, where it could keep all five — left as is on purpose by the orchestrator (a packing choice, not a contract gap)
- Nit — r2 test-strength notes (not findings): `a_recomputed_answer_batch_keeps_one_decision_per_query` does not cover a gap becoming an answer, and no test isolates the repo-check `written_fingerprint` call site (git commit times are whole seconds, so that path has no sub-second input today)
