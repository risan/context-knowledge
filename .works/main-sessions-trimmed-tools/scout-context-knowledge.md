# Scout: context-knowledge

## Repo rules
- No AGENTS.md or CLAUDE.md in the repo (checked the repo root). Test and lint commands come from README only — README.md:658-663.
- Config rule for the owner's server.toml (from earlier plan, not repo law): `[jobs]` parser refuses unknown keys, so a new key breaks an older binary — src/config.rs:1624 (`RawJobSettings` has `#[serde(deny_unknown_fields)]`), .works/faster-cheaper-extraction/plan.md:221.

## Map
- `src/store/jobs.rs` — job_tick (enqueue + purge), claim_attempt (claim query, gate), blocked(), jobs_status, load_claim_turns
- `src/store/schema.rs` — sessions, session_turns, jobs tables and indexes (MIGRATION_2/3)
- `src/store/sessions.rs` — append_upload stores parent_native_id
- `src/collect/{claude,codex,opencode,omp}.rs`, `src/collect/mod.rs` — header.parent / header.child
- `src/config.rs` — JobSettings, RawJobSettings, parse_jobs
- `src/extract/trim.rs` — tool result cutting; `src/extract/prompt.rs:147` renders `shown` or `text`
- `src/api.rs:765-782` JobsStatus; `src/cli/output.rs:380-400` jobs_text
- `examples/measure_extract_input.rs`, `examples/audit_quote_visibility.rs`

## Current behavior
1. Sub-agent identification and parent_native_id
   - `SessionHeader` has `parent: Option<String>` and `child: bool` — src/collect/mod.rs:34-44. Upload sends only `parent`, not `child` — src/collect/mod.rs:900; `SessionUpload` has `parent` only — src/api.rs:395-400. Server route stores it as `SessionMeta.parent` — src/server/routes.rs:128. The server therefore cannot see `child`; `parent_native_id` is the only server-side marker.
   - Stored only at INSERT of a new session row — src/store/sessions.rs:129-142. The append path (existing session) does not update it — src/store/sessions.rs:~160-185 (no UPDATE of parent_native_id). Column is nullable, no index — src/store/schema.rs:90.
   - claude: files under `<sid>/subagents/*.jsonl`; `add_session(file, child=true, parent=Some(sid), native_id="<sid>/<agent>")` sets parent — src/collect/claude.rs:139-160, 205-222; test src/collect/claude.rs:635-661 (`native_id "s1/agent-x"`, parent "s1"). Reliable: parent always set for child files.
   - codex: `parent = payload.parent_thread_id`; `child = parent.is_some() || is_subagent_source(source)` where source is an object with key `subagent` — src/collect/codex.rs:248-249, 122-124. NOT always reliable: a subagent with no `parent_thread_id` is `child=true` with `parent=None` (test src/collect/codex.rs:715-731). Such a session gets parent_native_id NULL on the server. Also a codex session with parent_thread_id but no subagent source is child by parent.
   - opencode: `parent_id` column of the opencode sessions table; `child = parent.is_some()` — src/collect/opencode.rs:145-177. Reliable (same field).
   - omp: child files in a root's directory; `header.parent = roots.get(root_stem).map(root.native_id)` — src/collect/omp.rs:329. Can be None if the root is not found in `roots` (child=true, parent None), though tests cover dotted names and unknown-format roots (src/collect/omp.rs:689-787).
   - Collect refuses children whose chain does not resolve: `ancestors()` errors -> `skipped.unresolved_parent` — src/collect/mod.rs:675-680, src/collect/scope.rs:220-234 (`child && parent.is_none()` is an error). So in practice a child with no parent is skipped at collect time, never uploaded; this makes parent_native_id NULL only for pre-existing/older rows or non-child sessions. Verify against SkipReason::UnresolvedParent handling — src/collect/mod.rs:738.
