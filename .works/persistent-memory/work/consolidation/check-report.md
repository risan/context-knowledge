# Consolidation, repo checks and server schedules — check

Status: fixed
Diff: main...ec233f72dd8de1166ab4e7607bcfdeab99a8ff5a
Contract: brief.md 6855f01a9f75d45ab7bc858d1838a1d1b1bc1365, plan.md d4354cace4d5b25708dc21fd638792d57c6a75cd
Suite: `timeout 50m systemd-run --user --scope --unit=ck-check-consol-rb3 -p MemoryMax=6G -p MemorySwapMax=0 env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0 at ec233f7; fmt and clippy clean; 1093 passed, 0 failed, 3 ignored (last line: "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s", doc-tests). Earlier runs this check: rb1 at aa82aa2 → 1085 passed, 0 failed; rb2 at 6f453ae → 1088 passed, 0 failed.
Run: the built `ck` (ec233f7's code) against a local `ck serve --listen 127.0.0.1:0` on a temp data dir, with temp HOME/XDG dirs (removed afterwards), `[embedding] model = "test-hash"` (ready, so claims ran under main's strict passage guard) and `[consolidation] every = "off"`: `ck add --global --valid-until 2026-10-21T00:00:00Z "Q3 freeze"` → v1; `ck consolidate` → "run 1 queued; a worker runs it (ck consolidate report 1)"; again → "run 1 is already pending"; `ck status` → "schedule consolidation: off", "schedule export: not configured (set [export] dir in server.toml)", "consolidation: run 1 pending ..."; `ck worker` (dummy provider at a dead localhost port, no model call) → exit 0, run 1 applied in the claim; `ck consolidate report 1` → "change 1 42kzdrvw0g \"Q3 freeze\" v1→v2: expire: the record's validity window has passed [...]"; `ck consolidate revert 1` with no tty → exit 2, "needs the owner password typed at a terminal ... nothing changed"; over a pty with the password → "reverted 42kzdrvw0g to version 3 (change 1)"; the report and `ck status` then show "(reverted at ...)"; `ck serve` stopped with SIGTERM, exit 0.
Verify: 2 rounds (re-check from step 2 after the rebase onto main @ dfda2b0: r1 = a full Codex pass at aa82aa2 with the main-interaction focus, r2 = re-verify at ec233f7), Claude Opus 5.5 + Codex sol — "Verdict: All nine requested fixes faithfully deliver the plan within this re-check's scope; no further change is required."

## Fixed
This check (after the rebase; r1 found 4 Major and 5 Minor; r2 confirmed all nine):
- b97787b — C4/D13 on main's prepared-passage path: with embeddings ready, a pending run's candidate searches hit the strict guard with `NotPrepared { job: None }`, so every HTTP and built-in claim failed with 500 while a run was pending (consolidation is claimed before extraction). Misses now name the run (`in_job`) and `job_passages` lists the run's record and query search texts (`consolidation::run_passages`); tests drive a whole run through `run_prepared` (own review, then r1 #1 Major)
- 302b9ca — C5 worker: a `preparing` answer to a gather submit resends the same evidence instead of dropping it until the lease expires; test `preparing_resends_the_gathered_evidence` (own review of aa82aa2, then r1 #3 Major)
- f4b38de — C3: a durable proposal citing one record under two handles is invalid (it wrote a duplicate `derived_from` link and failed the whole apply); `parse_answer` keeps one decision per query, conflicting decisions become a gap (r1 #2, #4 Major)
- ab51540 — C8/C9: CLI and web reports show a failed check as `failed at <step>: <last_error>`; the web run page offers the whole-run revert when any check is unfinished, not only when there are changes (r1 #5 part, #6 Minor)
- 59a6478 — tests: `repo_checks_confirm_only_the_default_branch` asserts on the parsed evidence; `apply_error_at_the_last_submit_fails_only_the_run`; `export_messages_are_cleaned` covers the `Ok` path (r1 #7, #8, #9 Minor)
- 6f453ae, ec233f7 — the plan's `## Changes after build` lines for the above
- aa82aa2 — (orchestrator, reviewed in r1) the repo-check submit path handles `HostError::Retry`; main's tests use `ClaimRequest { repos }` and `WorkerOptions { checks }`; the two conflict resolutions (`run_prepared` around both claim entry points; `test_state` keeps `schedules` and `semantic`) were judged correct by r1

