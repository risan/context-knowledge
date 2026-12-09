# Faster, cheaper, more accurate session extraction

Status: ready
Type: perf
Route: bounded-change — four related changes to the extraction job pipeline (prompt input, worker concurrency with ordered finalization, usage accounting, out-of-credit handling); needs a plan, one PR
Next: draft-plan
Scout: scout-context-knowledge.md

## Request
Owner, 2026-12-09: "make the session extraction better and more accurate while being faster and cost efficient." Owner approved: trim tool output (keep the start and end of each long tool output with a visible cut marker), run several jobs at once, save token counts per job; sub-agent sessions stay in. Owner asked to "think it through" for further improvements. A local-LLM pre-summary was considered and dropped (no GPU on the host; a rewritten summary breaks verbatim quote verification).

Measured on the owner's DB (1,117 extraction jobs waiting): tool turns are 410.2M of 433M chars of the waiting input (user 8.5M, assistant 14.4M). Keeping at most 2,000 chars per tool turn leaves about 140M chars of tool text. One job takes 3–10 min and the built-in worker runs one job at a time. While the DeepSeek balance was empty, 862 jobs failed one by one with HTTP 402.

Brief revised after `sol` review round 1 (2 Blockers, 8 Majors) round 2 (2 Majors) and round 3 (2 Majors; one answered with a stated known limit) and round 4 (approved; 2 Minors applied), all accepted or answered below.

