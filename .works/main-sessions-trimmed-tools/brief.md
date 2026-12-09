# Main sessions only, shorter tool output

Status: ready
Type: feature
Route: bounded-change — three settings that touch the claim query, the ordered gate, job creation, the prompt and `ck status`; one PR
Next: draft-plan
Scout: scout-context-knowledge.md

## Request
Owner, 2026-12-09: "Let's do the main sessions only (… No need to scan through the subagents, I mostly need things I explain and fact from the agent, so I think this should be the default one). And yes let's shorten the tool output too, this should be the default behaviour as well. And probably add a way to completely exclude the tool output? Also let's try your 16 parallel deepseek session, but let's stop it after one round (16 sessions processed)…"

The 16-worker test run is operational work after the merge, not part of this change.

## Goal
Extraction spends money only on what the owner needs: the main sessions, with long tool output cut by default. The owner can turn sub-agent sessions back on, and can leave tool output out completely.

## Target
- `src/config.rs` — `[jobs]` settings (`JobSettings`, `RawJobSettings`, `parse_jobs`); pattern: `workers` and `tool_result_keep` (src/config.rs:1280-1303, 1640-1641, 1709-1728).
- `src/store/jobs.rs` — `job_tick` (job creation, src/store/jobs.rs:1521-1537), `claim_attempt` (claim window, src/store/jobs.rs:1198-1236), `blocked` (src/store/jobs.rs:623-638), `jobs_status` (src/store/jobs.rs:~1940-2040), `load_claim_turns` (src/store/jobs.rs:370-410).
- `src/extract/trim.rs`, `src/extract/prompt.rs` — how tool results are shown to the model.
- `src/api.rs` `JobsStatus`, `src/cli/output.rs` `jobs_text` — `ck status`. Pattern: `waiting_for_earlier`.
- `README.md` — `[jobs]` settings and the `ck status` sample.

## Requirements
- R1 — Sub-agent setting: a `[jobs]` setting decides whether sub-agent sessions are extracted. Default: off. A sub-agent session is one stored with a parent session (`sessions.parent_native_id` set; src/store/sessions.rs:129-142).
- R2 — Skipped job, defined once: while the setting is off, a *skipped job* is a pending extraction job whose session has `parent_native_id IS NOT NULL` and whose `progress.admitted` is not true. Job creation is unchanged: settled sub-agent sessions still get jobs as today; those jobs are skipped. Existing pending jobs follow the setting whenever they were created. No worker (built-in or remote `ck worker`) claims a skipped job, so no tokens are spent on it.
- R3 — Started jobs finish: an admitted sub-agent job (for example waiting at `finalize`; 2 exist on the live DB) keeps every existing rule while the setting is off: it counts toward the `2 × workers` cap, it blocks later jobs in the ordered gate until it finishes, and it is claimed again after a lease expiry. Running and admitted-pending sub-agent jobs continue until done or failed. Failure ends admission as today (src/store/jobs.rs:726); automatic or manual retry returns the job to pending (src/store/jobs.rs:1510, 1902), where R2 skips it until sub-agents are on again.
- R4 — Skipped jobs never block: a skipped job takes no admission slot, is not in the ordered gate, and is filtered out before the 200-row claim window's `LIMIT` (src/store/jobs.rs:1205-1214), so any number of skipped jobs never hides work a worker may take.
- R5 — Nothing deleted, and turning it back on: turning sub-agent extraction off deletes nothing by itself. Skipped jobs and their unextracted turns stay stored; normal retention continues for completed extraction ranges. After the server restarts with sub-agents on, skipped jobs become eligible under the existing admission and finalization rules. Pending candidates use `(order_at, id)` order; extraction may overlap, and work that already finalized is not reordered.
- R6 — Status: JSON gains `skipped_subagent_jobs`, the count of skipped jobs (0 while the setting is on). Skipped jobs are left out of `counts.pending` and out of the `pending` array before its limit. Sub-agent sessions with unextracted turns and no open job are left out of `waiting_sessions` while the setting is off. Admitted sub-agent jobs keep normal status accounting. The text output shows a "skipped sub-agent sessions: N jobs" style line only when the count is above 0.
- R12 — Settings scope: the new and changed settings live in `server.toml`, need a server restart, and apply equally to built-in and remote workers, including older compatible clients (claims already carry the rendered prompt, src/api.rs:476-484; both paths read server settings, src/server/jobs.rs:218-232, 324-337).
- R7 — Shorter tool output by default: with no `tool_result_keep` in the config, long tool results are cut to the first 2,000 and last 2,000 characters, with the existing cut marker and threshold (src/extract/trim.rs:10-13, 47-72). "Tool result" and "tool call" here and in R8 mean what the existing `trim::is_call` heuristic and split-chunk inheritance decide (src/extract/trim.rs:13-44); this is a prompt-volume option, not a guarantee that all real tool output is removed. Shortening keeps today's budget fallback: when the shortened form of a turn cannot fit the turn budget, the result is processed as uncut pieces (src/extract/prompt.rs:418, 451, 162).
- R8 — Tool output off: a `[jobs]` setting value leaves every tool result out of the extraction prompt. Each left-out result is replaced by a short marker, so the model still sees that a tool returned something. Tool calls, user turns and assistant turns stay whole. The extract instructions tell the model that tool output was left out. Omission applies to every newly claimed extraction prompt, including a result that a job had already started in pieces (persisted nonzero `next_char`, src/store/jobs.rs:397-407; piece rendering src/extract/prompt.rs:151-168): its remaining text is replaced by the marker, and after a successful report the cursor moves past that stored turn without replaying or losing the next turns. Leases issued before a restart keep normal report handling. Shortening mode keeps today's rule that a piece already in progress finishes uncut.
- R9 — Full tool output still possible: a config that sets `tool_result_keep = 0` keeps sending tool results whole, exactly as today.
- R10 — Config errors: a value of the wrong type fails server start with the existing `invalid [jobs] in <path>: …` deserialization message (src/config.rs:1648-1649); a value of the right type but out of range fails with `invalid [jobs] <key> in <path>: …`, like the existing keys (src/config.rs:1709-1728).
- R11 — Docs: README states the new defaults, the sub-agent setting, the tool-output-off option and the new status line. `ck status` JSON changes are listed where the other `JobsStatus` fields are documented.

