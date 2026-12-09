# Scout: context-knowledge

## Repo rules
- No AGENTS.md or CLAUDE.md in the repo root (ls). Global rules apply: braces on all control flow, test workers max 2.
- Suite command per README: `cargo test -j 2 -- --test-threads=2`; also `cargo clippy --all-targets -j 2 -- -D warnings`, `cargo fmt --check` — README.md:623-629

## Map
- `src/extract/prompt.rs` — prompt rendering, `plan_part`, piece splitting, system text
- `src/extract/mod.rs` — `PartTurn`, `PartSpan`, `Progress` (job progress JSON)
- `src/extract/output.rs` — parses model output; quote verification (`build_finding`)
- `src/store/jobs.rs` (7424 lines, tests inline from ~2010) — claim, submit, fail, retry, status, stats
- `src/worker.rs` — `run_worker`, `JobHost` trait; `src/server/jobs.rs` — `ServerHost`, `spawn_builtin_worker`
- `src/providers/{mod,http,cli}.rs` — step execution
- `src/config.rs` — `JobSettings` (~1280), `ProviderConfig` (~1340), `parse_jobs` (~1636)
- `src/collect/privacy.rs` — per-turn cap/splitting
- `src/cli/output.rs` `jobs_text` — `ck status` job lines; `src/api.rs` `JobView`, `JobsStatus`, `StepResult`

## Current behavior

### Q1 prompt building
- Claim (`claim_attempt`, src/store/jobs.rs:1086-1165): loads turns via `load_claim_turns` (344-385), builds `extract_context` (budget), `plan_part`, `covered_turns`, `extract_prompt`; stores `progress.part = Some(span)`.
- A turn renders as one JSON object `{"turn","author","at","text"}` (prompt.rs:133-140). Whole prompt is one JSON doc `{"task":"extract","session":{harness,repo,started_at[,repos]},"previous_summary","already_extracted","turns":[...]}` (prompt.rs:261-309). Author is the stored `user|assistant|tool` (schema.rs:103-108). Turn number = stored `session_turns.seq`.
- The system prompt (prompt.rs:13-33) never explains authors; it only says quotes carry "that turn's number" (line 31) and the "piece" note (line 19: "A turn too long for one message arrives in pieces ... (\"piece\" gives its char range; each piece repeats the last \"overlap_chars\" of the one before). Quote only text you see."). Nothing mentions trimming/cut markers.
- Budget: `extract_context` (prompt.rs:218-255): `room = (max_input_chars - system_chars)/4` goes to already_extracted titles (newest first, title cut to 300 chars); `budget = max_input_chars - (system_chars + json_chars(base prompt with no turns))`. All sizes are JSON-serialized char counts (`json_chars`, 93-101), so escaping counts.
- `turn_cost` = serialized turn JSON chars + 1 (163-165). `load_claim_turns` reads turns until cumulative cost exceeds budget (first turn always taken; one turn only when `next_char > 0`) (store/jobs.rs:344-385). `plan_part` (prompt.rs:409-459): if `next_char == 0` and first turn fits, takes whole turns while cumulative cost <= budget (at least 1); otherwise splits the first turn.
- Splitting: `PartSpan { first, end, chars: Option<(from,to)>, overlap }` (extract/mod.rs:70-80). `max_piece_end` binary-searches the largest end such that the rendered piece JSON (incl. "piece" metadata) is `< budget` (prompt.rs:311-349). Overlap = `min((end_without_overlap - next)/3, MAX_OVERLAP_CHARS=2000, next)`, 0 for first piece (443-449). Rendered piece text = chars `[next-overlap, end)`, plus `piece{from_char,to_char,of_chars,overlap_chars}` (142-161, 274-279). `Progress.next_char` carries the cursor; `next >= of_chars` ends the turn (433-440).
- `offered_prefix` (366-405) shrinks the offered repo list (20..0) until the full prompt fits `max_input_chars`.
- Turn text is rendered raw from the DB; no trimming exists today. A trim step would fit in `turn_json`/`piece_json`/`turn_cost` or at load (`load_turns`/`turn_from_row`, store/jobs.rs:294-342), but `part_turns` (387-397) reuses `load_turns` for verification (see Q2), so trimming at load would affect both.

