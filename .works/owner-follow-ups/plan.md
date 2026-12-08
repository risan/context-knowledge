# Owner follow-ups after the Context Knowledge build — plan

Status: ready
Contract: brief.md
Scout: scout-context-knowledge.md
Review: converged — 2 rounds (round 1: 1 Major accepted; round 2: no new findings)

## Approach
Five small changes to the `ck` binary, built riskiest first. R6 wraps the result
of the existing `run_prepared` submit in one server-side function that records a
store error with the existing `fail_step` (fresh transaction, lease check,
`set_failed` backoff), so both the HTTP submit and the built-in worker take the
current failure path; tests inject the store error with a SQLite trigger, the
pattern `apply_error_at_the_last_submit_fails_only_the_run` already uses. R2
makes `run_passages` bind an unbound run read-only (the brief's pattern) and list
only what the next claim searches, so one request prepares the first review
batch. R4 changes only the Answer branch of `pack_queries` to defer a query that
does not fit whole, mirroring the Expand branch's prefix rule, and reports a cut
through the run's notes. R1 adds one `p class="notice"` line to the web search
page from the response's existing reason and the `/status` counts. R3 adds a
second compiled-in question file with per-question split, origin and language
fields, a frozen word rule, v2-only validation, and a `--questions` flag; v1 and
`ck bench` stay as they are. The real-model v2 measurement is a post-build Step
for the orchestrator.

## Decisions
- D1 — R6 lives in a new `fail_on_store_error(store, job, lease, settings,
  result)` in `src/server/jobs.rs`, applied to the result of `run_prepared` by
  both `submit` (HTTP) and `ServerHost::submit` — the brief counts only errors
  escaping the whole preparation-and-submit operation, and `run_prepared` is that
  operation; rejected: handling inside `Store::submit_step` (cannot see errors
  from `submit_passages` or the 8-round limit) and inside the step closure
  (would miss `list` errors and run while the strict guard is live).
- D2 — The failure is recorded with the existing `Store::fail_step(job, lease,
  error, settings, now)` after `run_prepared` returned, so `submit_step`'s
  transaction has already rolled back and `set_failed` runs in a fresh one
  (`failure_event_rolls_back_with_its_transaction` pins why it must). Its lease
  check means a lease lost in between records nothing: `fail_on_store_error`
  then answers that `LeaseLost`/`NotFound` instead (the worker discards the
  result, as for any lost lease). Any other `fail_step` error is logged together
  with the original error, which is answered as D3 maps it; the job stays
  `running` until its lease expires (brief edge case). Rejected: a new store
  method duplicating `fail_step`.
- D3 — An error that takes the failure path is answered as
  `StoreError::Data(<original message>)`, whether or not recording the failure
  succeeded, so the HTTP answer is always `500 store_error` with the original
  text and the built-in host gets `HostError::Failed`; the worker keeps its
  current handling: report and go on with `--follow`, exit `2` without it
  (AC11). The global `From<StoreError> for ApiError` stays as it is for other
  routes. Without this, a `VersionConflict` would answer `409`, which the client
  and worker read as a lost lease (`src/client.rs:316`, `src/worker.rs:29`), and
  `Invalid`/`Busy` would answer `400`/`503`. Rejected: answering `200` with a
  failed `StepOutcome` (a worker without `--follow` would carry on).
- D4 — Every `StoreError` escaping a submit fails the job except `LeaseLost`,
  `NotFound`, `Preparing` and `NotPrepared { .. }` (both forms; a passage miss is
  preparation control flow, R6). `Busy`, `Invalid`, `VersionConflict`, `Sqlite`
  and `Data` all fail it — the brief's "anything other than lease lost, not found
  or preparing". The predicate is a private `fails_the_job(&StoreError) -> bool`.
- D5 — Store errors are injected in tests with a trigger
  `BEFORE UPDATE OF state ON jobs WHEN <the step's end state> BEGIN SELECT
  RAISE(ABORT, 'injected store error'); END`: it fires after the submit's record,
  link, summary and session writes (the final job update comes last,
  `src/store/jobs.rs:587-612`, `:935-960`), lets `set_failed`'s `failed` update
  through, reaches the CLI end to end, and needs no production seam. File-backed
  stores use a persistent trigger from a second `rusqlite::Connection`; in-memory
  stores use `CREATE TEMP TRIGGER` on `store.conn`. Rejected: a `cfg(test)` fault
  hook in `submit_step` (cannot reach the `ck worker` binary tests).
- D6 — R2: `run_passages` clones the stored progress, calls `bind` on the clone
  when `!bound` (read-only, `src/store/consolidation.rs:720`), and lists only what
  the next claim searches: while records remain, the record texts of
  `records[next_record .. next_record + MAX_BATCH_ITEMS]` (exactly the window
  `review_pack` scans, `:1170-1176`); once every record is reviewed, every query
  from `next_answer` with its phrasings (as today). Rejected: persisting the bind
  before preparing (a `preparing` answer would change progress — Must not change)
  and listing every remaining record (the first request would prepare later
  batches, against AC3's second fixture).
- D7 — `Store::job_passages` gains `now: Timestamp` (passed through to the
  read-only `bind`, which uses it for the frozen-record cutoff), so the list sees
  the same records the claim binds, also in tests with fixed clocks; rejected:
  `model::now()` inside `run_passages` (a fixed-clock test would bind a
  different set).
- D8 — R4: in `pack_queries`' Answer branch, a query is added with all its
  candidates (up to `QUERY_CANDIDATES`) when that fits; otherwise, if the batch
  already holds a query, the batch ends there (the query is deferred whole and
  the batch stays a prefix); only a query that is first in an empty batch is cut,
  one candidate at a time, and `QueryPack` reports it as `cut:
  Option<CutQuery>` (new; `CutQuery { query, asked, total }`). A cut query may be
  followed by later queries that fit whole. `claim_consolidation` turns a cut
  into one run note, skipped when the same text is already in `progress.notes`
  and pushed even when `MAX_NOTES` is reached (cuts are bounded by
  `MAX_RUN_QUERIES`, and R4 requires the report to say it). Rejected: a new
  report field (report schema, docs and both views would change for one line).
- D9 — R1: the web `list` handler builds the notice from
  `response.fallback` / `response.fallback_reason`; only when
  `state.semantic.state() == EngineState::Indexing` it adds counts from
  `store.embedding_pending()` and `state.semantic.status(pending)` — the same
  sources `routes::status` uses (`src/server/routes.rs:37-38`). It is rendered by
  `list_page` from a new `ListState.keyword_only: Option<&str>` field as
  `p class="notice"` right before the results. Text: `Results are keyword-only:
  {reason}.`, while indexing `Results are keyword-only: {reason} ({indexed}
  indexed, {pending} pending).` Rejected: the `layout` notice slot (it takes the
  static `Notice` enum) and adding counts to `SearchResponse` (API change).
- D10 — R3 files and selection: `eval/questions-v2.toml` (new), compiled in like
  v1; `questions()` keeps returning v1 (so `ck bench` is untouched) and
  `questions_v2()` (new) loads v2; `eval::run` takes the set to run; `ck eval
  --questions v1|v2` (default `v2`, any other value exits `2`). `Question` gains
  optional `split`, `origin` and `lang`; v1 has none of them. Rejected:
  replacing the v1 `include_str!` (breaks reproducibility and `ck bench`).
- D11 — Word rule in `src/eval/words.rs` (new): `words(text)` = Unicode
  `to_lowercase`, split on every char that is not `char::is_alphanumeric`, empty
  pieces dropped, no accent folding (text is written precomposed). A paraphrase
  reuses a word when it appears in the words of its expected record's title or
  aliases and is not in the stop-word list of the question's own `lang`.
  Rejected: one union list (a German "die" would hide the English word "die").
- D12 — "Cross-language" = a paraphrased question whose `lang` differs from its
  record's language. Every fixture record is English except `r000000020`
  (Indonesian); since fixture v1 is frozen, that one exception is a constant in
  `src/eval/mod.rs`, pinned by a test. The ≥12 rule counts cross-language
  questions written in `id`, `es` or `de`, and needs each of the three at least
  once.
- D13 — Provenance is checked, not just stated: `origin = "v1"` needs a v1
  question with the same type, text, expect and repo, and `split = "tune"`;
  `origin = "new"` must match no v1 question. So a HOLD question is always new.
- D14 — For a v2 set, the report adds three rows after `all`, over paraphrased
  questions only: `paraphrased tune`, `paraphrased hold`, `cross-language`
  (same columns). v1 output stays byte-identical; scoring, gates and exit codes
  are unchanged. Rejected: TUNE/HOLD over all types (every non-paraphrased
  question is a reused v1 TUNE question, so the rows would mostly repeat `all`).
- D15 — The real-model run is an `#[ignore]` test written in S8 and run by the
  orchestrator in S10; it prints both reports and also asserts that v1 on the
  real model reproduces the table in
  `.works/persistent-memory/work/hybrid-search/build-report.md` (v1 results
  unchanged).

## Tests
- Command: `cargo test -j 2 -- --test-threads=2` (the command every earlier
  build report used). Filtered runs: `cargo test -j 2 --lib <filter> --
  --test-threads=2` and `cargo test -j 2 --test <file> <filter> --
  --test-threads=2`.
- Lint: `cargo clippy -j 2 --all-targets -- -D warnings` and `cargo fmt --check`.
- Builder sandbox: `-j 2`, at most 2 test threads, no network except crates, no
  model download, never run the real model. Code style: braces on all control
  flow, an empty line after a block, comments only for a non-obvious why.

## Steps

### S1 — Submit store errors take the failure path [AC10a, AC10, AC12, AC13]
- Tests first, `src/server/jobs.rs` `mod tests` (file-backed stores, as the
  existing tests there). New helpers in the test module:
  `inject_submit_error(path, states: &str)` creates the D5 trigger named
  `inject_submit_error` with `WHEN NEW.state IN (<states>)` through
  `rusqlite::Connection::open(path)`; `clear_submit_error(path)` runs `DROP
  TRIGGER IF EXISTS inject_submit_error`; `failure_row(path, id) -> (String,
  i64, Option<String>, Option<String>, Option<String>)` reads `state, failures,
  last_error, retry_at, lease`; `domain_snapshot(path, job) -> (i64, i64, i64,
  i64, i64, i64, String, String)` reads `COUNT(*)` of `records`,
  `record_versions`, `links`, `session_summaries`, `embed_queue`,
  `SUM(extracted_turns)` of `sessions`, and the job's `step` and `progress`;
  `failure_events(path) -> i64` reads `job_failure_events.count` (id 1).
  - `submit_store_errors_fail_the_job_except_lease_lookup_and_preparation`:
    `fails_the_job` is false for `LeaseLost`, `NotFound`, `Preparing`,
    `NotPrepared { job: Some(1), .. }` and `NotPrepared { job: None, .. }`, true
    for `Sqlite(rusqlite::Error::QueryReturnedNoRows)`, `Data`, `Busy`,
    `Invalid` and `VersionConflict` (D4).
  - `http_submit_store_error_rolls_back_and_fails_on_the_lease`:
    `last_extract_lease`, `state_with(store, Semantic::with_embedder(TestHash),
    PREPARE_BUDGET)`; snapshot and failure-event count before;
    `inject_submit_error(path, "'done'")`; `submit(..)` with `extract_output(1)`
    answers status 500, error `store_error`, message containing `injected store
    error`; `domain_snapshot` is unchanged; `failure_row` is `failed`, failures
    1, last error containing `injected store error`, lease `None`, and
    `retry_at` parsed as a `Timestamp` lies between `crate::model::now()` taken
    before the submit + 60 s and taken after it + 60 s (`now()` rounds to whole
    seconds, monotonically); failure events rose by exactly 1. Then
    `clear_submit_error`, `job_tick(settings, retry_at)` reports `requeued ==
    1`, `claim_step("setup", .., retry_at)` gives a new lease, and `submit` with
    the same output answers `Done`; records count is 1, `session_summaries` is
    1, `extracted_turns` moved once (no duplicate effects).
  - `builtin_submit_store_error_rolls_back_and_fails_on_the_lease`: the same
    through `ServerHost { store: Arc::clone(&state.store), settings }`:
    `host.submit` is `Err(HostError::Failed(m))` with `m` containing `injected
    store error`; same rollback and failure assertions; after
    `clear_submit_error` and the tick, `host.claim(..)` and `host.submit(..)`
    finish the job with one record.
  - `submit_store_errors_back_off_then_wait_for_a_manual_retry`: `ServerHost`
    with the trigger kept; six rounds of `host.claim` + `host.submit`. After
    failure `k` in 1..=5, failures is `k` and `retry_at` lies between
    `model::now()` before and after `host.submit`, each plus
    `backoff_seconds(k)` seconds (60, 240, 960, 3 840, 15 360); then
    `job_tick(settings, retry_at)` requeues it.
    After the sixth: failures 6, `retry_at` `None`, `job_tick` a year later
    requeues nothing, and `crate::cli::output::jobs_text(&jobs_status(..))`
    contains `: injected store error (attempts 6; ck jobs retry {job})`. Then
    `retry_job(job, now)`, `clear_submit_error`, `host.claim` + `host.submit`
    answer `Done`.
  - `failing_submit_errors_answer_500_store_error`: for each of
    `VersionConflict { id: "abcdefghjk", current_version: 2 }`,
    `Invalid("bad output")` and `Busy("database is locked")`, on a fresh
    `last_extract_lease` store: `fail_on_store_error(&state.store, job, &lease,
    &settings, Err(that error))` returns `Err(StoreError::Data(m))` with `m ==
    that error's to_string()`; `ApiError::from` it has status 500 and error
    `store_error`; `failure_row` is `failed` with failures 1. (The existing
    `crate::worker::tests::preparing_is_a_retry` already shows a 500 reaches the
    worker as `HostError::Failed`, not a lost lease.)
  - `a_lost_lease_or_missing_job_records_no_failure`: with the trigger set,
    `submit` with lease `"wrong lease"` answers 409 `lease_lost`, and job 999
    answers 404 `not_found`; `failure_row(job)` is still `running`, failures 0,
    the original lease; failure events unchanged.
  - `a_failed_failure_write_leaves_the_job_running`:
    `inject_submit_error(path, "'done', 'failed'")`; `submit` answers 500 with
    `injected store error`; `failure_row` is `running`, failures 0, the original
    lease; `domain_snapshot` unchanged.
  - `a_forced_passage_miss_in_submit_is_recovered_without_a_failure`: store with
    a `TestHash` semantic; `fail_on_store_error(&state.store, job, &lease,
    &settings, run_prepared(&state.store, None, Some(job), |_, _|
    Ok(Vec::new()), |store| store.submit_step(job, &lease, &output, &settings,
    model::now())))` is `Ok` with state `Done` (the empty list forces a
    `NotPrepared` miss that `run_prepared` recovers); failures 0, `last_error`
    `None`.
  - Extend `submit_answers_preparing_and_the_resend_finishes`: after the
    `preparing` answer, `failure_row` is `running`, failures 0, lease unchanged;
    after the resend, failures 0.
- Tests first, `src/store/consolidation/tests.rs`:
  - `a_run_failed_by_a_submit_store_error_resumes_at_its_schedule_slot`
    (AC12): in-memory store, `ac1_fixture` plus the zero-result query
    `shipping frequency` (inserted as in
    `a_run_with_embeddings_ready_completes_through_the_prepared_path`, so the
    review submit ends in `set_pending(.., "expand")`; without a query it is the
    run's last submit, whose apply runs inside `apply_with_savepoint` and fails
    the run by itself, `src/store/consolidation.rs:3197`),
    `start_consolidation(Manual, 90, t_run())`; `CREATE TEMP TRIGGER inject_submit_error BEFORE UPDATE OF state
    ON jobs WHEN OLD.state = 'running' AND NEW.state = 'pending' BEGIN SELECT
    RAISE(ABORT, 'injected store error'); END` on `store.conn`; move the store
    into `crate::server::jobs::ServerHost` (settings `settings()`); `host.claim`
    returns the `review` step; `host.submit` with `"{}"` is
    `Err(HostError::Failed(_))`; `run_state` is `failed` with the injected
    error; `retry_at` is NULL; `job_tick(settings, now + 1 day)` leaves it
    `failed`. Drop the trigger; `start_consolidation(Trigger::Schedule, 90, now)`
    returns `(run, StartOutcome::Retried)`; the next `host.claim` is `review`
    with the same prompt as the failed step (kept batch); answering `"{}"` to
    every later step until `host.claim` is `None` leaves `run_state` `done`.
- Change: `src/server/jobs.rs` — add `fn fails_the_job(error: &StoreError) ->
  bool` and `pub(crate) fn fail_on_store_error(store:
  &std::sync::Mutex<Store>, job: i64, lease: &str, settings: &JobSettings,
  result: Result<StepOutcome, StoreError>) -> Result<StepOutcome, StoreError>`
  (D1–D4): `Ok` and non-failing errors pass through; otherwise lock the store
  and call `fail_step(job, lease, &error.to_string(), settings, model::now())`;
  `Ok(_)` → `Err(StoreError::Data(error.to_string()))` (D3);
  `Err(LeaseLost | NotFound)` → `eprintln!` the original error and return that
  lease answer; any other `Err(failure)` → `eprintln!("ck serve: job {job}: the
  submit failed ({error}) and recording the failure failed too ({failure})")`
  and `Err(StoreError::Data(error.to_string()))`. In `submit` (HTTP) and
  `ServerHost::submit`, pass `run_prepared(..)`'s result through it (`settings`
  is `state.jobs` / `self.settings`). Import `JobSettings` and `StepOutcome` as
  needed.
- Verify: `cargo test -j 2 --lib server::jobs -- --test-threads=2` and
  `cargo test -j 2 --lib store::consolidation -- --test-threads=2` → green;
  `cargo test -j 2 --lib store::jobs -- --test-threads=2` → green (backoff
  tests `src/store/jobs.rs:2815-2872` and
  `failure_event_rolls_back_with_its_transaction` unchanged).

### S2 — The `ck worker` sees the failure end to end [AC11, AC10, AC10a]
Tests only: they fail on main (the job stays `running` and `ck status` shows no
failure) and pass on S1's code.
- Tests first, `tests/worker.rs` (new helpers `inject_submit_error(server)` and
  `clear_submit_error(server)` with `rusqlite::Connection::open(server.db_path())`,
  `busy_timeout` 5 s, the D5 trigger `WHEN NEW.state = 'done'`):
  - `worker_submit_store_error_fails_the_job_and_retry_finishes_it`:
    `PLAIN_CONFIG` server, `StubCli` claude answering
    `answer("store turn the ck server listens on port 7878")`, `seed_one`,
    `enqueue`, inject; `home.ck(&server, &["worker"], None)` exits `2` with
    stderr containing `injected store error`; `job_state(1)` is `Failed`;
    `server.store().job(1)` has failures 1 and a `retry_at`; records total 0;
    `ck status` stdout contains `failed 1 extraction claude s1: injected store
    error (attempts 1; retry at `. Then clear, `ck jobs retry 1` prints `job 1
    queued`, `ck worker` succeeds, the job is `Done` and records total is 1.
  - `follow_worker_reports_a_submit_store_error_and_keeps_running`: same setup;
    `ck worker --follow` under `run_with_timeout(.., 6)` is still running at
    the timeout, its stdout contains `injected store error`, and the job is
    `Failed` with a `retry_at`.
- Change: none.
- Verify: `cargo test -j 2 --test worker -- --test-threads=2` → green, including
  `follow_mode_keeps_running` and `provider_down_fails_then_retry_succeeds`.

### S3 — A new run's first claim prepares its first review batch [AC3, AC4]
- Tests first, `src/store/consolidation/tests.rs` (`#[tokio::test(flavor =
  "multi_thread", worker_threads = 2)]`, calling the real handlers
  `crate::server::jobs::{claim, submit}` with `crate::server::test_state`,
  `Extension(crate::server::Device { name: "worker".into() })` and a
  `ClaimRequest` offering `ProviderOffer { name: "p", max_input_chars: 100_000
  }`). New helper `run_with_records(store, count, now) -> (i64, Vec<String>)`:
  `count` records via `make_record` (titles `Review record {i:02}`, bodies
  `review body {i} about topic {i}`, `global`, `Unverified`), one `seed_input`
  session holding their ids in order, `start_consolidation(Manual, 90, now)`;
  returns the run id and each record's `crate::embedding::record_text(title,
  "", body)` in order.
  - `a_new_run_claims_its_first_review_batch_in_one_request`: in-memory store,
    `TestHash` semantic, 12 records; the first `claim` is `Ok` with step
    `review` for the run (no `preparing` answer) and its prompt contains all 12
    titles. Fails on main: 12 misses exceed the 8 rounds.
  - `later_review_batches_are_prepared_by_their_own_claims`: `GatedEmbedder`
    with 64 permits sent up front, 30 records; the first `claim` is `Ok`
    `review` and the texts received from the embedder are exactly `texts[..20]`
    (as a set, 20 of them); `submit` `"{}"` with its lease is `Ok`; the next
    `claim` is `Ok` `review` and the newly received texts are exactly
    `texts[20..]`. Fails on main (`preparing`) and fails a list-everything fix
    (30 texts on the first claim).
  - `a_first_claim_over_budget_resumes_without_embedding_twice`: file-backed
    store (`Store::open`), `GatedEmbedder`, 12 records, `state.prepare_budget =
    Duration::from_millis(200)`; read the run's `(state, lease, attempts,
    progress)` with a raw connection; spawn `claim`; wait for the first embedded
    text; meanwhile a `run_store` write (`create_record`) and a raw `BEGIN
    IMMEDIATE; COMMIT` both finish within 2 s (inference outside the store lock
    and transaction); sleep 300 ms, send one permit; the claim answers 503
    `preparing` with `1 of 12` in its message; the run row is unchanged (still
    `pending`, no lease, same attempts and progress). Send 11 permits; the next
    `claim` is `Ok` `review`; over both requests each of the 12 texts was
    embedded exactly once.
- Change: `src/store/consolidation.rs` — `run_passages(conn, row, now:
  Timestamp)` per D6 (clone progress; read-only `bind(conn, &mut progress, now,
  MAX_INPUT_JOBS, MAX_RUN_RECORDS)` when `!progress.bound`; record window, else
  queries); update its doc comment. `src/store/jobs.rs` —
  `job_passages(&self, job: i64, now: Timestamp)` passes `now` on (D7). Update
  every caller: `src/server/jobs.rs:167,260` (`model::now()`) and the tests at
  `src/server/jobs.rs:723-724`, `src/store/consolidation/tests.rs:4203,4270`,
  `src/store/corrections.rs:753`, `src/store/jobs.rs:4278,4291,4355,4417,4578`
  (the test's own clock where it has one, else `crate::model::now()`).
- Verify: `cargo test -j 2 --lib store:: -- --test-threads=2` and
  `cargo test -j 2 --lib server::jobs -- --test-threads=2` → green, including
  `a_run_with_embeddings_ready_completes_through_the_prepared_path`,
  `a_bound_run_lists_the_passages_its_next_claim_searches`,
  `job_passages_are_what_claim_embeds`, the strict-guard tests at
  `src/store/jobs.rs:4500-4581`, `claim_answers_preparing_without_a_lease` and
  `late_preparation_never_runs_the_step`.

### S4 — Answer batches defer a query instead of cutting it [AC7, AC8, AC9]
- Tests first, `src/consolidate/prompt.rs` `mod tests` (records built with the
  existing `record(id, title, body)` helper, bodies `"x".repeat(1_500)`, 15
  distinct 10-char ids, three queries of 5 records each):
  - `a_query_that_does_not_fit_whole_waits_for_the_next_batch`: `two` and
    `three` = prompt char counts of `pack_queries(Answer, &queries[..2] /
    &queries[..3], 1_000_000)`; `max = ANSWER_SYSTEM.chars().count() + 40 + (two
    + three) / 2`; `pack_queries(Answer, &queries, max)` has 2 items, 10
    handles, `cut` `None`; `pack_queries(Answer, &queries[2..], max)` has 1 item
    with 5 candidate handles and `cut` `None`. Fails on main (the third query is
    packed with fewer candidates).
  - `a_query_too_large_alone_is_cut_and_says_how_many`: `one` = prompt count of
    the first query alone at 1 000 000; `max = ANSWER_SYSTEM.chars().count() +
    40 + one - 1`; the pack has 1 item with 4 candidate handles and `cut ==
    Some(CutQuery { query: 0, asked: 4, total: 5 })` (the first tuple element
    is the query index passed in).
- Tests first, `src/store/consolidation/tests.rs` (8 records `Topic {i}` with
  body `format!("topicword {i} {}", "lorem ipsum dolor sit amet ".repeat(80))`
  cut to 1 500 chars, 8 zero-result queries `topicword question {i}`, as in
  `queries_left_out_of_a_full_answer_batch_are_asked_later`; at 1 500 chars
  three queries fill a 32 000-char batch and a fourth fits only cut):
  - `deferred_queries_are_asked_later_with_all_their_candidates`: `drive` with
    `"{}"` for expand and answers naming each query's first candidate; at least
    two answer steps; the asked texts in order are exactly `topicword question
    0..=7` (never past a deferred query); every query was asked with 5
    candidates; no gaps.
  - `a_deferred_query_survives_lease_replay_and_stale_recompute`: a manual loop
    with `claim_step`/`submit_step` at `t_run()`. After the first answer batch
    is submitted, edit the record chosen for `topicword question 0` (append `
    edited` to its body with `write_version`). Claim the second answer batch
    (it starts with the deferred `topicword question 3`), do not submit, claim
    again at `now + 121 s` (lease 2 × 60 s expired): the replayed prompt equals
    the first; every later claim and submit uses that later clock. Finish the
    run answering every query with its first candidate
    and `"{}"` elsewhere. Every submitted answer prompt asked each of its
    queries with 5 candidates; the stale answer caused a second answer pass;
    at the end, for each `i`, exactly one record has the alias `topicword
    question {i}` and the report has no gaps (one final decision per query).
  - `a_query_too_large_alone_is_reported_with_its_left_out_candidates`: 5
    records and one query; a custom loop with offers `ProviderOffer { name:
    "p", max_input_chars: 6_000 }`; the answer prompt holds `k` candidates with
    `1 <= k < 5`; after the run the report's notes contain `was asked with {k}
    of 5 candidates; {5 - k} left out`, and the query's alias is applied.
- Change: `src/consolidate/prompt.rs` — `#[derive(Clone, Copy, Debug,
  PartialEq, Eq)] pub struct CutQuery { pub query: usize, pub asked: usize, pub
  total: usize }` (new); `QueryPack.cut:
  Option<CutQuery>` (new, `None` for Expand); the Answer branch per D8: try all
  candidates; on a miss with `!batches.is_empty()` break; with an empty batch pop
  one candidate at a time until it fits (none fits: break, as today); set `cut`
  when fewer than `min(records.len(), QUERY_CANDIDATES)` were kept.
  `src/store/consolidation.rs::claim_consolidation` — after the Answer pack,
  for `pack.cut`, build `format!("query {:?} was asked with {} of {}
  candidates; {} left out to fit the prompt", progress.queries[cut.query].text,
  cut.asked, cut.total, cut.total - cut.asked)` and push it unless
  `progress.notes` already contains it (D8, no `MAX_NOTES` check).
- Verify: `cargo test -j 2 --lib consolidat -- --test-threads=2` → green,
  including `queries_left_out_of_a_full_answer_batch_are_asked_later`,
  `a_recomputed_answer_batch_keeps_one_decision_per_query`,
  `every_zero_result_query_is_expanded_and_answered_or_a_gap`,
  `a_replayed_batch_is_checked_against_the_smaller_provider`,
  `every_packed_item_appears_once` and (AC9)
  `verify_without_a_reason_changes_nothing`.

### S5 — Keyword-only notice on the web search page [AC1, AC2]
- Tests first, `src/web/records.rs` (new `#[cfg(test)] mod tests`, tokio
  multi-thread tests calling `list(State(state), Extension(WebSession {
  token_hash: String::new(), csrf: String::new() }), Query(ListQuery { q:
  Some(..), ..Default::default() }))` with `crate::server::test_state` and
  reading the body with `axum::body::to_bytes(response.into_body(),
  usize::MAX)`; three records `Deploy note {i}` created with
  `create_record`, semantic `Semantic::with_embedder(TestHash::new(&[]))` set
  on the store):
  - `indexing_notice_shows_the_status_counts` (AC2): `embed_pending(&semantic,
    1)` (1 indexed, 2 queued), then `semantic.set_state(EngineState::Indexing)`;
    no sync thread runs, so the values stay fixed. The `q=deploy` page contains
    exactly one `class="notice"`, and
    `crate::server::routes::status(State(state), Extension(Device { .. }))`
    reports state `Indexing` with `indexed` 1 and `pending` 2; the page
    contains `Results are keyword-only: the embedding index is being built
    ({indexed} indexed, {pending} pending).` built from those status values.
  - `a_query_without_known_words_gets_a_notice_without_counts`: model `Ready`,
    `q=!!!`; the page contains `Results are keyword-only: the query has no
    words the embedding model knows.` and no ` indexed, `.
  - `a_ready_model_shows_no_notice`: all records embedded, `Ready`,
    `q=deploy`; no `class="notice"`.