Earlier checks (kept; SHAs after the rebase, old SHA in brackets):
- a775d07 [4abfdd3] — C4 settle: a loaded group counts against the share even when skipped
- 37f4cba [18f783d] — D18: `ck consolidate` on a failed run resets `redos`
- 62f9d2c [d443750] — D18: `ck jobs retry` (and the web retry) on a failed run resets `redos` too
- ca3ad31 [5fe5199] — D16: a refused per-change revert leaves the record's open repo checks open
- 6fcf244 [7ffd845] — C4 replay: a replayed batch is checked against the claiming provider's `max_input_chars`
- f277fba [f22f042] — D13: `query_candidate_lists` lets the test assert the per-search bound
- 1980d9b [ea6068f] — C4 settle: a side's stored status is read before it is loaded
- 459c034 [7466db3] — C4 review packing: records first, summaries in the room left
- f3e4ce2 [930d9bc] — D6/D13: a recompute that rewinds `next_answer` drops the earlier answers and gaps of the re-asked queries
- 9c98fba [f9e8cba] — D7/D16: changes log the fingerprint of the stored (normalized) version
- 901c6a2 [a572828] — S3: tests for the recompute limit and a source-only change
- 2bc5a18 [9de8e2b] — C5 verify: a contradicted check ending in `conflict` keeps `valid_until`; `outdated` cuts it
- 02ad4f0 [8bac1ba] — C7: a schedule turned on after a start gets its next slot
- 9ac696b [febf2df] — C3: each review and answer item is packed once
- f5a1608, e39bbde [95863cc, f5de1d1] — D13/C4: expand and answer batches are a prefix of the pending queries; every unanswered query is a gap
- d813ded, e0081eb [6fa60ca, aa85a66] — C4: a record left out of a full review batch is reviewed in the next batch
- 038fc3e [360ed5a] — D8: settle groups hold current records only
- 8ea2ad6 [501756a] — D6: a record changed between claim and review submit is reviewed again within `MAX_RECOMPUTES`
- ceff786 [224672b] — C3: check proposals may name a cut record
- 3f245b1 [980f407] — C9: web revert forms follow the store's guards; revert notices are shown
- 6a0d5ac [5de50f2] — C4: unused and superseded sweep shares count examined records; superseded needs a current superseder
- 7674ae2, d9131e9 [627a932, 29679a6] — D13: the query text and each phrasing are searched separately, each bounded across scopes
- 62ecb73 [a8ff362] — R4: trivial and settle changes carry evidence
- 6404eeb [d5864ae] — C4 step 9: answers may alias a `conflict` record; a non-current target becomes a gap
- 68d3267, 0326ff2 [9610fb8, a716938] — C5 gather: an oversized blob is dropped as `binary`; no git call starts after the deadline
- 51ba893 [530cf29] — S6: the helper test gathers a crafted `gpgsig` default-branch commit
- 0190af0 [71b2eae] — C4 settle: frozen conflict records are left out before the scan limit; at most one large group
- 4d08a70 [866bb9f] — a supported or contradicted verify verdict without a reason counts as unknown
- cf89189 [5b315fd] — `RunReportView.sweeps_unfinished` in the API, the CLI report and the web run page
- 83f43c7 [1499cc5] — test setup order in `repo_checks_confirm_only_the_default_branch`
- cc91714, 96c1726, 5dd9047, a25f628, 2ff9864, 4924643, 67cd682 [f74b305, 90cb791, 31480fc, 5b73588, d15a190, 96b6971, 02a5dd4] — formatting and the plan's `## Changes after build` lines

## Pushed back
- r1 #5 (part): `CheckView.reason` should carry the completed job's `stats.reason` — the plan's `CheckView` does not say it is the verify reason; the report lists each proposal with the reason it was made (AC4) and the verdict as `outcome` — conceded in r2
- r1 #1 (part): separate HTTP and `ServerHost` tests and a changed-head test — both entry points call the same `run_prepared` + `job_passages` the new test drives; a changed text is another miss named by the run, prepared in the next round, and the failed claim transaction rolls back — conceded in r2
- Earlier r1 #9 (settle deferred groups and frozen IDs) — conceded in an earlier round; fixed in 0190af0 and a775d07

## Open
- Minor — an unbound run's first claim lists no passages (bind is rolled back with the failed claim), so its misses are prepared one per `run_prepared` round, 8 per request: a first review scan of up to 20 records can take up to 3 `preparing` (503) retries, one poll interval each, and during them every worker's claim gets the same 503 because consolidation is claimed before extraction. It converges (prepared passages are kept per job); listing bind's records read-only would remove it — left open as a design choice, not a contract gap
- Minor — the answer packer cuts a later query's candidates to fit a partly full batch instead of deferring that query to the next batch — left as is on purpose by the orchestrator (a packing choice, not a contract gap)
- Nit — earlier test-strength notes (not findings): `a_recomputed_answer_batch_keeps_one_decision_per_query` does not cover a gap becoming an answer, and no test isolates the repo-check `written_fingerprint` call site