### Q2 quote verification
- `build_finding` (src/extract/output.rs:111-190): quote text is whitespace-collapsed (`collapse_whitespace` = split_whitespace join " ", output.rs:65-67), length 1..=2000 (MAX_QUOTE_CHARS); then matched by substring `collapse_whitespace(turn.text).contains(collapsed)`. First tries the named turn number; if that fails, falls back to ANY turn in `part` that contains it (153-160). Unmatched quote => `Ok(None)` => whole finding rejected (counted `rejected`, shown in `ck status` as "quote not found"). Match is not case-folded; exact modulo whitespace. Stored quote text is the model's text trimmed (168), author/at come from the stored turn.
- Verification text source: `submit_extract` (store/jobs.rs:1755-1775) calls `part_turns(conn, session.seq, &part)` (387-397) which reloads FULL stored turn text from the DB (for a piece, the whole turn `part.first`; not just the piece shown). So verification is against the full stored turn, not the prompt text. Consequences: a quote from a kept head or tail of a trimmed turn verifies if the DB turn is still full; a quote that spans a cut marker contains marker text not in the DB turn, so it fails to match and the finding is rejected. If trimming were applied in storage/loading used by `part_turns`, a head/tail quote still verifies, a cross-marker quote fails the same way. The marker wording is not in any stored text.
- Test pins: output.rs tests `quote_matches_with_collapsed_whitespace_and_wrong_turn_number` (~496), `quote_from_another_part_is_rejected` (~512), `fabricated_quote_is_counted_and_the_rest_applied` (store/jobs.rs:2610), `oversized_turn_is_extracted_in_pieces` (3242), `boundary_spanning_user_decision_is_confirmed` (3158).

### Q3 workers, claims, ordering
- Built-in worker: `spawn_builtin_worker` (src/server/jobs.rs:372-390) spawns ONE `std::thread` running `run_worker` with `follow: true`; spawned only if `config.providers` is non-empty (server/mod.rs:314-322). `run_worker` (src/worker.rs:~80-325) is a strict serial loop: claim -> `run_step` (blocking HTTP/CLI) -> submit -> next. So concurrency = 1 per worker. `ServerHost` shares `Arc<Mutex<Store>>`; claim/submit take the mutex (`run_prepared`), the model call happens outside it.
- Several `ck worker` processes can already run concurrently: claim sets `state='running'`, `lease`, `lease_expires_at = now + 2*step_timeout_secs`, `attempts+1`, `worker`, `provider` inside a transaction (store/jobs.rs:1203-1228), and the claim query only selects `state='pending'`, so two claimers cannot take the same job. Submit/fail check the lease (`check_lease`) and a stale lease returns `LeaseLost` (worker.rs:34-44). Expired leases are released to pending by `job_tick` (store/jobs.rs:1325-1331); tests `expired_lease_returns_the_job_to_pending` (2824), `stale_lease_result_is_refused` (2842). The store is one SQLite connection behind a mutex in the server; claims are serialized.
- Claim order: corrections first (store/jobs.rs:1017-1042), then repo_check, consolidation, then extraction `ORDER BY order_at, id LIMIT 200` (1051-1055); `order_at` = earliest turn time not yet extracted (job_tick INSERT, 1349-1362). Test `jobs_are_claimed_in_turn_time_order` (2415).
- Ordering guards: NONE found between different sessions. The claim loop (1058-1275) skips only on provider mismatch/no session; it does not check whether an earlier-order job is still `running`. So with >1 concurrent claimer, a later session's job can be claimed and judged/applied before an earlier one finishes. Within one session: unique index `jobs_open_extraction` (schema.rs, one non-done extraction job per session) and "Appended turns wait for the earlier range" (README.md:427-428; test `appended_turns_wait_for_the_open_job` 2381).
- "Settling": session-level only: `job_tick` enqueues a job when `sessions.updated_at <= now - settle_minutes` (default 30) and no open job exists (store/jobs.rs:1349-1362); no per-repo serialization anywhere.
- Same-fact race protection: per finding `judged_against` (store candidate set `(id, version)`) and `judged_earlier` stored in `Progress` (extract/mod.rs:28-33). `final_check` (store/jobs.rs:732-860) runs in the same transaction as apply: it recomputes candidate sets; if different from the judged snapshot, the decision is cleared, `rejudges += 1`, back to `judge` step; more than `MAX_REJUDGES`=3 fails the job "candidate records kept changing during the merge" (746-747). `decide` (651+/ ~ 600-690) also decides "new" only when set and earlier are both empty. Tests: `record_changed_after_the_judge_claim_is_judged_again` (6207), `new_similar_record_after_the_judge_claim_is_judged_again` (6247), `decided_finding_whose_candidates_changed_before_apply_is_judged_again` (6297), `rejudge_limit_fails_the_job` (6381). Caveat: this only detects a candidate that is found by the candidate search (`CANDIDATE_LIMIT=5`, similar.rs); and apply is serialized by the store mutex/transaction. Two jobs both judged "new" before either applies: whichever applies second sees the first's new record in its candidate set and rejudges (that is the intended protection); each rejudge costs a model call.