- Tests first, `tests/web.rs`:
  - `search_page_says_keyword_only_when_embeddings_are_off` (AC1):
    `start_with_config("[embedding]\nmodel = \"none\"\n")`,
    `ensure_owner_password`, seed two records, log in; `/records?q=deploy&all_repos=true`
    has exactly one `class="notice"` and contains `Results are keyword-only:
    embeddings are turned off`.
  - `search_page_has_no_notice_with_a_ready_model` (AC1): `test_hash_config`,
    seed, `wait_embedded`; the same search has no `class="notice"`.
- Change: `src/web/view.rs` — `ListState.keyword_only: Option<&'a str>` (new);
  `list_page` renders `p class="notice" { (text) }` immediately before the
  `@if let Some(hits) = state.hits` block. `src/web/records.rs::list` — build
  the text per D9 in the search branch (`run_store(&state, |store|
  store.embedding_pending())` only when indexing) and pass it; the browse
  branch passes `None`.
- Verify: `cargo test -j 2 --lib web:: -- --test-threads=2` and `cargo test
  -j 2 --test web -- --test-threads=2` → green, including
  `search_ranks_like_ck_search` and
  `search_with_a_ready_model_ranks_and_labels_like_ck_search`; `cargo test -j 2
  --test cli_read --test hybrid_search -- --test-threads=2` and `cargo test -j 2
  --lib query_reasons_per_state -- --test-threads=2` → green (JSON keys, fallback
  values and reason strings unchanged).