Evidence audit (2026-12-09, read-only on the owner's DB, scripts in the session scratchpad, to be redone reproducibly for AC19): of 1,756 past evidence groups, 82% quote tool turns. Cutting every long tool turn to its first and last 1,000 chars hides every quote of 27% of them; keeping the agent's own tool calls whole and cutting tool results to 2,000 + 2,000 hides 13% and cuts the input by 43%; keeping sentence-like middle lines hides under 1% but cuts only 10%; exact repeated outputs are 2% of the text. Owner, after seeing these numbers (2026-12-09): "almost 50% cheaper but only 13% loss sounds good to me. But again I'm not sure. What's your suggestion?" Adopted suggestion (owner's standing instruction: plan, build, merge without asking): build the cut as an off-by-default setting, measure real finding loss and token cost on 10 sessions (AC21), then the owner chooses.

## Goal
Each extraction job sends far less text to the model, several jobs progress at the same time, the tokens spent are visible in `ck status`, and an empty provider balance pauses work instead of failing the queue — without losing findings or weakening quote verification.

## Target
- `src/extract/prompt.rs` — renders turns into the extract prompt and plans parts against `max_input_chars` (`turn_json`, `turn_cost`, `plan_part`, `EXTRACT_SYSTEM`).
- `src/extract/output.rs` — parses answers, verifies quotes (`build_finding`), caps findings per answer (`MAX_FINDINGS` = 50).
- `src/store/jobs.rs` — claim order and window, step submit, `decide`/`final_check`/apply, `set_failed` backoff, job stats, `jobs_status` totals.
- `src/worker.rs`, `src/server/jobs.rs` — `run_worker` serial loop; `spawn_builtin_worker` starts one worker thread; remote `ck worker` claims over HTTP.
- `src/providers/http.rs` — reads only `choices[0].message.content`; `usage` and the HTTP status kind are lost.
- `src/api.rs` (`StepResult`, `StepFailure`, `JobsStatus`), `src/cli/output.rs`, `docs/json.md`, `README.md` — contracts and docs.
- Pattern to follow: new `Progress` fields are `#[serde(default)]` (src/extract/mod.rs:11); new `[jobs]` settings go in `RawJobSettings` + `parse_jobs` with range-checked errors (src/config.rs:1630-1700).

## Requirements

### Tool output trimming
- R1 — Trimmed tool results (a setting): new `[jobs] tool_result_keep` (chars kept at each end; 0 = no cut; default 0; valid 0 or 500–20,000). When it is K > 0, an extract prompt shows a stored `tool` turn that is a tool result and longer than 2K + 200 chars as its first K chars, a cut marker that states how many chars were left out, and its last K chars (cuts on char boundaries). A tool turn counts as a call, and is never cut, when its text starts the way collect renders calls (`tool_text`): a tool name, a space, and `{` or `[` (JSON input, e.g. `Bash {...}`, `Write {...}`), or the raw-input tool `apply_patch` followed by a space. A tool turn that continues a collect split (src/collect/privacy.rs:136: the previous stored turn has the same author and `at`, and its byte length plus the UTF-8 length of this turn's first char exceeds the 64 KiB cap `MAX_TURN_BYTES`) takes the class of the turn it continues. Every other tool turn counts as a result. `user` and `assistant` turns are never cut. With 0, for the same input and progress, the extract prompt and system text are byte-for-byte today's (R11 shrinking may still change part boundaries). Stored turns are never changed.
  Known limit (accepted instead of stored provenance, which `sol` round 3 proposed): stored turns keep only author, `at` and text (src/model.rs:117), so classification reads the text. Storing call/result provenance would need a migration and re-collecting every session, and would not help the backlog, which is already stored. AC21 measures downstream finding loss, including possible effects of misclassification, and the setting stays off until the owner chooses.
- R2 — Budget uses what is sent (when R1 is on): part planning counts a trimmed tool turn at its trimmed serialized size (JSON escaping included), so more turns fit in one part. Every complete prompt still fits `max_input_chars`. When even the trimmed turn does not fit the room left in a part, that turn falls back to today's piece splitting of the full stored text. A job whose saved progress is inside a piece of a tool turn (`next_char` > 0) finishes that turn with today's piece traversal; trimming applies from the next turn.
- R3 — Model is told (when R1 is on): the extract system prompt says that tool output may be shortened, that the marker shows where text was left out, that left-out content is unknown and must not be guessed or reconstructed, and that a quote must not include the marker.
- R4 — Quote verification unchanged: quotes still match the full stored turns with today's whitespace normalization and turn fallback. So a quote from the kept start or end is accepted; an authentic quote of left-out text also verifies (the model cannot see it, so this is rare and harmless); a quote that includes marker text is rejected ("quote not found") unless that exact text exists in a stored turn of the part.
- R11 — No findings lost to the answer cap: when an extract answer reports more findings than the per-answer cap (50), the job does not move past that part's turns with findings dropped; it redoes the same turns as smaller parts until each answer fits the cap (a single-turn part that still overflows keeps today's behavior: first 50 kept, the rest counted invalid). A multi-turn extract part also shrinks when the provider reports output truncation (`finish_reason = length`): the worker reports truncation as a typed failure kind; the server keeps the usage, leaves the extraction cursor and the findings and summary from before the part unchanged, and schedules smaller parts instead of retrying the unchanged part. A single-turn part that still truncates follows the existing failure and backoff rules. R11 applies whether R1 is on or off.

### Several jobs at once
- R5 — Concurrency: the server's built-in worker works on up to `[jobs] workers` steps at the same time (default 4, valid 1–16). `workers = 1` behaves as today. At most `2 × workers` extraction jobs are in progress (started, not done, not failed) at once, so finished-but-waiting jobs cannot pile up without bound.
- R6 — Ordered finalization: jobs may run extract steps concurrently, but a job finalizes (any judge step, `decide`, the freshness check and apply, including findings decided locally without a judge call and jobs that need no judge call) only when no extraction job with a smaller `(order_at, id)` is in progress. The check is made inside the same store transaction that would finalize. A blocked job keeps its progress, holds no lease and no worker slot, and is shown in `ck status` as waiting for an earlier session. A job that failed (waiting for its retry) does not block later jobs. Purpose: avoid needless rejudges and reverse-arrival conflicts among in-flight jobs; the existing evidence-time and trust rules (src/extract/merge.rs:290; `older_finding_never_supersedes`) stay authoritative, and this ordering is not a guarantee of chronological application (a failed job retried later, a session collected late, and overlapping sessions can still finalize out of fact order, as today with several `ck worker`s).
- R12 — No hidden work: a blocked job never hides runnable work from claim. The earliest in-progress job is always claimable when its provider is available, and a claim finds runnable steps even when more than 200 blocked jobs come first in claim order.

### Token counts
- R7 — Token counts: for every model answer from an HTTP provider (DeepSeek, OpenCode Go), the input tokens, the cached input tokens (DeepSeek `prompt_cache_hit_tokens`, or OpenAI-style `prompt_tokens_details.cached_tokens`) and the output tokens are reported with the step result or the step failure — including answers rejected before or after parsing (truncated `finish_reason = length`, interrupted, empty, oversized, invalid JSON, invalid extraction). The server adds them once per lease-validated report: a stale-lease report adds nothing, and a repeated submission of the same step (preparation resend) does not add twice. Counts survive failure, retry and done (kept in the job's stats).
- R8 — Token totals shown: `ck status` prints one line with the token totals over all extraction jobs (done and unfinished); `ck status --json` carries the same numbers. The totals are reported usage: steps lost with a worker, and Claude/Codex CLI providers (no usage reported), add nothing and cause no error.

### Out of credit
- R9 — Provider pause owned by the server: when a worker reports that a provider answered HTTP 402 (a typed failure kind on the step failure report; reports without a kind stay ordinary failures), the server — after lease validation, in one transaction — keeps the job's step and progress, returns it to pending without backoff, clears its lease, and does not change `failures` or `job_failure_events`. It pauses that provider name for every claim of every job type, from the built-in and all remote workers; other providers stay claimable. Workers must be upgraded to report the typed kind; an older worker's 402 stays an ordinary failure.
- R13 — Pause timing: the wait is 5 minutes, then 10, 20, 40, capped at 60. A 402 from a step claimed before the current pause began does not advance or extend the pause; a success from such a step is kept but does not clear the pause. When the wait ends, claims for that provider resume; the first answer from a step claimed after that point decides: a completed successful HTTP response clears the pause and resets the wait, even if its model output is later rejected; 402 starts the next, longer wait. Failures other than 402 neither reset nor advance the pause; a report whose "provider answered" flag is set (for example HTTP 200 with empty content) counts as a success for the pause, while a timeout or connection error does not. (No single-probe gate: a 402 request is not billed, so a few parallel probes cost nothing.)
- R10 — Pause visible: while a provider is paused, `ck status` prints a line naming the provider, the reason (out of credit, HTTP 402) and the next try time; `ck status --json` carries it. After the pause clears, the line is gone.

## Interfaces and data
- Config: new `[jobs] workers` (integer 1–16, default 4) and `[jobs] tool_result_keep` (0 or 500–20,000, default 0); README `[jobs]` section documents both.
- `StepResult` and `StepFailure` gain optional token counts; `StepFailure` gains an optional failure kind (`out_of_credit`, `truncated`). Both reports gain optional "provider answered" metadata (the provider returned a completed HTTP success), independent of usage and output validation; absent means unknown (older clients). Older clients that send neither are accepted (fields default to none / ordinary failure).
- Job `stats` (done jobs) and job progress (unfinished) gain token counts; old stored progress without them loads with zero counts.
- Server keeps provider pause state (provider name, wait level, paused-since, next-try); whether it is persisted is the plan's choice — after a server restart, the first new 402 pauses again, with no job failure either way.
- `ck status` text gains a token totals line, a "waiting for an earlier session" count, and, when paused, a provider pause line; `ck status --json` gains the matching fields (docs/json.md).

## Edge cases and failures
- With K = 1,000: a tool result of exactly 2,200 chars → shown whole; 2,201 chars → trimmed (1,000 + marker + 1,000, 201 chars left out).
- A tool result whose text happens to start like a call (`word {`) → treated as a call and kept whole (the safe direction).
- Multi-byte text at a cut point → the cut moves to a char boundary; no broken chars.
- Escape-heavy tool text (control chars) whose trimmed JSON does not fit the room left → R2 fallback to piece splitting; no prompt over `max_input_chars`.
- A long tool output that collect split into several stored turns (64 KiB cap, src/collect/privacy.rs:8) → each stored turn is trimmed on its own.
- A stored turn that literally contains the marker wording → a quote of that stored text verifies (R4).
- An answer with more than 50 findings over many turns → redone as smaller parts (R11).
- The earliest in-progress job's lease expires → it returns to pending, stays in progress, is the next claimable step, and later jobs keep waiting (no deadlock: the earliest job never waits on anyone).
- The earliest in-progress job's provider is paused or has no worker → later jobs wait; that is intended and visible in `ck status` (waiting count, pause line).
- Two jobs with equal `order_at` → ordered by `id`.
- Mixed results from steps in flight when a pause starts → R13 rules.
- A provider answer without a `usage` object → no counts added, the step succeeds.
- `workers = 0` or 17 → config error naming `[jobs] workers` and its valid range.

## Must not change
- Quotes are verified against the full stored turn text with whitespace normalization and turn fallback; a fabricated quote rejects its finding — src/extract/output.rs `build_finding`; tests `quote_matches_with_collapsed_whitespace_and_wrong_turn_number`, `fabricated_quote_is_counted_and_the_rest_applied`.
- Stored session turns are never modified by trimming.
- Lossless piece splitting with overlap for turns that do not fit — prompt.rs tests `oversized_turn_is_split_into_lossless_pieces`, `piece_overlap_keeps_a_boundary_sentence_whole`.
- A prompt never exceeds the provider's `max_input_chars` (README.md:521).
- The retry schedule 1/4/16/64/256 min and the 5 automatic retries for failures other than out of credit — README.md:418-421, `provider_failure_backs_off_and_auto_retries`.
- Lease safety: one job is never claimed by two workers; a stale lease result is refused — `stale_lease_result_is_refused`.
- The judge freshness check, rejudge limit and merge supersession rules — `record_changed_after_the_judge_claim_is_judged_again`, `rejudge_limit_fails_the_job`, `older_finding_never_supersedes`.
- Claude/Codex CLI providers and older `ck worker` clients keep working.

## Acceptance criteria
- [ ] AC1 [R1] — With `tool_result_keep = 1000`: a tool result of 50,000 chars renders in the extract prompt as its first 1,000 chars, a marker naming 48,000 left-out chars, and its last 1,000 chars; a 2,200-char tool result renders whole; a 2,201-char one is trimmed; a 50,000-char `Write {...}` tool call and a long `apply_patch ...` call render whole (in pieces when needed, as today); every chunk of a call that collect split at 64 KiB renders whole, including a chunk that ends at 65,535 bytes before a multi-byte char; a 50,000-char user turn renders whole (in pieces, as today); multi-byte text at both cut points stays valid. With `tool_result_keep = 0` the extract prompt is byte-for-byte today's.
- [ ] AC2 [R2] — With `tool_result_keep = 1000`, a session of 100 tool results of 20,000 chars each, with `max_input_chars` 150,000, is extracted in fewer parts than before, and no prompt exceeds `max_input_chars`; at the minimum budget (32,000) with filled `already_extracted` and summary, an escape-heavy tool turn still produces prompts within the budget.
- [ ] AC3 [R2] — A job saved with `next_char` > 0 inside a tool turn finishes that turn with today's pieces, then trims later tool turns.
- [ ] AC4 [R3] — With `tool_result_keep = 1000` the extract system prompt contains the trimming, no-guessing and no-quote-across-the-marker rules; with 0 it has none of that text.
- [ ] AC5 [R4] — For a trimmed turn: quotes from its first 1,000 chars and from its last 1,000 chars are accepted; a quote including marker text not in any stored turn is rejected and counted in `rejected`; an authentic quote of left-out text is accepted.
- [ ] AC6 [R11] — An extract answer with 60 findings for a multi-turn part does not advance the job past those turns with 10 dropped; the turns are redone as smaller parts and all 60 supported findings can be kept; a single-turn part with 60 keeps today's behavior. A multi-turn answer truncated before valid JSON is returned is retried as smaller parts, completes without skipping turns, and counts usage from the truncated attempt once.
- [ ] AC7 [R5] — With `workers = 4` and a provider that answers after a delay, four steps are in flight at the same time; with `workers = 1` only one is; no more than 8 extraction jobs are in progress at once with `workers = 4`, also when automatic and manual retries requeue failed jobs while the cap is full (no deadlock: the in-progress jobs still finish and admission resumes).
- [ ] AC8 [R6] — Job B (later) finishes all extract steps while job A (earlier) is in progress: B makes no judge claim and applies nothing — also when all B's findings are new or decided locally — until A is done or failed; then B finalizes. When A has failed with a pending retry, B finalizes.
- [ ] AC9 [R6] — Reverse-completion test: two jobs stating the same fact with different values finalize in `(order_at, id)` order and leave the same record statuses as when run one at a time.
- [ ] AC10 [R12] — With more than 200 blocked jobs ahead in claim order, a claim still returns a runnable step (the earliest in-progress job's step, or a new job's extract step).
- [ ] AC11 [R7] — A fake DeepSeek answer with `usage {prompt_tokens: 1000, prompt_cache_hit_tokens: 600, completion_tokens: 200}` on each of two steps leaves the done job's stats with 2,000 input, 1,200 cached, 400 output tokens; an OpenAI-style `prompt_tokens_details.cached_tokens` answer counts the same; an answer without `usage` adds nothing.
- [ ] AC12 [R7] — Usage is still counted for an answer cut by `finish_reason = length`, an oversized answer, and an invalid extraction answer; a stale-lease report adds nothing; a resent submission adds once; a job that fails and is retried keeps its earlier counts.
- [ ] AC13 [R8] — `ck status` shows a token totals line summing done and unfinished jobs; `ck status --json` has the same numbers; docs/json.md matches.
- [ ] AC14 [R9] — A fake provider answering HTTP 402 to the built-in worker: the job returns to pending with its step and progress kept, `failures` and `job_failure_events` unchanged; no step routed to that provider is claimed by the built-in worker or a remote worker during the wait; a job routed to another provider is still claimed. A 402 report with a stale lease changes nothing.
- [ ] AC15 [R13] — Clock-controlled: waits run 5, 10, 20, 40, 60, 60 minutes; three 402s from steps claimed before the pause advance it once; a late success from a step claimed before the pause does not clear it; after the wait, a success clears the pause and the next 402 waits 5 minutes again; an HTTP 200 with empty content and no usage also clears it; a timeout does not.
- [ ] AC16 [R10, R6] — While paused, `ck status` prints the provider name, "out of credit (HTTP 402)" and the next try time, and `--json` carries it; blocked jobs show as a "waiting for an earlier session" count; both lines disappear when the condition clears.
- [ ] AC17 [R5, R1] — `[jobs] workers` accepts 1–16, defaults to 4, and rejects 0 and 17; `[jobs] tool_result_keep` accepts 0 and 500–20,000, defaults to 0, and rejects 499 and 20,001; each error names the key and range; README documents both.
- [ ] AC18 [R1, R2] (pre-merge measurement) — On a read-only copy of the owner's DB (snapshot time recorded), for a frozen list of 30 waiting extraction jobs (ids written down), the total serialized extract input (system + prompt chars over all parts) and the part count are recorded in `.works/faster-cheaper-extraction/measure.md` for `tool_result_keep` = 0 (baseline, revision 7fa71ed behavior), 1,000 and 2,000, with the baseline/candidate revisions, `max_input_chars`, the summary/title-context policy, and the exact command used.
- [ ] AC19 [R1, R4] (pre-merge evidence-visibility audit) — Using record-version history on the same DB copy, audit the distinct session-evidence groups (counting unit, denominator, coverage and unresolved source matches recorded; original finding boundaries are not assumed recoverable). Test quote visibility with today's whitespace normalization against the actual rendered text for `tool_result_keep` = 1,000 and 2,000; quotes crossing a cut boundary count as invisible unless another visible occurrence matches. Report the shares losing any quote and losing every quote, with examples, in `measure.md`. This measures evidence visibility, not extraction recall; it informs the owner's choice, it is not a merge gate.
- [ ] AC21 [R1, R7] (post-merge A/B, owner decision input) — On a copy of the owner's DB served by a second `ck serve` on another port (never 7878) with the owner's provider config (the API key is never read or printed), the same 10 sessions (ids and starting progress frozen) are extracted with `tool_result_keep` = 0 and = 2,000; each arm starts from the identical DB snapshot, restored before the arm, with all other jobs excluded, so one arm cannot change the other's judge candidates. `measure.md` records, per setting: reported input/cached/output tokens, extract and judge calls, findings accepted, and which findings of the uncut run have no counterpart in the cut run. The owner chooses the live setting from this.
- [ ] AC20 [R5, R7] (post-deploy observation, not a merge gate) — After deploy, extraction jobs done per hour, extract/judge call counts, reported tokens and failures over the first 2 hours are recorded in `measure.md` next to the pre-change baseline (2 jobs in 18 minutes on 2026-12-09).

## Out of scope
- Skipping sub-agent sessions or limiting extraction to recent sessions (owner kept sub-agent sessions; the last 2 weeks hold 80% of the work).
- A local LLM pre-summary step.
- Prices or money amounts inside ck: ck reports tokens only.
- Changing the judge prompt, candidate search, merge rules, or consolidation.
- Restricting quote verification to the visible text.
- Retrying the jobs that already failed with 402: an operations step after deploy (`ck jobs retry`), not code.
- Trimming user or assistant turns, or tool calls.
- Turning `tool_result_keep` on for the live server: the owner decides after AC21.

## Assumptions
- Default `[jobs] workers = 4` is safe for the owner: the server routes extraction to the DeepSeek HTTP provider, so extra workers are HTTP calls, not CLI processes — memory `ck-local-install.md`; owner asked for "several jobs at once".
- A 402 "Insufficient Balance" request is not billed, so parallel probes after a pause cost nothing — DeepSeek rejects the request before running the model.