### Q4 provider return, submit, stats
- HTTP `http::run` returns only `Result<String,String>`: `choices[0].message.content` (src/providers/http.rs:100-113). The response `usage` object is read nowhere (parsed `value` at line 89). CLI `cli::run` also returns `Result<String,String>` (cli.rs:378-403). `run_step` returns `Result<String,String>` (providers/mod.rs:45-58), wrapping errors as `provider <name>: <redacted error>`.
- Worker wraps output in `StepResult { lease, output }` (api.rs:498-502; worker.rs ~277-283) and calls `host.submit`: via `Client::submit_step` -> POST `/api/v1/jobs/{id}/result` (server/mod.rs:211-214), or `ServerHost::submit` (server/jobs.rs:328-345) -> `Store::submit_step(job, lease, output, settings, now)` (store/jobs.rs:1446). Neither the `JobHost` trait nor `StepResult` has a usage field; the same holds for `StepFailure`. Adding usage means touching `StepResult` (api.rs), `JobHost::submit`, `ServerHost`, `Client::submit_step`, the route handler (server/jobs.rs submit), and `Store::submit_step`.
- `jobs` columns: `progress TEXT`, `stats TEXT` (schema.rs MIGRATION_3, lines ~115-140). `stats` is written only by `set_done` (store/jobs.rs:624-649) which replaces `progress` with '{}'. Extraction stats are built in `apply` (~1003-1010: new, evidence, superseded, conflict, redos, rejudges) then `final_check` adds parts, findings, rejected, invalid, judge_fallbacks (848-852). A usage counter accumulated across steps would have to live in `Progress` (serde default fields; `Progress` is `#[serde(default)]`, extract/mod.rs:11-12) until `set_done`, or in new columns/table (migrations in schema.rs).
- Display: `JobView` (api.rs:~522-540) has NO stats field. `ck status` (`jobs_text`, cli/output.rs:~378-420) prints counts, findings totals (from `jobs_status` SUM(json_extract(stats,'$.findings'|'$.rejected'|'$.invalid')), store/jobs.rs:1651-1658), failed/running/pending lines. The web shows `job.stats` only for correction jobs (src/web/view.rs:524-531, `outcome`, `version`); `ck status --json` shape documented in docs/json.md.
- Provider kind distinctions: `ProviderKind::{Deepseek, OpencodeGo}` use http, `Claude|Codex` use cli (providers/mod.rs:49-52).