### S6 — The v2 word rule and validation [AC5]
- Baseline first, before any eval change: write `[embedding]\nmodel =
  "test-hash"\n` to a scratch `server.toml` and save the stdout of `cargo run -j
  2 -- eval --config <it>` to a scratch file (exit code 0 or 1 both fine). S8
  compares against it.
- Tests first, `src/eval/words.rs` (new, `mod words;` in `src/eval/mod.rs`):
  - `words_lowercase_and_split_on_non_letters`: `words("Deploy-Day, deploy!
    v2/8080")` is `["deploy", "day", "deploy", "v2", "8080"]`.
  - `words_keep_accents`: `words("¿Qué DÍA?")` is `["qué", "día"]`,
    `words("Größe über")` is `["größe", "über"]`; `reused_words("dia", Lang::Es,
    "Día", &[])` is empty.
  - `stop_words_of_the_question_language_are_ignored`: `reused_words("what is
    the deploy day", Lang::En, "The deploy", &[])` is `["deploy"]`;
    `reused_words("kapan rilis di prod", Lang::Id, "Rilis di prod", &[])` is
    `["prod", "rilis"]`.
  - `aliases_count_like_the_title`: `reused_words("when is the freeze",
    Lang::En, "Holiday window", &["deploy freeze".to_string()])` is
    `["freeze"]`.
  - `stop_word_lists_are_frozen`: list lengths are en 98, id 63, es 82, de 91,
    and every entry `e` satisfies `words(e) == [e]`.