## Interfaces and data
- Config `[jobs]`: one new sub-agent key (bool, default off); the tool-output setting gains a "leave out" option and its default changes from 0 to 2000. The key names and the exact form of the "leave out" option are the plan's choice.
- `JobsStatus` JSON: one new count field, an additive change, so older clients still work (they ignore unknown fields; `JobsStatus` has no `deny_unknown_fields`, src/api.rs:764). `#[serde(default)]` lets newer clients read older server responses without the field (pattern: src/api.rs:878 test).
- No schema migration is expected; the sub-agent test uses the stored `parent_native_id`.

## Edge cases and failures
- A sub-agent session grows while the setting is off → its new job is created as today and is skipped.
- The owner turns the setting on and restarts → skipped jobs become eligible under R5.
- The setting is off and an admitted sub-agent job's lease expires → it is taken again and finishes (R3).
- An admitted sub-agent job fails while off → admission ends as today; a retry (automatic or `ck jobs retry`) returns it to pending, where it is skipped until sub-agents are on.
- A shortened tool result still does not fit the turn budget → it is processed as uncut pieces, as today.
- A tool result split by collect at 64 KiB (MAX_TURN_BYTES) → every piece gets the same mode (left out, or cut under the existing threshold; a short piece stays whole when cutting) (src/extract/trim.rs:31-53, 78-85).
- A tool result that the heuristic reads as a call (for example `Error [..]`), or an argument-less call read as a result → treated as the heuristic says (R7).
- Tool output off and the model quotes text → quote checking is unchanged: quotes are checked against the full stored turn text.

## Must not change
- Main-session extraction order and the `2 × workers` cap — `jobs_status_counts_jobs_waiting_for_an_earlier_session` (src/store/jobs.rs:9490), tests/worker.rs `max_in_flight_with`.
- One open extraction job per session — `jobs_open_extraction` (src/store/schema.rs:145).
- With `tool_result_keep = 0` the extract prompt is byte-for-byte as today — `disabled_prompt_is_byte_for_byte_today`.
- Quote checks use the full stored text — src/extract/trim.rs:1-2.
- Turn retention still purges only turns of done jobs — src/store/jobs.rs:1543-1545.
- Collect still uploads sub-agent sessions; only extraction skips them.
- Consolidation and repo checks are unaffected — they are outside the ordered gate (src/store/jobs.rs:594, 630).