### Q5 failures
- Any `Err` from `run_step`, oversize output (>1 MiB, worker.rs ~270; store 1507), or a store error on submit (server/jobs.rs `fail_on_store_error`) becomes `host.fail(...)` -> `Store::fail_step` (1554) -> `set_failed` (store/jobs.rs:~574-612). Error text truncated to 2000 chars in worker/route.
- `set_failed`: `failures += 1`; `retry_at = now + 60 * 4^(failures-1)` s (`backoff_seconds`, 242-244) while `failures <= AUTO_RETRY_LIMIT` (5), i.e. 1, 4, 16, 64, 256 minutes; after the 6th failure `retry_at` NULL (manual `ck jobs retry <id>`). Consolidation jobs never get `retry_at` (resume at next schedule). Also `UPDATE job_failure_events SET count = count + 1 WHERE id = 1` (single-row table, schema.rs:212-216; shown/used in bench.rs:666,877 and `JobsStatus.failure_events`, api.rs:702). `failures` resets to 0 on `set_done`; `attempts` increments on every claim (1225) and is never reset except new jobs. Corrections have their own copy of this logic (store/corrections.rs:76-125).
- `job_tick` requeues failed jobs whose `retry_at <= now` to pending (1333-1343; extraction `rejudges` reset to 0). The job's `progress` is preserved, so a retry resumes at the failed step. So failed jobs DO auto-retry, up to 5 times; the "retry at" in `ck status` comes from `JobView.retry_at` (cli/output.rs:400-403: `retry at <ts>` else `ck jobs retry <id>`). Per-job: a 402 today is `"HTTP 402: <message>"` (http.rs:12-21) -> that job fails with failures+1 and backs off independently; every job in the queue would hit it in turn and increment `failure_events`. No provider-wide state exists (no provider table/pause); `ClaimRequest.providers` is a list of `ProviderOffer{name,max_input_chars}` (worker.rs:~85-93) with no availability flag.
- Manual `retry_job` (1572) resets failures to 0 and `rejudges` to 0.

### Q6 config
- `ProviderConfig` fields: `json_mode: bool`, `max_output_tokens: Option<u32>`, `max_input_chars: usize` (config.rs:1340-1348); raw parse at 1383-1385; `max_input_chars` default 150_000, valid 32_000..=1_000_000 (1475-1480); `json_mode` default true only for `Deepseek` (1576); `max_output_tokens` never sent when unset (http.rs:46-48); CLI providers ignore these (1493-1494 shows them rejected for CLI kinds, Unknown exact condition).
- `JobSettings` (config.rs:1280-1293): `routes` (BTreeMap job_type->provider, keys extraction/correction/consolidation/repo_check), `settle_minutes` 30 (0..=10080), `poll_secs` 10 (1..=3600), `step_timeout_secs` 900 (1..=7200). Defaults asserted in config.rs tests ~1859-1861; validation messages at 1675-1700. A concurrency setting would go beside these; README `[jobs]` example at README.md:450-456.
- Docs: README.md "Extraction" (399-431), "Providers" (433-524, `max_input_chars` bullet 521-524), "Workers" (526-580). `ck worker --follow` poll text says 15 seconds (README.md:535) vs server `poll_secs` 10 — different knobs. `docs/json.md` for `--json` shapes.
- Server poll: `config.jobs.poll_secs.max(1)` passed to `spawn_builtin_worker` (server/mod.rs:310-320).

### Q7 collect caps
- `MAX_TURN_BYTES = 65_536` (src/collect/privacy.rs:8). `clean_turn` (126-134) redacts secrets, strips private blocks, then `split_turn` (136-170) SPLITS (not truncates) text longer than 65,536 bytes into consecutive turns at char boundaries, same author/at. So no collected text is lost, and an over-long turn becomes several consecutive stored turns (a "huge turn" in the extract step is therefore at most ~65,536 bytes; `plan_part` piece splitting only triggers when `max_input_chars` budget < one turn, e.g. small providers; min `max_input_chars` is 32,000). Test at privacy.rs:516. Multi-byte text can have > 65,536 chars? No: bytes cap, chars <= bytes.
- Unknown: whether other transport limits apply (`SESSION_BODY_LIMIT` in server/mod.rs not read).