- Tests first, `src/eval/mod.rs` `mod tests` (small sets built in code;
  `FixtureFile` parsed from `FIXTURE`):
  - `the_fixture_has_one_indonesian_record`: `r000000020`'s title is `Server
    staging dimatikan setiap akhir pekan` and `record_lang` gives `Lang::Id`
    for it and `Lang::En` for `r000000000`.
  - `v2_rules_need_split_and_origin`: a question without `split` fails with
    `has no split`; without `origin` with `has no origin`.
  - `v2_reused_v1_questions_are_tune_and_really_from_v1`: a copy of a v1
    question with `origin = v1`, `split = hold` fails with `must be tune`; a
    `v1` question whose text is not in v1 fails with `is not in questions v1`; a
    verbatim v1 question marked `new` fails with `is in questions v1`.
  - `v2_paraphrases_need_a_language_and_reuse_no_title_word`: a paraphrase
    without `lang` fails with `has no lang`; a `direct` question with a `lang`
    fails with `only paraphrased questions`; `when do widgets deploys happen`
    (en) expecting `r000000000` fails, and the one error names the question and
    both `deploys` and `widgets`; two offending questions are both named in one
    error.
  - `v2_needs_twelve_cross_language_and_fifteen_hold_paraphrases`: on
    synthetic paraphrased questions (text `q{i}`, English records), 15 hold of
    which 11 cross-language fails with `only 11 cross-language`; 12
    cross-language but 14 hold fails with `only 14 hold`; 12 cross-language
    without German fails with `no paraphrased question in German`; 15 hold with
    12 cross-language covering id, es and de passes.
- Change: `src/eval/mod.rs` — `Split { Tune, Hold }`, `Origin { V1, New }`,
  `Lang { En, Id, Es, De }` (new; `Deserialize`, `rename_all = "lowercase"`,
  `Clone, Copy, Debug, PartialEq, Eq`); `Question` gains `pub split:
  Option<Split>`, `pub origin: Option<Origin>`, `pub lang: Option<Lang>`
  (`deny_unknown_fields` stays); `const NON_ENGLISH_RECORDS: [(&str, Lang); 1] =
  [("r000000020", Lang::Id)]` and `fn record_lang(id: &str) -> Lang` (D12);
  `fn v2_question_rules(file: &FixtureFile, v1: &QuestionSet, questions:
  &QuestionSet) -> Result<(), String>` (split, origin, provenance D13, lang
  rules, then the word rule over every paraphrase, reporting all offenders in
  one error) and `fn v2_counts(questions: &QuestionSet) -> Result<(), String>`
  (≥12 cross-language in id/es/de with each language present, ≥15 hold
  paraphrased); `validate` calls both, in that order, when `questions.version
  >= 2`, before the per-type minimums. `src/eval/words.rs` — `pub(crate) fn
  words(text: &str) -> Vec<String>`, `pub(crate) fn stop_words(lang: Lang) ->
  &'static [&'static str]`, `pub(crate) fn reused_words(question: &str, lang:
  Lang, title: &str, aliases: &[String]) -> Vec<String>` (sorted, unique), and
  the four lists, verbatim:
  - en: a an the and or but of to in on at by for from with without about into
    over under after before during between is are was were be been being am do
    does did have has had can could should would will may might must shall i
    me my we us our you your it its they them their he him his she her this
    that these those there here what which who whom whose when where why how if
    then than so not no any some all each every other as also just only too
    very
  - id: yang dan atau tetapi tapi di ke dari untuk dengan pada dalam oleh
    sebagai tentang adalah ialah ini itu apa apakah siapa kapan mana manakah
    bagaimana berapa mengapa kenapa saya aku kami kita kamu anda dia mereka ada
    tidak bukan akan sudah belum sedang bisa dapat harus boleh juga saja hanya
    lagi setiap semua para pun agar supaya jika kalau karena saat ketika
  - es: el la los las un una unos unas lo al del de a en y e o u que qué quién
    quiénes cuál cuáles cuándo cuánto cuánta cuántos cuántas cómo dónde por para
    con sin sobre entre hasta desde es son está están ser estar hay se su sus mi
    mis tu tus nuestro nuestra nuestros nuestras yo nosotros usted ustedes ellos
    ellas este esta estos estas ese esa eso esto no sí si más muy también cada
    todo todos toda todas
  - de: der die das den dem des ein eine einen einem einer eines und oder aber
    zu zum zur im in am an auf aus bei für mit nach von vom vor über unter um
    durch gegen ohne ist sind war waren wird werden wurde hat haben kann können
    muss müssen soll sollen darf ich wir uns unser unsere unseren du sie er es
    man wie wann wo was wer wen wem welche welcher welches warum wieso viele
    viel nicht kein keine auch nur noch schon jede jeder jedes alle ob dass
- Verify: `cargo test -j 2 --lib eval:: -- --test-threads=2` → green, including
  the unchanged `eval_files_are_valid` and `unknown_question_keys_are_errors`.

### S7 — The v2 question file [AC5, AC6]
- Tests first, `src/eval/mod.rs`: `v2_file_is_valid`: `questions_v2()` has
  version 2 and `validate(&fixture, &v2)` is `Ok`; it has ≥30 paraphrased,
  ≥12 cross-language in id/es/de (each present), ≥15 `hold` paraphrased (all
  `origin = new`), every question has a split and an origin, and the 75
  non-paraphrased v1 questions all appear (same type, text, expect, repo) as
  `tune`/`v1`.
- Change: `src/eval/mod.rs` — `const QUESTIONS_V2: &str =
  include_str!("../../eval/questions-v2.toml");` and `pub fn questions_v2() ->
  Result<QuestionSet, String>` (error prefix `invalid questions-v2.toml`).
  `eval/questions-v2.toml` (new), `version = 2`, with a header comment saying
  the set is frozen before its first real-model run, that a question changes
  afterwards only to correct a factual error (recorded with its
  remeasurement), and what `split`, `origin` and `lang` mean. Content:
  1. All 75 non-paraphrased v1 questions verbatim, in v1 order, each with
     `split = "tune"` and `origin = "v1"`.
  2. Every v1 paraphrased question that passes the word rule, verbatim, with
     `split = "tune"`, `origin = "v1"` and the `lang` it is written in. Find
     them by copying all 30 and dropping each question the single
     `v2_question_rules` error names.
  3. 18 new questions, `split = "hold"`, `origin = "new"`: 6 `en`, 4 `id`, 4
     `es`, 4 `de`. Each expects a different record that is current at the
     fixture's `now` and is not the expect of any v1 paraphrased question; the
     id/es/de ones expect English records (not `r000000020`); `repo` is set for
     a repo-scoped record. Each asks, in plain words a user would type, for what
     the record's body states; reuses no title or alias word; and is answered
     by that record alone among the current records in its scope.
  The builder never runs the real model or `ck eval` with it (HOLD questions
  stay unseen).
- Verify: `cargo test -j 2 --lib eval:: -- --test-threads=2` → green; `git diff
  --exit-code b0c2a63 -- eval/questions.toml eval/fixture.toml` → no output.
  The S7 commit contains `eval/questions-v2.toml`.

### S8 — `ck eval` runs v2 by default and v1 on request [AC5, support for AC6]
- Tests first, `src/eval/mod.rs`:
  - Update `render_shows_both_modes_per_type` to `run(.., questions().unwrap())`
    and also assert none of `paraphrased tune`, `paraphrased hold`,
    `cross-language` appears; update `engine_failure_during_eval_is_an_error`
    to pass `questions().unwrap()`.
  - `v2_report_names_its_version_and_adds_split_rows`: `render(&run(TestHash,
    questions_v2()))` starts with `ck eval: fixture v1 (146 records), questions
    v2 (`, has the three D14 rows, still exactly four `gate: ` lines, and the
    `paraphrased hold` row's question count equals the hold paraphrased count in
    the file.
  - `bench_questions_stay_v1`: `questions().unwrap().version == 1` and 105
    questions.
  - `questions_v2_on_the_real_model` (`#[ignore = "needs CK_TEST_MODEL_DIR with
    the real model"]`, returns early without the variable, like
    `src/server/jobs.rs:504-511`): loads `crate::embedding::e5::load(dir,
    &E5_SMALL)`, runs v1 then v2, prints both renders, and asserts lines 2–11 of
    the v1 render equal this constant (the hybrid-search build report table):
    ```
    type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
    exact_id             10       1.00       1.00      1.00      1.00
    alias                10       1.00       1.00      1.00      1.00
    relationship         10       0.50       0.70      0.60      0.90
    direct               15       0.87       0.93      0.93      1.00
    paraphrased          30       0.33       0.43      0.47      0.93
    time_scoped          10       1.00       1.00      0.90      1.00
    superseded           10       0.20       0.30      0.90      1.00
    unseen_topic         10       0.90       0.90      1.00      1.00
    all                 105       0.66       0.72      0.78      0.97
    ```