2. Job creation (`Store::job_tick`, src/store/jobs.rs:1486-1575)
   - Sole extraction-job creator: one INSERT ... SELECT from `sessions s` at src/store/jobs.rs:1521-1537. Conditions: `s.turn_count > s.extracted_turns`, `s.updated_at <= settle` (`settle_minutes`), and no extraction job for that session with `state <> 'done'`. Job: from_turn=extracted_turns, to_turn=turn_count, `order_at` = MIN(turn.at) of unextracted turns else started_at, step 'extract', progress `{"next_turn":N}` (no `admitted` key).
   - Unique index `jobs_open_extraction ON jobs(session_seq) WHERE job_type='extraction' AND state <> 'done'` — src/store/schema.rs:145-146: one open job per session.
   - Growth: a grown session gets no change to an open job (its to_turn stays); after the job is `done` (set_done, src/store/jobs.rs:752) and `extracted_turns` advances (src/store/jobs.rs:1122), the next tick enqueues a new job for the remaining turns. A job whose session moved errors "session {} moved during extraction" — src/store/jobs.rs:1127.
   - job_tick runs from the server tick (src/server/mod.rs:331-334) and at the start of every claim — src/store/jobs.rs:1598 (`claim_step_with_repos` calls job_tick). `job_tick` takes `&JobSettings`, so a setting is reachable there.
   - Correction (sol review): src/store/web.rs:954 is inside a migration test, not a web re-extract path; the web retry action handles correction jobs only (src/web/actions.rs:321-338). Corrections/consolidation/repo checks insert their own types — src/store/corrections.rs:392, consolidation.rs:170, repo_checks.rs:69.
3. Claim query and ordered finalization (src/store/jobs.rs)
   - In progress = extraction and (`running` or (`pending` and `json_extract(progress,'$.admitted')=1`)) — IN_PROGRESS, src/store/jobs.rs:594-595. `admitted` is set true at claim (`progress.admitted = true`, :1260ish after `blocked` check) and re-set when an expired lease releases a running job — :1491-1495.
   - Admission cap: `room = in_progress_count < 2 * settings.workers` — src/store/jobs.rs:1203-1204.
   - Claim window query: pending extraction rows, either admitted (`step='extract' OR id = earliest`) or, only if `room`, new rows with `step='extract' OR no earliest OR order_at < earliest (or equal and id less)`; `ORDER BY order_at, id LIMIT 200` — src/store/jobs.rs:1205-1214. Before it: corrections first (:1146-1171), then repo checks (:1173), consolidation (:1176).
   - Gate: `blocked(conn, job)` = EXISTS another extraction job that is running or admitted-pending with earlier (order_at, id) — src/store/jobs.rs:623-638. A non-extract step row is skipped when blocked (:1236 region `row.step != "extract" && blocked`); an extract that finishes all turns goes to `waiting_outcome` -> step 'finalize', message "N findings; waiting for an earlier session to finish" — :641-660, :1286-1291. `finalize` runs decide + final_check only when not blocked — :1241-1248.
   - What a pending-but-skipped job blocks:
     * Never-claimed pending job (no `admitted` key, e.g. a freshly enqueued sub-agent job): blocks no one via the gate (not in IN_PROGRESS). It does, however, occupy the claim window: rows are ORDER BY order_at,id LIMIT 200 over all pending extraction rows before filtering by the later per-row `provider_for`/`blocked` checks (src/store/jobs.rs:1205-1236), so >200 earlier-ordered unclaimed rows that cannot be taken would hide later ones. Rows are only taken (and then admitted) as claim loop reaches them; a skipped row that is never claimed stays pending and does not progress. The WHERE clause only filters on admitted/step/room, not on session type, so skipped-by-setting rows would still be selected unless the query is changed.
     * Admitted pending job (progress.admitted=1: claimed at least once, lease released/expired/waiting at finalize or judge): counts toward in_progress_count (cap 2 × workers) and blocks every later (order_at,id) job at step finalize/judge/apply via `blocked`; the `earliest_in_progress` also limits new admissions to rows before it (:1198-1214 via ?3). If such a sub-agent job is left unclaimed it stalls the ordered finalization of everything after it.
     * Also counted: status `waiting_for_earlier` (:2006-2018) and `jobs.pending` count.
   - Existing waiting sub-agent jobs: any change must keep them (not DELETE) and keep their `admitted` ones from blocking others; the session-level filter in the INSERT only affects new enqueues (a session already with an open job is excluded by the NOT EXISTS).