### Q8 tests
- Framework: Rust built-in `#[test]` plus integration tests in `tests/`.
- Inline store tests: src/store/jobs.rs mod tests (~2010+): helpers `seed_session`/`seed_session_at`/`append_session` (2047-2118), `claim_at`/`submit_at` (2149-2168), `extract_json`/`judge_json`/`quote_json`/`finding_json`/`decision_json` (2120-2147), `job_stats` (2212, reads stats JSON), `failure_events` (5246). Prompt unit tests: src/extract/prompt.rs tests (461+; `plan_part_fits_the_budget...` 576, `oversized_turn_is_split_into_lossless_pieces` 593, `piece_overlap_keeps_a_boundary_sentence_whole` 642, `turn_text_stays_inside_json_strings` 759). Output tests: src/extract/output.rs tests (~380+). Failure/backoff: `provider_failure_backs_off_and_auto_retries` (2925), `retry_requeues_a_failed_job` (2988), `failure_events_survive_retry_and_success` (5267).
- Fake provider: `tests/common/provider.rs` `FakeProvider::start()` is a local TCP server answering `/chat/completions`-style JSON via `completion()` (line ~125; no `usage` field today), rules by needle, `status` override, `delay`, recorded `requests`; `deepseek_config`, `seed_session` helpers. Used in tests/extraction.rs, tests/worker.rs, tests/providers.rs. `tests/worker_retry.rs` has `Scripted` `JobHost` fakes for `run_worker`. `tests/common/mod.rs` has `TestServer`, `wait_until`.
- Closest tests for the planned work: trimming -> prompt.rs tests and store/jobs.rs `oversized_turn_is_extracted_in_pieces`; concurrency -> tests/worker.rs, tests/worker_retry.rs, server/jobs.rs tests (`builtin_host_submit_embeds_outside_the_store_lock` 797); 402 -> tests/providers.rs, `provider_failure_backs_off_and_auto_retries`; usage -> http.rs (no unit tests seen), tests/providers.rs.
- Command: `cargo test -j 2 -- --test-threads=2` (README.md:625).

## Pattern
- `PartSpan`/`Progress` additions use `#[serde(default)]` so old stored progress still loads — extract/mod.rs:11-12, 71-79 (tests `old_progress_loads_with_zero_judge_counts` 4604).
- New settings go in `RawJobSettings` + `parse_jobs` with range-checked error text `invalid [jobs] <key> in <path>: must be a to b` — config.rs:1630-1700.
- Provider-level request tuning optional fields: `json_mode`, `max_output_tokens` in http.rs:41-48.
- Failure bookkeeping lives only in `set_failed` (store/jobs.rs) with a copy in corrections.rs:105 — new failure types should mirror that (and repo_checks/consolidation use it).

## Tests
- Framework: Rust `cargo test` (unit in `src/**` modules + `tests/*.rs`).
- Command: `cargo test -j 2 -- --test-threads=2`
- Closest test: `src/store/jobs.rs` `oversized_turn_is_extracted_in_pieces` (3242) for prompt trimming; `tests/worker.rs` for concurrency.

## Contracts
- `/api/v1/jobs/claim`, `/api/v1/jobs/{id}/result` (body `StepResult{lease,output}`, body-limit `JOB_RESULT_BODY_LIMIT`), `/fail`, `/retry` — server/mod.rs:210-216; types api.rs:470-515. Changing `StepResult` changes the client/server contract (older `ck worker` clients would omit new fields: needs `#[serde(default)]`).
- `JobHost` trait (worker.rs:19-23) is implemented by `Client`, `ServerHost`, and test fakes (tests/worker_retry.rs:19,114).
- `ProviderOffer{name,max_input_chars}` / `ClaimRequest` (api.rs; worker.rs) — claim contract per provider.
- `JobView`, `JobsStatus`, `FindingCounts`, `failure_events` — api.rs:~520-540, 690-705; JSON documented in docs/json.md; `ck status` text in cli/output.rs `jobs_text` and its test (~1090-1150) pins exact lines.
- DB: `jobs.stats`, `jobs.progress`, `job_failure_events` (schema.rs); schema is versioned by migrations (`version_2_database_upgrades_to_3` test 2290).