- Tests first, `tests/eval_cli.rs`:
  - `eval_prints_the_table_for_both_modes`: also assert stdout contains
    `questions v2 (` and the three D14 row labels.
  - `eval_runs_questions_v1_on_request`: `ck eval --questions v1 --config
    <test-hash>` stdout contains `questions v1 (105)` and none of the D14 rows.
  - `eval_rejects_an_unknown_question_set`: `--questions v3` exits `2`, stderr
    contains `v1 or v2`.
- Change: `src/eval/mod.rs` — `pub fn run(embedder: Arc<dyn Embedder>,
  questions: QuestionSet)` (validates the given set); `TypeScore::add(&mut self,
  keyword_at1: bool, keyword_at5: bool, hybrid_at1: bool, hybrid_at5: bool)`
  (new) used for per-type, `all` and subsets; `EvalReport.subsets: Vec<(&'static
  str, TypeScore)>` (new; empty for a set without splits, the three D14 rows
  otherwise, filled from paraphrased questions by `split` and by `lang !=
  record_lang(expect)`); `render` prints the subset rows after `all` in the
  same format. `sample_report` gets `subsets: Vec::new()`. `src/cli/mod.rs` —
  `Eval { config, #[arg(long, default_value = "v2")] questions: String }` and
  the dispatch. `src/cli/eval_commands.rs::eval(config_flag, questions:
  &str)` — `"v1"` → `questions()`, `"v2"` → `questions_v2()`, else
  `Failure::error("--questions must be v1 or v2")`, checked before the model
  loads.