4. Turn retention (src/store/jobs.rs:1538-1572; RETENTION_DAYS = 30 at :31)
   - job_tick selects jobs with `job_type='extraction' AND state='done' AND turns_purged_at IS NULL AND finished_at IS NOT NULL AND finished_at <= now-30d`, deletes `session_turns WHERE session_seq=? AND seq >= from_turn AND seq < to_turn`, sets `turns_purged_at`. Jobs with null from/to just get turns_purged_at set. Index `jobs_retention ON jobs(finished_at) WHERE extraction AND done AND turns_purged_at IS NULL` — src/store/schema.rs:148-149.
   - Turns of jobs that never finish (pending/running/failed, or sessions that never get a job) are never purged: the purge predicate requires state='done'. Skipped sub-agent sessions with no job would keep all turns forever; skipped sessions with an existing pending job likewise. README: "The server deletes each uploaded turn 30 days after the extraction that processed it" — README.md:~484.
5. `tool_result_keep`
   - Struct and default: `JobSettings.tool_result_keep: usize` default 0 — src/config.rs:1289, 1300 (workers default 4 at :1299). `RawJobSettings.tool_result_keep: Option<i64>` — :1641. parse: accepted when `keep == 0 || (500..=20_000)`; error `invalid [jobs] tool_result_keep in {path}: must be 0 or 500 to 20000` — src/config.rs:1720-1728.
   - Config tests: `jobs_workers_and_tool_result_keep_default` (asserts 0 at src/config.rs:2083 and :2085), `jobs_tool_result_keep_range_is_checked` (:2105-2119).
   - Applied: `claim_attempt` puts `settings.tool_result_keep` in `PromptSession` (src/store/jobs.rs:1254) and passes it to `load_claim_turns` (:1278); `load_claim_turns` sets `shown` only if `keep > 0 && next_char == 0` (:392-410). `prompt.rs:71-72` field; `prompt.rs:95` adds trim rules to system text when `> 0`; `prompt.rs:147` renders `shown` else `text`. Shown only changes the prompt; stored turns and quote checks use full text (src/extract/trim.rs:1-2).
   - Cut rule: result longer than `2*keep + 200` chars (MIN_LEFT_OUT) -> first keep chars + marker + last keep chars — src/extract/trim.rs:10-13, 51-72. Marker text: `"\n[ck: {n} chars of tool output left out]\n"` — src/extract/trim.rs:47-49.
   - Tests: src/extract/trim.rs tests (`calls_are_recognized`, `cut_keeps_head_marker_tail`, `cut_moves_to_char_boundaries`, `split_chunk_takes_the_class_it_continues`); store tests `keep_settings(keep)` helper src/store/jobs.rs:~9531-9535 and literal `tool_result_keep: 0` in test settings at src/store/jobs.rs:2446, 3580, 9763, src/store/consolidation/tests.rs:54 (JobSettings struct literals; a new JobSettings field must be added to these). Also literals found in earlier plan in src/store/portable.rs, src/store/repo_checks/tests.rs (not re-grepped).
   - Docs stating the default: README.md:452 ("`tool_result_keep` (off by default) ...") and README.md:487 (`# tool_result_keep = 0 # 0, or 500 to 20000 chars ...`). docs/json.md and docs/export.md do not mention it (grep). The `.works/faster-cheaper-extraction/*` files also mention default 0 (plan/brief; historical).
   - examples/measure_extract_input.rs: `--keep` parsed and range-checked 0 or 500-20000 (:167), builds JobSettings with `tool_result_keep: keep` (:172). examples/audit_quote_visibility.rs: `--keep K,K,...` calls `trim::mark_shown(&mut shown, None, *keep)` (:260-262) — takes keep values >0 from the CLI, not from config.
6. Tool calls vs results
   - Each tool call and each tool result is its own stored turn with `author='tool'`; collect renders a call as `"{name} {input}"` via `tool_text` — src/collect/mod.rs:282-301 (claude test: calls `Bash {"command":"ls"}` and result `a.txt` are separate Tool turns — src/collect/claude.rs:594-595). session_turns has only author in ('user','assistant','tool'), no kind column — src/store/schema.rs:~103. So there is no stored flag; trim.rs infers from text.
   - `is_call`: text starts with `"apply_patch "`, or the first token (split at first space, non-empty, no whitespace) is followed by `{` or `[` — src/extract/trim.rs:13-29. Everything else is a result. `class_after`/`continues_split` give a chunk of a collect-split (64 KiB, MAX_TURN_BYTES) turn the class of the turn it continues — trim.rs:31-44, 78-85. `inherited_class` (src/store/jobs.rs:347) resolves the first loaded turn's class from earlier stored turns.
   - Risk: a result that begins `word {` or `word [` (e.g. `Error [..]`, JSON-with-name) is classified as a call and never cut; a call without input (name only, `tool_text` returns just name, collect/mod.rs:293) is classified as a result.
