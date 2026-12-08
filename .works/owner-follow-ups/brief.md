# Owner follow-ups after the Context Knowledge build

Status: ready
Type: feature
Route: bounded-change — five small, related changes to one binary, specifiable and plannable as one PR
Next: draft-plan
Scout: scout-context-knowledge.md

## Request
Owner decisions on 2026-12-08, after all eight children merged (PRs #1–#9):
- Keyword-only notice: "Yeah let's do that notice message thing."
- Consolidation start delay (every worker gets `preparing` 503s while a new run binds): "Of course we need to fix this."
- Search eval: "Let's write a v2 question set."
- Answer packer cutting a query's candidates: "Just make sure nothing is lost."
- Verify verdict without a reason: "yes it needs to give reason" (keep current behavior).
- Store error on submit: "yes make sure nothing lost, but maybe add logaritmic wait period, and just stop and warning after some time?"

## Goal
The owner can tell when search is running keyword-only and why; a new consolidation run no longer stalls every worker; search quality is measured on a stricter question set; and no consolidation question or job result silently disappears or loops forever.

## Target
- `/home/risan/code/context-knowledge` — the `ck` binary (main @ b0c2a63).
- Pattern to follow: `src/web/view.rs::layout` notice slot (`p class="notice"`); `src/store/consolidation.rs::bind` (DB read-only) with `run_passages`; `src/consolidate/prompt.rs::pack_queries` expand branch ("a batch is always a prefix"); `src/store/jobs.rs::set_failed` / `backoff_seconds` failure path; `eval/questions.toml` format.

## Requirements
- R1 — Keyword-only notice: when a web search (`GET /records?q=…`) ran without the meaning model (`fallback == true`), the page shows one notice line above the results saying the results are keyword-only and why, using the server's existing reason. While the index is being built, the notice also shows progress as indexed and pending counts from the same numbers `ck status` prints. When search used the model, no notice appears.
- R2 — No start stall: when a consolidation run is pending and the embedding model is ready, the request that first claims it prepares the passages its first batch needs within that request, so workers do not receive repeated `preparing` (503) answers for it. A `preparing` answer is still allowed when preparation genuinely exceeds the request's prepare budget (15 s), and then the next request resumes without repeating finished work.
- R3 — v2 question set: a new eval question set, version 2, over the existing v1 fixture records:
  - at least 12 cross-language paraphrased questions (Indonesian, Spanish and German; each records which language it is in), and at least 30 paraphrased questions in total;
  - paraphrased questions reuse no word of their expected record's title or aliases (stop words aside);
  - every question is marked TUNE or HOLD in the file, with at least 15 HOLD paraphrased questions;
  - the HOLD paraphrased questions are newly written and were never used in a real-model run or tuning; reused v1 questions may only be TUNE; this provenance is recorded in the file before the first v2 run;
  - the same per-type minimums and validation rules as v1.
  - a deterministic word rule decides "reuses no word": Unicode lowercase, split on non-letters/digits, accents kept, with explicit, frozen stop-word lists for English, Indonesian, Spanish and German; the rule applies to v2 only.
  `ck eval` runs v2 by default and can still run v1 on request, so earlier results stay reproducible. The report header names the set version. The v1 files stay unchanged (D20 of hybrid-search). v2's questions, expected answers, language labels and TUNE/HOLD marks are committed before any real-model run of v2; afterwards a question changes only to correct a factual error, recorded with its remeasurement. Scoring, the four gates and exit behavior stay as they are.
- R4 — No lost questions: in a consolidation answer batch, a zero-result query is either asked with all its candidates (up to the existing 5) or deferred whole to the next batch. Its candidates are cut only when it is alone in an otherwise empty batch and still does not fit; the run report then says how many candidates were left out for that query. A deferred query is asked later in the same run.
- R5 — Verify verdict without a reason: unchanged; it counts as unknown and changes nothing.
- R6 — Submit store errors stop safely: when the server cannot save a submitted step result because of a store error (anything other than lease lost, not found or `preparing`), the job takes the existing failure path: its failure count rises, its last error is recorded, and it retries automatically after the existing growing wait: for automatically retried job types, failures 1–5 schedule waits of 1, 4, 16, 64 and 256 minutes; failure 6 leaves the job `failed` with no automatic retry. An unsuccessful submit rolls back all of that submit's record, link and progress changes before the failure is recorded against the original lease; work committed by earlier steps stays. This holds for both the HTTP submit and the built-in worker. Failure handling applies only to errors escaping the whole preparation-and-submit operation: a recoverable `NotPrepared` passage miss stays internal preparation control flow and never counts as a failure or clears the lease, and a submit answered `preparing` keeps its lease and progress so the same result can be resent. `ck status` shows it with the error and the `ck jobs retry <id>` hint, and a manual retry runs it again from its kept inputs. The worker reports the error and goes on.

## Interfaces and data
- Web `GET /records?q=…`: adds a notice line (R1). No API change: `SearchResponse.fallback` / `fallback_reason` keep their shape.
- `ck eval`: a way to pick the question set (v1 or v2); default v2. Report header `ck eval: fixture v1 (146 records), questions v2 (N)`.
- `eval/` gains a v2 question file; v1 files unchanged.
- No schema migration is expected; job columns `failures`, `last_error`, `retry_at` are reused.

## Edge cases and failures
- Search with no words the model knows (`fallback_reason` "the query has no words the embedding model knows") → the notice shows that reason; no progress counts.
- Embeddings turned off by config → notice says turned off.
- Store error on submit while the job's lease is already lost or the job is gone → no failure is recorded (lease_lost / not found keep their current answers).
- Store error on submit for a consolidation run → failed with the error and no backoff retry (`retry_at` stays NULL). D18 of consolidation is kept: the next configured schedule slot, `ck consolidate`, or `ck jobs retry` resumes the same failed run. The sixth-failure terminal stop applies only to job types with failure backoff.
- The failure write itself fails → the job stays `running` and is released when its lease expires, as today; the server logs both errors.
- A query alone in an empty answer batch whose single candidate still does not fit → reported as a gap, as today.

## Must not change
- `ck search --json` key set and `fallback`/`fallback_reason` values — `tests/cli_read.rs:270-295`, `tests/hybrid_search.rs:84-105`.
- Web search ranking and match labels equal `ck search` — `tests/web.rs:585,642`.
- Reason strings — `src/embedding/mod.rs::query_reasons_per_state`.
- A claim answered `preparing` creates no lease and leaves the job, its attempts and progress unchanged — `src/server/jobs.rs:787-835`.
- Per-job prepared passages and the strict passage guard — `src/store/jobs.rs:4500-4581`, `src/store/consolidation/tests.rs:4167`.
- Failure backoff 1/4/16/64/256 minutes and limit 5; consolidation runs have no backoff retry and the next schedule slot resumes a failed run (consolidation D18) — `src/store/jobs.rs:2815-2872`, `src/server/schedule.rs:128`, `src/store/consolidation.rs:147`, `README.md:380-383`.
- `lease_lost` (409) means the result is discarded with no retry — `src/worker.rs`.
- Verify without a reason is unknown — `src/consolidate/answer.rs:975`.
- Eval v1 files and the gate thresholds (85%) — `eval/questions.toml`, `src/eval/mod.rs:442`.
- `ck bench prepare` and `ck bench run` keep using questions v1 (filler vocabulary, session input, search workload, worker input); only `ck eval` defaults to v2 — `src/bench.rs:73,668`.
- Stale-answer recomputation and lease replay in consolidation runs — `src/store/consolidation.rs:1999-2015`, consolidation plan D13.
- Preparation runs inference outside the store lock and database transaction — `src/server/jobs.rs:80`.
- Fusion constants and the embedding model — hybrid-search plan Amendment 1.

## Acceptance criteria
- [ ] AC1 [R1] — With embeddings turned off, a web search page shows one notice saying results are keyword-only because embeddings are turned off; with a ready test model, the same search shows no notice.
- [ ] AC2 [R1] — With a paused or controlled indexing fixture, the notice shows the indexing reason with the indexed and pending values from the same counting sources as `/status`, verified equal while those values stay fixed.
- [ ] AC3 [R2] — With a ready model and a pending run whose eligible review work needs more than eight distinct unprepared passages, all preparable within the budget, the first HTTP claim returns the review step with zero `preparing` answers. A second fixture's first review batch is preparable within one budget but its later batches need more budgets: the first claim still returns the review step with no `preparing` answer, and preparing later batches does not delay it.
- [ ] AC4 [R2] — When preparation exceeds the prepare budget, the claim answers `preparing` and creates no lease; preparation needing several budgets resumes across requests and eventually returns the step, without repeating finished preparation while the cache and model are unchanged. Inference stays outside the store lock and database transaction.
- [ ] AC5 [R3] — The word rule has tests for case, punctuation and accented text. `ck eval` prints `questions v2`, and `ck eval` with the v1 option prints `questions v1` with v1's results unchanged; the v2 file validates (per-type minimums, ≥12 cross-language with a language each, ≥30 paraphrased, ≥15 HOLD paraphrased, no title/alias word reused in a paraphrase).
- [ ] AC6 [R3] — The v2 file is committed before its first real-model run. The v2 result with the real multilingual-e5-small model is measured once and recorded in the build report (overall, paraphrased, cross-language, TUNE and HOLD hit@5); a missed gate is reported to the owner, not tuned away.
- [ ] AC7 [R4] — A batch where a later query's full candidate list does not fit defers that query whole; the next batch asks it with all its candidates. Packing never advances past a deferred query. Lease replay and stale-answer recomputation still work, and when the run completes each bound query has exactly one final answer or gap; a regression test covers deferral followed by stale-answer recomputation.
- [ ] AC8 [R4] — A query alone in an empty batch that does not fit with all candidates is asked with fewer, and the run report states how many candidates were left out.
- [ ] AC9 [R5] — The existing test `verify_without_a_reason_changes_nothing` still passes.
- [ ] AC10a [R6] — A store error injected after a domain write in a submit leaves none of that submit's record, link or progress changes, records the failure against the original lease, and a later retry completes without duplicate effects; checked through both the HTTP submit and the built-in worker.
- [ ] AC10 [R6] — An injected store error on submit marks the job failed with that error, `failures` 1 and `retry_at` one minute later; the job runs again after the wait; after the sixth failure it stays failed with no `retry_at`, `ck status` shows the error and `ck jobs retry <id>`, and that retry completes the job.
- [ ] AC13 [R6] — A passage miss forced during submit is recovered by preparation, or answered `preparing` and then completed by a resend, with no failure counted and the lease kept.
- [ ] AC12 [R6] — A consolidation run failed by a submit store error has no `retry_at`; the next schedule slot resumes the same run (D18).
- [ ] AC11 [R6] — The worker with `--follow` reports the submit error and keeps running; without `--follow` it exits non-zero with the error.

## Out of scope
- `ck search` text output does not gain a fallback line (the owner asked for the web page; `--json` and `ck status` already carry it).
- A worker that dies or loses its lease without submitting is still released at lease expiry with no failure counted.
- Changing the model, fusion constants, gate thresholds or the fixture records.
- Question sets drawn from the owner's real searches (a later follow-up; the build cannot read the real knowledge base).

## Assumptions
- "Logarithmic wait period" means a wait that grows each time; the existing 1/4/16/64/256-minute backoff is that — `src/store/jobs.rs:214`.
- "Stop and warning after some time" is the existing retry limit (5) with `ck status`'s failed line — `src/cli/output.rs:391-405`.

## Questions
- Q1 [RESOLVED] — Show the keyword-only notice on the web search page? — Decision: yes (owner, 2026-12-08).
- Q2 [RESOLVED] — Fix the consolidation start stall? — Decision: yes (owner).
- Q3 [RESOLVED] — Write a v2 question set? — Decision: yes (owner).
- Q4 [RESOLVED] — Packer: cut or defer? — Decision: nothing lost — defer (owner: "make sure nothing is lost").
- Q5 [RESOLVED] — Verify verdict without a reason? — Decision: keep as unknown (owner: "it needs to give reason").
- Q6 [RESOLVED] — Submit store errors? — Decision: growing wait, then stop with a warning, nothing lost (owner).