- Verify: `cargo test -j 2 --lib eval:: -- --test-threads=2`, `cargo test -j 2
  --test eval_cli -- --test-threads=2` and `cargo test -j 2 --lib bench --
  --test-threads=2` → green; `cargo run -j 2 -- eval --questions v1 --config
  <the S6 scratch config>` stdout is byte-identical to the S6 baseline; `git
  diff --exit-code b0c2a63 -- src/bench.rs eval/questions.toml eval/fixture.toml`
  → no output.

### S9 — Docs [support: R1, R2, R3, R4, R6]
- Check first: the sentences below are absent (`grep -n` for `keyword-only`,
  `--questions`, `left out`, `store error` in `README.md` and `docs/json.md`).
- Change: `README.md` — Web view (`:52-63`): a search that ran on keywords only
  shows one notice with the reason, plus indexed and pending counts while the
  index is built. Evaluation (`:146-157`): `ck eval` runs questions v2
  (`eval/questions-v2.toml`) and `--questions v1` reruns v1; what `split`,
  `origin` and `lang` mean; the word rule and its frozen stop-word lists; the
  three extra rows; v2 is frozen before its first real-model run and changes
  only to correct a factual error, recorded with its remeasurement.
  Extraction (`:378-386`): a store error while the server saves a result fails
  the job like a provider error (same 1/4/16/64/256-minute retries, nothing
  half-written); a lost lease records nothing. Consolidation (`:428-436`): a
  new run's first claim prepares its first review batch in that request; a
  query whose candidates do not all fit an answer batch waits for the next
  batch; a query too large for an empty batch is asked with fewer candidates
  and the run report says how many were left out; a run failed by a store
  error resumes at the next slot. `docs/json.md` — error codes (`:26-29`): add
  `preparing` (`503`, nothing changed, send again); result route (`:212-220`): a
  store error while applying the result answers `500` `store_error` and fails
  the job (failures +1, `retry_at` per the backoff, none for a consolidation
  run), unless the lease was lost.