7. `ck status`
   - `JobsStatus` (counts, waiting_sessions, findings, failure_events, tokens, paused_providers, waiting_for_earlier, pending, running, failed) — src/api.rs:765-782; new fields use `#[serde(default)]` for old clients. Built in `Store::jobs_status(settings, now)` — src/store/jobs.rs:~1940-2040 (counts by `GROUP BY state` :1941-1957; `waiting_sessions` :1959-1966 = sessions with turn_count>extracted_turns and no open extraction job; tokens :1983-2003; `waiting_for_earlier` :2006-2018).
   - Text: `jobs_text` — src/cli/output.rs:380-400: line 1 "jobs: N pending, N running, N failed, N done; N sessions settling", then findings, tokens, and "waiting for an earlier session: N jobs" only when >0; provider-pause lines after. Test strings at src/cli/output.rs:1143-1204; README sample README.md:408-417. Store test `jobs_status_counts_jobs_waiting_for_an_earlier_session` src/store/jobs.rs:9490-9529.
   - A "skipped sub-agent" count would fit as a new `JobsStatus` field with `#[serde(default)]`, computed in jobs_status (like waiting_sessions) and a conditional line in jobs_text next to the waiting line; JobsStatus has `Default`; struct literals in tests (src/cli/output.rs:~1143) need updating.
8. Consolidation and repo_check
   - Not part of the ordered gate: IN_PROGRESS / `blocked` filter on `job_type='extraction'` only — src/store/jobs.rs:594, 630. They are claimed before extraction jobs — src/store/jobs.rs:1173-1181.
   - Consolidation consumes done extraction jobs (no session filter): `SELECT id, session_seq FROM jobs WHERE job_type='extraction' AND state='done' ... NOT EXISTS consolidation_inputs` — src/store/consolidation.rs:737-744. Skipped (never-done) jobs are simply not input. repo_check enqueue/claim do not read extraction jobs (src/store/repo_checks.rs:38-69, 176) — not read in depth.
9. Config
   - Server file loaded by `load_server_config(ServerConfigInput{config_path, listen, db, xdg_config_home, home, xdg_data_home})` — src/config.rs:16-23, 378-398; `parse_jobs(file.jobs, path)` at :398. `RawJobSettings` is `deny_unknown_fields` (:1622-1624), so a new `[jobs]` key requires a new field there, a default in `JobSettings`/`Default` (:1280-1303) and a parse branch (:1655+). Errors are `invalid [jobs] <key> in <path>: ...`.
   - `workers`: `Option<i64>`, range 1..=16, error "must be 1 to 16", default 4 — src/config.rs:1640, 1709-1717. Used by the built-in worker src/server/mod.rs:323 and the admission cap src/store/jobs.rs:1203.
   - No env var or CLI override for `[jobs]` values: server CLI inputs are only config path, listen and db (src/config.rs:16-23); `CK_SERVER`, `CK_TOKEN`, `CK_CONFIG` are client settings (src/config.rs:82, 96, 123). Settings are read once at start (`Arc<JobSettings>` src/server/mod.rs:259, 309-334); a change needs restart.