## Acceptance criteria
- [ ] AC1 [R1, R10] — Config tests: with no key, sub-agents are off; turning them on parses; a wrong type fails with the `invalid [jobs] in <path>` message.
- [ ] AC2 [R2, R4] — Store test: with sub-agents off, a skipped job older than a main-session job is not claimed; the main-session job is claimed, extracted and finalized without waiting. Also with more than 200 skipped jobs ahead of it, and skipped jobs take no admission slot.
- [ ] AC3 [R2] — Store test: with sub-agents off, a settled sub-agent session gets a job as today, that job is never claimed, and no provider call is made for it.
- [ ] AC4 [R3] — Store test: with sub-agents off, an admitted sub-agent job (waiting at `finalize`, or with an expired lease) counts toward the cap, blocks a later main job at finalize until it finishes, is claimed again and reaches `done`. A failed admitted sub-agent job releases its slot; after automatic and after manual retry it is skipped; after re-enabling it is claimable.
- [ ] AC5 [R5] — Store test: after re-enabling, skipped jobs become claimable under the existing rules: with the cap already full of admitted work they wait for a slot; equal `order_at` uses the `id` tie-breaker; they compete correctly with newly queued main jobs. Skipped jobs and their unextracted turn ranges were not deleted while off.
- [ ] AC6 [R6] — Status test: skipped jobs are counted in `skipped_subagent_jobs`, not in `counts.pending`, the `pending` array (also with more than 20 skipped jobs) or "waiting for an earlier session"; a sub-agent session with no job is not in `waiting_sessions` while off; admitted sub-agent jobs count normally; after re-enabling the count is 0; the text line shows only above 0; an older `JobsStatus` JSON without the field still parses.
- [ ] AC7 [R7, R10] — Config test: with no key, the cut length is 2000; the old range check still holds.
- [ ] AC8 [R7, R8] — Prompt test: with tool output off, every tool result the heuristic finds (including every piece of a 64 KiB split) is replaced by the marker; tool calls, user and assistant turns are whole; the instructions mention it; representative classifier cases (`Error [..]`, argument-less call) behave as the heuristic says.
- [ ] AC13 [R7] — Store test at the default 2,000: a tool result whose shortened form does not fit the turn budget falls back to uncut pieces, stays within prompt limits, and the cursor completes the turn.
- [ ] AC11 [R8] — Store test: a job that resumes with nonzero `next_char` on a tool result while output is off sends none of the remaining result text to the provider, moves past that turn after a successful report, and completes without losing the next turns.
- [ ] AC12 [R2, R3, R8, R12] — HTTP claim/report test through the server: skipped sub-agent jobs are not handed to a remote worker; the claim carries the shortened or omitted prompt; an admitted sub-agent job still continues; after restart with sub-agents on, skipped jobs are handed out. Also: claim a tool-result piece before a restart; restart the same database with tool output off; the original still-valid lease reports successfully using its persisted span; the next claim omits the remaining result and later turns complete without replay or loss.
- [ ] AC9 [R9] — `tool_result_keep = 0` still gives the byte-for-byte prompt (existing test passes, using an explicit 0).
- [ ] AC10 [R11] — README and the JSON docs state the defaults, the new settings and the status line; `cargo test`, `clippy -D warnings` and `fmt --check` are green.

## Out of scope
- The 16-worker test run (after merge; the owner adds `workers = 16` to `server.toml`).
- Stopping collect from uploading sub-agent sessions, or purging their turns. Their stored turns stay until they are extracted (a known disk cost: about 239M chars today).
- A web action to re-extract a session (none exists; the web retry action handles correction jobs only, src/web/actions.rs:321-338).
- Codex or omp sub-agents whose parent cannot be resolved: collect already skips them (src/collect/mod.rs:675-680, src/collect/scope.rs:220-234).
- Changing how tool calls are told apart from tool results (`trim::is_call`).

## Assumptions
- Sub-agents means sessions with a stored parent — the live DB has 624 claude, 99 codex and 5 omp such sessions; collect drops children with no resolved parent.
- Started sub-agent jobs should finish rather than stay half-done — their extraction is already paid for, and a stuck admitted job would block later jobs (src/store/jobs.rs:623-638).
- An explicit `tool_result_keep = 0` in an owner's config means "whole output", as today — README.md:487 documents 0 as "off".

## Review
- `sol` brief review: round 1 revise (8 findings, all applied), round 2 revise (3, applied), round 3 approve (2 Minor, applied).