- Verify: `cargo test -j 2 -- --test-threads=2` → every target green;
  `cargo clippy -j 2 --all-targets -- -D warnings` and `cargo fmt --check` →
  clean; `git diff --stat b0c2a63 -- src/store/hybrid.rs src/embedding/
  src/api.rs` → no output (fusion constants, model, reason strings and API
  shapes untouched).

### S10 — Real-model v2 measurement (orchestrator, after the build) [AC6]
Not for the builder.
- Check first: `git log --oneline -1 -- eval/questions-v2.toml` names the S7
  commit, and `git status --porcelain eval/` is empty, so v2 was committed
  before this first real-model run.
- Run: `CK_TEST_MODEL_DIR=<installed multilingual-e5-small dir> cargo test -j 2
  --lib questions_v2_on_the_real_model -- --ignored --nocapture
  --test-threads=1` (add `--release` for speed if wanted).
- Record in the build report: the v2 render verbatim; overall, paraphrased,
  cross-language, paraphrased tune and paraphrased hold hit@5; the four gates.
  The test's v1 assertion passing shows v1 results are unchanged. A missed gate
  is reported to the owner as is; no question, constant or threshold is tuned.

## Risks
- A trigger created by a second connection while the server runs — SQLite
  re-prepares statements on a schema change; the connection uses a 5 s busy
  timeout and the trigger is dropped before the retry. The same mechanism
  already backs `apply_error_at_the_last_submit_fails_only_the_run`.