10. Tests
   - Unit tests are inline `#[cfg(test)]` in src; integration tests in tests/*.rs with helpers in tests/common/ (mod.rs, provider.rs, sessions.rs). Extraction integration: tests/extraction.rs, tests/jobs_api.rs, tests/worker.rs (`workers = N` config at tests/worker.rs:677-682), tests/session_api.rs, tests/collect.rs.

## Pattern
- `workers`/`tool_result_keep` (src/config.rs:1280-1303, 1640-1641, 1709-1728, 2078-2119) — mirror for a new `[jobs]` bool/int key: JobSettings field + Default, RawJobSettings Option, range/error branch, three config tests.
- `waiting_for_earlier` (src/api.rs:778-779, src/store/jobs.rs:2006-2018, src/cli/output.rs:395-400, README.md:408-420) — mirror for a new status count line (serde default, conditional line).
- Trim path: `load_claim_turns` + `trim::set_shown` + `PromptSession.tool_result_keep` (src/store/jobs.rs:370-410, 1254; src/extract/prompt.rs:71-95, 147) — place to drop tool results entirely; tool-call vs result is decided by `trim::is_call`/`class_after`.

## Tests
- Framework: Rust built-in `cargo test` (unit + integration tests).
- Command: `cargo test -j 2 -- --test-threads=2` (README.md:660); also `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check` (README.md:661-662).
- Closest test: `src/store/jobs.rs` tests `settled_session_gets_one_job` / `unsettled_session_waits` (:2742-2780) for enqueue rules; `jobs_status_counts_jobs_waiting_for_an_earlier_session` (:9490) for status; `src/config.rs:2078-2119` for config; `src/extract/trim.rs` tests for cutting; `turns_are_purged_30_days_after_their_extraction` (src/store/jobs.rs:7071) for retention; `seed_session(store, harness, id, parent?, turns)` helper takes a parent arg (call at :2744, 4th arg None).

## Contracts
- DB: `sessions.parent_native_id TEXT` nullable — src/store/schema.rs:90; `jobs` columns and indexes `jobs_claim (state, order_at, id)`, `jobs_open_extraction`, `jobs_retention` — src/store/schema.rs:145-149. Schema changes are numbered migrations (`schema::MIGRATIONS`, tests slice them, e.g. src/store/web.rs:~938).
- Upload: `SessionUpload.parent` — src/api.rs:395; no `child` flag crosses the wire.
- Status API: `JobsStatus` serde shape — src/api.rs:765-782; old-client test `older_jobs_status_without_tokens_parses` src/api.rs:878.
- Config: `[jobs]` keys in README.md:473-488; deny_unknown_fields.
- Job progress JSON keys `next_turn`, `admitted`, `usage`, `shrink` (src/store/jobs.rs:594, 1523, 1258).

## Must not change
- One open extraction job per session — jobs_open_extraction (src/store/schema.rs:145).
- Ordered finalization and `2 × workers` cap — tests `jobs_status_counts_jobs_waiting_for_an_earlier_session` (src/store/jobs.rs:9490), tests/worker.rs `max_in_flight_with`.
- With `tool_result_keep = 0` extract prompt byte-for-byte unchanged — test `disabled_prompt_is_byte_for_byte_today` (mentioned in .works/faster-cheaper-extraction/build-report.md:32); changing the default to 2000 will change JobSettings::default() assertions at src/config.rs:2083, 2085 and tests that use `settings()` defaults.
- Config range error text — src/config.rs:2117-2118.
- Turn retention only for done jobs — src/store/jobs.rs:1543-1545.
- README `ck status` sample and `jobs_text` strings — src/cli/output.rs:1168-1204 tests.

## Open decisions
- Whether the sub-agent setting name/default and what to do with codex/omp children whose parent is NULL (parent_native_id IS NULL cannot identify them; collect skips unresolved children so likely none uploaded — not verified against stored data).
- Whether existing pending (never-admitted) sub-agent jobs should be excluded in the claim query (src/store/jobs.rs:1205-1214) or just left; and what happens to admitted ones (they block later jobs and count against 2 × workers; they cannot be deleted per the task).
- Whether skipped sessions' turns should be retained indefinitely (purge needs a done job).
- Whether "tool results out" is a new setting or `tool_result_keep` special value (current validation allows only 0 or 500-20000; 0 means "off"/whole). A call/result misclassification risk exists (see item 6).
- Whether a re-enabled setting should enqueue skipped sessions (job_tick would pick them up once the filter is removed since extracted_turns < turn_count).

## Corrections (draft-plan, 2026-12-09)
- `seed_session(store, harness, id, repo, turns)` — the 4th argument is `repo`, not a parent; `SessionMeta.parent` is fixed to `None` in both seed helpers (src/store/jobs.rs:2460-2492, tests/common/provider.rs:12-21). No existing test seeds a session with a parent (`grep "parent: Some" src tests` is empty).
- The `tool_result_keep = 0` byte-for-byte tests are `zero_keep_prompt_and_system_are_byte_for_byte_today` (src/extract/prompt.rs:1134) and `zero_keep_claim_prompt_is_today` (src/store/jobs.rs:9743); `disabled_prompt_is_byte_for_byte_today` (src/extract/prompt.rs:516) pins the repos-off prompt.