## Must not change
- Quotes must verify against stored turn text; fabricated quotes reject the finding — output.rs tests 475-540; README.md:401-403.
- Piece splitting is lossless with overlap — prompt.rs tests 593, 642.
- Prompt is byte-for-byte unchanged when repos disabled — `disabled_prompt_is_byte_for_byte_today` (prompt.rs:505).
- `ck status` text lines/format and failure retry schedule 1/4/16/64/256 min — cli/output.rs tests ~1097-1150, README.md:418-421.
- Prompt budget is a hard bound on `max_input_chars` (README.md:521).

## Open decisions
- Where trimming applies: prompt only vs also the stored/verified text; whether quotes crossing the cut marker should be rejected (today they fail verification) and whether the system prompt should tell the model about the marker (the prompt currently only describes "pieces").
- Whether `turn_cost`/`plan_part` budget should use trimmed size (needed for gains) and how trimming interacts with `PartSpan.chars` pieces (`of_chars` would be trimmed length vs stored length).
- Concurrency: nothing in the repo guards cross-session ordering or per-repo serialization; the only protection is `judged_against` rejudge (bounded by MAX_REJUDGES=3, then job fails). Whether to add claim-time ordering is not decided.
- Where usage tokens are stored (Progress vs new columns/table), and the display location: `JobView` has no stats today.
- Whether a 402 pause should be in-memory in the worker/server or persisted, whether it affects only HTTP providers routed to that provider, how it resumes, and whether it counts in `failures`/`job_failure_events` — nothing in the repo defines provider-wide state.

## Addendum (draft-plan, 2026-12-09, verified at 7fa71ed)
- `FakeProvider` serves one connection at a time: its accept loop calls `serve` inline (tests/common/provider.rs:251-260), so a `delay` serializes requests; a concurrency test needs a thread per connection.
- `ck status --json` keys are checked against docs/json.md by `documented_json_fields_appear_in_docs` (tests/cli_read.rs:719) and tests/setup.rs:606-621; every new status key must be documented in the same Step that adds it.
- `run_step` is called from src/worker.rs and 23 times in tests/providers.rs; `StepResult {` / `StepFailure {` literals: 21 / 7 (src/server/jobs.rs, src/worker.rs, src/bench.rs, src/store/consolidation/tests.rs, src/api.rs).
- `Store::submit_step` has 52 callers, `fail_step` 19 (mostly tests); `claim_step` already delegates to `claim_step_with_repos` (src/store/jobs.rs:1405-1444).
- The built-in worker claims as `BUILTIN_WORKER` (`@server`, src/server/jobs.rs:324); `serve` releases `@server` leases at start (src/server/mod.rs:246-248) and never joins the worker thread (src/server/mod.rs:319-321, 360-362).
- Sessions are never deleted (no `DELETE FROM sessions`) and `foreign_keys` is on (src/store/mod.rs:218).
- `order_at` is written once at insert (job_tick, corrections, repo_checks, consolidation) and never updated.
- Rows go to `running` in four claim paths: src/store/jobs.rs:1254, corrections.rs:223, repo_checks.rs:120, consolidation.rs:918; all return through `claim_step_with_repos`.
- The previous binary refuses a newer schema (`run_migrations`, src/store/mod.rs:231-234); `Progress` has no `deny_unknown_fields`, so extra progress keys are ignored by older code.
- Semantic `prepare` runs outside the store lock and is internally locked (src/embedding/mod.rs:942-1026); the strict guard is taken under the store lock (src/server/jobs.rs:67-73).
- `JobSettings` test literal without `..Default` exists (src/store/jobs.rs:2028-2035), so new fields touch test helpers.