- Recording the failure after the store lock is released — another request may
  change the job in between; `fail_step`'s lease check makes that record nothing
  and answer `lease_lost` (D2).
- Counting `Busy` as a failure — a submit that times out on a busy database now
  fails the job (1-minute first retry) and answers `500 store_error` instead of
  `503 store_busy`; logged, and as the brief says ("anything other than").
- R2 window vs claim — the read-only `bind` with the same `now` lists what the
  claim binds; if the database changes in between, one more miss round prepares
  the new text (the 8-round loop is unchanged).
- R4 makes answer batches less dense — at most one extra model call per
  deferred query; the owner chose "nothing lost".
- Timing tests (200 ms budget in S3) — they copy the pattern of the existing,
  passing `claim_answers_preparing_without_a_lease`; assertions use counts, not
  durations, except the 2 s lock checks.
- HOLD integrity — the builder writes questions without the real model; S7
  commits them before S10's first run; S10 checks the commit first.
- Question meaning — validation proves scope, currency, provenance and word
  reuse, not that a question really asks what its record says; the check step
  reads the new questions.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S5 |
| AC2 | S5 |
| AC3 | S3 |
| AC4 | S3 |
| AC5 | S6, S7, S8 |
| AC6 | S7 (committed first), S8 (ignored test), S10 |
| AC7 | S4 |
| AC8 | S4 |
| AC9 | S4 (verify) |
| AC10a | S1, S2 |
| AC10 | S1, S2 |
| AC13 | S1 |
| AC12 | S1 |
| AC11 | S2 |
| Must not change: `ck search --json` keys and fallback values | S5 (verify `cli_read`, `hybrid_search`) |
| Must not change: web ranking and labels equal `ck search` | S5 (verify `tests/web.rs:585,642`) |
| Must not change: reason strings | S5 (verify `query_reasons_per_state`), S9 (`git diff` empty) |
| Must not change: a `preparing` claim creates no lease, job unchanged | S3 (`a_first_claim_over_budget_resumes_without_embedding_twice`, existing `claim_answers_preparing_without_a_lease`) |
| Must not change: per-job prepared passages and strict guard | S3 (verify strict tests and prepared-path test) |
| Must not change: backoff 1/4/16/64/256, limit 5, no backoff for runs, schedule resumes | S1 (`submit_store_errors_back_off_then_wait_for_a_manual_retry`, `a_run_failed_by_a_submit_store_error_resumes_at_its_schedule_slot`, existing `src/store/jobs.rs:2815-2872`) |
| Must not change: `lease_lost` discards with no retry | S1 (`a_lost_lease_or_missing_job_records_no_failure`), S2 (verify `tests/worker.rs`) |
| Must not change: verify without a reason is unknown | S4 (verify) |
| Must not change: eval v1 files and gate thresholds | S7, S8 (`git diff` empty, v1 output byte-identical, gate tests unchanged), S10 (v1 real-model table) |
| Must not change: `ck bench` uses questions v1 | S8 (`bench_questions_stay_v1`, `src/bench.rs` diff empty) |
| Must not change: stale-answer recomputation and lease replay | S4 (`a_deferred_query_survives_lease_replay_and_stale_recompute`, existing recompute and replay tests) |
| Must not change: inference outside the store lock and transaction | S3 (`a_first_claim_over_budget_resumes_without_embedding_twice`), existing `extract_submit_embeds_outside_the_store_lock` |
| Must not change: fusion constants and embedding model | S9 (`git diff` empty) |

## Review round 1 — 2026-12-08
- Accepted (Major): a failing submit error kept its own HTTP mapping, so a
  `VersionConflict` answered `409`, which the worker reads as a lost lease
  (`src/server/mod.rs:87-110`, `src/client.rs:316`, `src/worker.rs:29`). D3 now
  answers every failing error as `StoreError::Data(<original message>)` (500
  `store_error`), recorded or not; S1 adds
  `failing_submit_errors_answer_500_store_error`. A `VersionConflict` cannot be
  injected end to end, so the worker side rests on the existing 500 → `Failed`
  mapping test.
- Own lens: S1 clock windows now use `model::now()` before and after the submit
  (it rounds to whole seconds); the `Busy` risk states the new 500 answer.
- status: in-progress

## Review round 2 — 2026-12-08
- No new findings; Codex confirmed the round 1 fix holds. Verdict: "safe to
  implement as-is; no further plan changes required."
- Push-backs: none. Escalations: none.
- status: converged
