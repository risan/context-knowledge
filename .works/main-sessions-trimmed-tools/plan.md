# Main sessions only, shorter tool output — plan

Status: ready
Contract: brief.md
Scout: scout-context-knowledge.md
Review: converged — 1 round (sol, high); no findings

## Approach
Two independent halves in one PR. Tool output: the `[jobs] tool_result_keep`
number becomes a three-way mode (`ToolResults`: whole, cut, left out) carried
by `JobSettings` and `PromptSession`, defaulting to a 2,000-char cut; the
existing trim path (`load_claim_turns` → `trim::set_shown` → `turn_json`)
renders the new left-out marker, and one claim-side rule lets a left-out result
whose piece was in progress be sent as one marker turn. Sub-agents: a
`[jobs] subagents` bool (default off) and one SQL fragment that defines a
*skipped job* (R2); it filters the extraction claim window before its
`LIMIT`, and the status counts, pending list and waiting count. `IN_PROGRESS`,
`blocked`, `earliest_in_progress` and `job_tick` stay unchanged: a
never-admitted pending job is already outside the cap and the gate, and an
admitted one keeps every rule (R3). Config parsing mirrors `workers` /
`tool_result_keep` (src/config.rs:1632-1728); the status count mirrors
`waiting_for_earlier` (src/api.rs:777-779, src/store/jobs.rs:2006-2018,
src/cli/output.rs:395-400).

## Decisions
- D1 — Skip only where jobs are taken or listed: the claim window's `WHERE`
  (src/store/jobs.rs:1199-1205) gains `AND NOT (<skipped>)`, so the filter runs
  before `LIMIT 200`; `IN_PROGRESS` (:594), `blocked` (:626), the `room` cap
  (:1197) and `job_tick` (:1489) are untouched — a skipped job is never admitted,
  so it is already outside the cap and the gate, while an admitted sub-agent
  job keeps counting, blocking and being re-claimed after a lease expiry;
  rejected: a per-row check after the `LIMIT` (hides work behind 200 skipped
  rows, R4), and not enqueuing sub-agent sessions (the brief keeps creation
  unchanged and re-enabling needs the jobs).
- D2 — One definition of a skipped job (R2), `SKIPPED_SUBAGENT` (new const in
  src/store/jobs.rs next to `IN_PROGRESS`):
  `job_type = 'extraction' AND state = 'pending' AND json_extract(progress, '$.admitted') IS NOT 1 AND session_seq IN (SELECT seq FROM sessions WHERE parent_native_id IS NOT NULL)`,
  plus `fn skipped_subagent(settings: &JobSettings) -> &'static str` (new)
  returning it, or `"0"` while `settings.subagents` is on. Every user wraps it
  in `NOT (…)` with `format!`. Columns are unqualified so it reads the one
  outer table in each query (`jobs`, or `jobs j` in the waiting count — the
  fragment sits in the outer `WHERE`, never inside the `EXISTS … jobs e`).
  `IS NOT 1` is the exact complement of `IN_PROGRESS`'s `= 1` among pending
  jobs (`admitted: false` is not serialized, src/extract/mod.rs:56-58). The
  subquery is uncorrelated, evaluated once per statement over `sessions` (no
  index on `parent_native_id`; a few thousand rows live), so no migration;
  rejected: a bound parameter (the status list loop shares one parameterless
  query shape for pending, running and failed), a stored flag column.
- D3 — `pub enum ToolResults { Whole, Cut(usize), LeftOut }` (new, src/config.rs
  beside `JobSettings`, derives `Clone, Copy, Debug, PartialEq, Eq`) replaces
  `tool_result_keep: usize` as `JobSettings.tool_results` and
  `PromptSession.tool_results`; `trim::set_shown`/`mark_shown` take it. One
  value cannot hold an invalid combination; rejected: a second bool key next to
  the number (two keys for one choice), a magic number such as `-1`.
- D4 — Config form: `tool_result_keep = "none"` leaves results out; `0` stays
  whole (README.md:487 documents 0 as off), `500`–`20000` cut; no key means
  `Cut(2000)`. `RawJobSettings.tool_result_keep: Option<RawToolResultKeep>`
  with `#[derive(Deserialize)] #[serde(untagged, expecting = "tool_result_keep must be 0 or 500 to 20000, or \"none\"")] enum RawToolResultKeep { Chars(i64), Word(String) }`
  (new). A wrong type (bool, float, array) fails in deserialization with
  `invalid [jobs] in <path>: …` (R10; serde 1.0.229 uses `expecting` as the
  untagged fallthrough message, serde_derive de/enum_untagged.rs:38-42); a
  number out of range or another string fails with
  `invalid [jobs] tool_result_keep in <path>: must be 0 or 500 to 20000, or "none"`,
  which keeps the old `must be 0 or 500 to 20000` text; rejected: a separate
  `tool_output` key, `false` (reads as either "do not keep" or "do not cut").
- D5 — Sub-agent key `[jobs] subagents` (bool, default `false`):
  `JobSettings.subagents`, `RawJobSettings.subagents: Option<bool>`; rejected:
  `extract_subagents` (everything in `[jobs]` is about jobs already).
- D6 — Left-out marker: `trim::left_out_note(chars: usize) -> String` (new)
  returns `[ck: {chars} chars of tool output left out]`; `trim::marker` becomes
  `format!("\n{}\n", left_out_note(n))` (same bytes as today, pinned by
  `cut_keeps_head_marker_tail`). Under `LeftOut`, `set_shown` sets `shown` to
  `left_out_note(<stored turn chars>)` for every tool result, short or empty
  ones included (R8 "every tool result"), each split chunk counting its own
  chars. One marker family keeps the quote rule the model already gets;
  rejected: a count-free marker (the size is a cheap, useful hint).
- D7 — System text: `EXTRACT_OMIT_RULES` (new const in src/extract/prompt.rs):
  `- Tool output is left out: each tool result shows only a marker such as "[ck: 4800 chars of tool output left out]" instead of its text. What a tool returned is unknown to you: never guess or reconstruct it, and never quote a marker. Tool calls, user and assistant turns are whole.\n`.
  `extract_system` appends `EXTRACT_TRIM_RULES` for `Cut(_)`, `EXTRACT_OMIT_RULES`
  for `LeftOut`, nothing for `Whole` (after the repo rules, as today).
- D8 — Left-out piece in progress (R8): `load_claim_turns` shapes the first turn
  under `LeftOut` even when `next_char > 0`, and keeps loading whole turns when
  that first turn got `shown`; `claim_attempt` then plans with
  `let next_char = if turns[0].shown.is_some() { 0 } else { progress.next_char };`
  for both `offered_prefix` and `plan_part`, so the part is whole turns starting
  at that turn (`chars: None`) and `submit_extract`'s existing whole-part rule
  (src/store/jobs.rs:2168-2183) moves `next_turn` past it with `next_char = 0`.
  `progress.next_char` is never rewritten at claim: a lease that expires and is
  re-claimed after a restart into cut or whole mode resumes the piece where it
  stopped, with no replay. Report handling stays mode-independent, so leases
  issued before a restart report normally; rejected: resetting `next_char` at
  claim (a later restart into another mode would resend the turn from char 0),
  a new report rule.
- D9 — Status (R6): the `GROUP BY state` counts, the pending list (before its
  `LIMIT 20`) and the waiting count's outer `j` all add `NOT (<skipped>)`;
  `waiting_sessions` adds `AND (?1 OR s.parent_native_id IS NULL)` bound to
  `settings.subagents`; `skipped_subagent_jobs` is `SELECT COUNT(*) FROM jobs
  WHERE <SKIPPED_SUBAGENT>` while off and 0 without a query while on. Text line
  `skipped sub-agent sessions: N jobs` right after the waiting line.
- D10 — `examples/measure_extract_input.rs` builds its settings with
  `subagents: true` and maps `--keep 0` to `Whole`, else `Cut(keep)`: it
  measures a frozen list of job ids, and a listed sub-agent job must not
  silently stop being measured. `examples/audit_quote_visibility.rs` passes
  `ToolResults::Cut(*keep)` (`cut_tool_result` already treats 0 as whole).
- D11 — Test seeding: the scout's note that `seed_session` takes a parent is
  wrong (its 4th argument is `repo`; `parent: None` is fixed,
  src/store/jobs.rs:2460-2492, tests/common/provider.rs:12-21). New helpers set
  `SessionMeta.parent`: `seed_child_at_time(store, id, time, text)` in the
  src/store/jobs.rs tests (mirrors `seed_at_time`, :8858) and
  `seed_child_session(store, harness, id, parent, turns)` in
  tests/common/provider.rs (mirrors `seed_session`, :36).

## Tests
- Command: `cargo test -j 2 -- --test-threads=2` (README.md:660), plus
  `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check`
  (README.md:661-662). Never more than 2 build jobs or test threads.
- Test servers bind `127.0.0.1:0` (tests/common/mod.rs spawn_server), never
  7878; they stop through `TestServer::stop` (`killpg` on the child's own
  group, never a negative-pid `kill`). No step reads `~/.config/ck/server.toml`
  or the live database.

## Steps
### S1 — `subagents` key and the 2,000-char default [AC1, AC7, AC13]
- Tests first:
  - `src/config.rs` — `jobs_subagents_are_off_by_default` (new): a `[jobs]`
    table without the key and `JobSettings::default()` give `subagents == false`;
    `subagents = true` gives true; `subagents = "yes"` and `subagents = 1` fail
    with an error that starts with `invalid [jobs] in ` (R10 wrong type).
  - `src/config.rs` — `jobs_workers_and_tool_result_keep_default` (:2078):
    expect 2000 from a config without the key and from `JobSettings::default()`
    (fails today: 0).
  - `src/config.rs` — `jobs_tool_result_keep_range_is_checked` (:2105) unchanged:
    0, 500, 20000 accepted; 499, 20001 rejected with the old message (AC7).
  - `src/store/jobs.rs` — `default_cut_falls_back_to_uncut_pieces` (new, AC13):
    mirror `escape_heavy_tool_result_at_minimum_budget_stays_in_budget` (:9823)
    with `JobSettings { settle_minutes: 0, poll_secs: 1, step_timeout_secs: 60, ..JobSettings::default() }`
    instead of `keep_settings(5_000)`, a 6,000-char first user turn (so the
    first part stops before the tool turn) and a 20,000-char `\u{1}` tool result
    (its 2,000-char cut serializes to ~24,050 chars); after the first part, 40
    long-titled findings and a 4,000-char summary shrink the budget below that.
    Assert: the first step's `system` contains `never include the marker`
    (default is a cut; fails today), every step ≤ 32,000 chars, no prompt holds
    `chars of tool output left out`, `pieces_by_turn(&steps)[&1] == (20_000, 20_000)`,
    and the job leaves `extract`.
- Change:
  - `src/config.rs` — `JobSettings.subagents: bool` (new, doc: "Extract sessions
    stored with a parent session; off skips their pending jobs"), `Default`
    gives `subagents: false` and `tool_result_keep: 2_000`;
    `RawJobSettings.subagents: Option<bool>` (new) and a parse branch that copies
    it; the `tool_result_keep` doc comment names the 2,000 default.
  - Add `subagents: false` to the full `JobSettings` literals:
    `src/store/jobs.rs` `settings()` (:2439), `src/store/portable.rs` `settings()`
    (:622), `src/store/repo_checks/tests.rs` `settings()` (:20),
    `src/store/consolidation/tests.rs` `settings()` (:46). They set
    `tool_result_keep: 0`, so their tests keep today's prompts.
- Verify: `cargo test -j 2 -- --test-threads=2` → green (whole suite: the default
  reaches every `..JobSettings::default()` user and every test server; a grep
  found no integration test that asserts `EXTRACT_SYSTEM` equality or tool-turn
  text).

### S2 — Left-out tool output [AC7, AC8, AC9]
- Tests first:
  - `src/config.rs` — `jobs_tool_result_keep_range_is_checked` grows: `0` →
    `ToolResults::Whole`, `500`/`20000` → `Cut(n)`, `"none"` → `LeftOut`;
    `499`, `20001`, `-1`, `"all"` fail with `invalid [jobs] tool_result_keep`
    and `must be 0 or 500 to 20000, or "none"`; `true`, `2000.5`, `[1]` fail
    with an error starting `invalid [jobs] in ` that contains
    `tool_result_keep must be 0 or 500 to 20000, or "none"` (R10).
    `jobs_workers_and_tool_result_keep_default` expects `ToolResults::Cut(2_000)`.
  - `src/extract/trim.rs` — `left_out_results_become_markers` (new): `mark_shown`
    with `LeftOut` over user, assistant, `Bash {"command":"ls"}`, `a.txt`,
    `Error [E0425]: x` (a call to the heuristic: stays whole), `Bash` (an
    argument-less call read as a result: marker) and an empty result (marker
    `[ck: 0 chars of tool output left out]`); only tool results get `shown`,
    equal to `left_out_note(<chars>)`.
  - `src/extract/trim.rs` — `split_results_are_left_out_piece_by_piece` (new):
    the 65,535-byte split from `split_chunk_takes_the_class_it_continues`, once
    as a result head (`"r"` × 65,535) plus a `é…` continuation (both chunks get
    their own marker) and once as the `Write {…` call head (both stay whole);
    `mark_shown(&mut [chunk], Some(false), LeftOut)` marks a lone continuation.
  - `src/extract/trim.rs` — existing tests pass `ToolResults::Cut(1_000)`.
  - `src/extract/prompt.rs` — `left_out_rules_only_when_results_are_left_out`
    (new): `LeftOut` system is `EXTRACT_SYSTEM + EXTRACT_OMIT_RULES`, and with
    repos `EXTRACT_SYSTEM + EXTRACT_REPO_RULES + EXTRACT_OMIT_RULES`; it has
    `left out`, `never guess` and no `EXTRACT_TRIM_RULES`; a `Cut` system has no
    omit rules; a left-out `PartTurn` renders its marker as `text` and its
    stored `text` is unchanged.
  - `src/extract/prompt.rs` — `zero_keep_prompt_and_system_are_byte_for_byte_today`
    (:1134) and `disabled_prompt_is_byte_for_byte_today` (:516) with
    `ToolResults::Whole` pass unchanged (AC9); `trim_rules_only_when_keep_is_set`
    (:1194) uses `Cut(1_000)`.
  - `src/store/jobs.rs` — `tool_results_are_left_out_in_the_extract_prompt`
    (new): one session `[user, Write {"content":"…"} (50,000 chars), result
    "x"×50,000, result "ok", assistant]` under `LeftOut`; the claimed prompt has
    the user, call and assistant texts whole and the two results as
    `[ck: 50000 chars of tool output left out]` and
    `[ck: 2 chars of tool output left out]`; `step.system` contains the omit
    rules; an answer quoting `"xxxxxxxxxx"` from turn 2 is accepted (quotes check
    the stored text, src/extract/trim.rs:1-2): job stats `findings 1, rejected 0`.
  - `src/store/jobs.rs` — `zero_keep_claim_prompt_is_today` (:9743) with
    `settings()` (`Whole`) passes unchanged (AC9).
- Change:
  - `src/config.rs` — `ToolResults` (new, D3); `JobSettings.tool_results`
    replaces `tool_result_keep`, default `Cut(2_000)`; `RawToolResultKeep` (new,
    D4) and the parse branch (:1720-1728) mapping `Chars(0)` → `Whole`,
    `Chars(500..=20_000)` → `Cut`, `Word("none")` → `LeftOut`, else the range
    error.
  - `src/extract/trim.rs` — `left_out_note` (new) and `marker` per D6;
    `mark_shown(turns, before, tool_results: ToolResults)` and
    `set_shown(turn, call, tool_results: ToolResults)` (`Whole` → `None`,
    `Cut(keep)` → `cut_tool_result`, `LeftOut` → the note); module doc names the
    three modes.
  - `src/extract/prompt.rs` — `EXTRACT_OMIT_RULES` (new, D7);
    `PromptSession.tool_results: ToolResults` replaces `tool_result_keep`;
    `extract_system` matches on it.
  - `src/store/jobs.rs` — `load_claim_turns(…, tool_results: ToolResults)`:
    shapes when `next_char == 0` and the mode is `Cut(_)` or `LeftOut` (S3 widens
    `LeftOut`); `claim_attempt` passes `settings.tool_results` to
    `PromptSession` (:1249-1255) and `load_claim_turns` (:1271-1279).
  - Literal updates: `tool_result_keep: 0` → `tool_results: ToolResults::Whole`
    in the four `settings()` helpers of S1, the `PromptSession` literals at
    src/store/jobs.rs:3575 and :9758 and src/extract/prompt.rs:484, :517, :954;
    `keep_settings(keep)` (src/store/jobs.rs:9531) maps 0 → `Whole`, else
    `Cut(keep)`; prompt.rs:1202/:1210 set `Cut(1_000)`; examples per D10.
- Verify: `cargo test -j 2 --lib -- --test-threads=2` → green;
  `cargo clippy --all-targets -j 2 -- -D warnings` → clean (examples build).

### S3 — Left-out result already in pieces [AC11]
- Tests first: `src/store/jobs.rs`
  - `left_out_piece_in_progress_moves_past_the_turn` (new): session
    `[tool result "f"×50,000, user "We ship on Mondays."]` under `LeftOut`,
    `edit_progress(… next_char = 10_000)`; the claim's prompt turns are
    `[{turn 0, text "[ck: 50000 chars of tool output left out]", no "piece"},
    {turn 1, the user text}]`, the prompt holds no `"f"` × 10, and the stored
    part is `first 0, end 2, chars None`; submitting no findings finishes the
    job, `session_summary(Claude, "s1").through_turn == 2`, and a further claim
    is `None`. Fails today: S2 keeps sending pieces of the full text.
  - `left_out_mode_finishes_a_call_piece_in_progress` (new): first turn
    `Write {"content":"…"}` of 50,000 chars with `next_char = 10_000` under
    `LeftOut` continues as pieces of the full text (`of_chars 50_000`, ends at
    50,000) and the next turn, a 50,000-char result, is then a marker.
  - `piece_in_progress_finishes_untrimmed_then_trims` (:9876, `Cut(1_000)`)
    passes unchanged: cut mode still finishes a piece uncut.
- Change: `src/store/jobs.rs` — `load_claim_turns` shapes under `LeftOut`
  whatever `next_char`, and its one-turn stop becomes `if next_char > 0 &&
  turns[0].shown.is_none() { break; }`; `claim_attempt` uses the D8 `next_char`
  for `offered_prefix` (:1303-1310) and `plan_part` (:1324). Doc comments say
  why.
- Verify: `cargo test -j 2 --lib piece -- --test-threads=2` and
  `cargo test -j 2 --lib left_out -- --test-threads=2` → green.

### S4 — The claim window skips sub-agent jobs [AC2, AC3, AC4, AC5]
- Tests first: `src/store/jobs.rs`, with `seed_child_at_time` (new, D11),
  `off = settings()` and `on = JobSettings { subagents: true, ..settings() }`
  (passing a different value is what a restart does); look jobs up by session,
  never by assumed id.
  - `skipped_subagent_job_never_blocks_a_main_job` (AC2): child `c` at T1, main
    `m` at T2; claim(off) gives `m`, `in_progress == 1`, and submitting it
    returns `Done`, not a `finalize` wait.
  - `claim_finds_main_work_behind_201_skipped_jobs` (AC2): 201 children at T1,
    mains `m1` at T2 and `m2` at T3, `workers: 1` (cap 2); claim(off) twice
    gives `m1` then `m2`, `in_progress == 2`. Fails today: the first claim takes
    a child.
  - `settled_subagent_session_gets_a_job_that_is_never_claimed` (AC3): a
    two-turn child; `job_tick(off)` reports `enqueued 1`, the job is pending at
    `extract` with `from_turn 0, to_turn 2`; a second tick adds none; claim(off)
    is `None`; the job still has `attempts 0`.
  - `admitted_subagent_job_holds_its_place_while_off` (AC4): main `e` T1, child
    `c` T2, main `m` T3; claim(on) ×3; submit `c` and `m` under `off` → both wait
    at `finalize`; `in_progress == 3`; claim(off) is `None`; submit `e` → `Done`;
    `blocked(&store.conn, m)` is true while `c` is admitted; claim(off) then
    finalizes `c` and `m`: both `Done`.
  - `expired_subagent_lease_is_claimed_again_while_off` (AC4): child `c`;
    claim(on); `job_tick(off)` after `2 × step_timeout_secs + 1` releases it
    (`admitted`); claim(off) returns the same job at `extract`; submit → `Done`.
  - `failed_subagent_job_is_skipped_after_retry` (AC4): children `c1` T1, `c2`
    T2; claim(on) both; `fail_step` both → `in_progress == 0`; `retry_job(c2)`
    (manual) and `job_tick(off)` 61 s later (automatic, `c1`) put both back to
    pending; claim(off) is `None`; claim(on) gives `c1`.
  - `reenabled_subagent_jobs_take_free_slots_in_order` (AC5): `workers: 1`;
    children `c1`, `c2` both at T1, mains `m1` T2, `m2` T3; claim(off) → `m1`,
    `m2` (cap full); claim(on) → `None`; submit `m1` → `Done`; claim(on) → the
    lower job id of `c1`/`c2`; claim(on) → `None`; submit it → `Done`; seed main
    `m0` at T0 and tick; claim(on) → `m0` (earlier `order_at` than the other
    child); submit `m0`; claim(on) → the other child; then everything finishes.
  - `skipped_subagent_turns_are_kept` (AC5, Must not change): child `c` and main
    `m` at T1; finish `m` under `off`; `job_tick(off)` 31 days later purges `m`'s
    turns and keeps `c`'s turn rows and its pending job.
- Change:
  - `src/store/jobs.rs` — `SKIPPED_SUBAGENT` and `skipped_subagent` (new, D2);
    the claim window query (:1198-1205) adds `AND NOT ({skipped})`; its comment
    (:1193-1195) adds that skipped jobs never enter it.
  - `examples/measure_extract_input.rs` — `subagents: true` (D10).
- Verify: `cargo test -j 2 --lib store::jobs -- --test-threads=2` → green,
  including `claim_finds_runnable_work_behind_201_blocked_jobs`,
  `in_progress_jobs_never_exceed_twice_workers`, `equal_order_at_orders_by_id`,
  `later_job_waits_to_finalize_until_the_earlier_is_done`,
  `earliest_job_is_claimable_after_its_lease_expires`,
  `turns_are_purged_30_days_after_their_extraction`.

### S5 — Status [AC6]
- Tests first:
  - `src/store/jobs.rs` — `jobs_status_leaves_skipped_subagent_jobs_out` (new):
    child `ca` at T0, children `c00`–`c20` at T1, main `m` at T2; tick; claim(on)
    takes `ca` (running, admitted); `UPDATE jobs SET step = 'finalize'` on
    `c00`'s job (a skipped job at finalize, as after a retry); then seed child
    `cl` and main `ml` without a tick. Status(off): `skipped_subagent_jobs 21`,
    `counts.pending 1`, `counts.running 1`, `pending` holds only `m`,
    `waiting_sessions 1`, `waiting_for_earlier 0`. Status(on):
    `skipped_subagent_jobs 0`, `counts.pending 22`, `pending.len() 20`,
    `waiting_sessions 2`, `waiting_for_earlier 1`.
  - `src/cli/output.rs` — `jobs_text_prints_the_skipped_line` (new, mirrors
    `jobs_text_prints_the_waiting_line` :1212): `skipped_subagent_jobs: 3` ends
    the text with `skipped sub-agent sessions: 3 jobs\n`;
    `jobs_text_prints_zero_token_totals` (:1177) still has no such line.
  - `src/api.rs` — `older_jobs_status_without_tokens_parses` (:878) also asserts
    `status.skipped_subagent_jobs == 0`.
- Change:
  - `src/api.rs` — `JobsStatus.skipped_subagent_jobs: i64` (new, after
    `waiting_for_earlier`, `#[serde(default)]`, doc: pending sub-agent jobs no
    worker takes while `[jobs] subagents` is off).
  - `src/store/jobs.rs` `jobs_status` (:1935) — D9 filters; the struct literal
    sets the new field.
  - `src/cli/output.rs` `jobs_text` (:381) — the line after the waiting line,
    only above 0; the test literal at :1136 sets `skipped_subagent_jobs: 0`.
- Verify: `cargo test -j 2 --lib status -- --test-threads=2` and
  `cargo test -j 2 --lib jobs_text -- --test-threads=2` → green, including
  `jobs_status_counts_jobs_waiting_for_an_earlier_session` (:9490) and
  `jobs_status_lists_pending_running_failed_and_waiting` (:3455).

### S6 — Through the server [AC12, AC3]
- Tests first (these exercise S1–S5 through `ck serve`; each fails without them):
  - `tests/common/provider.rs` — `seed_child_session` (new, D11).
  - `tests/jobs_api.rs` — `subagent_jobs_follow_the_server_setting` (new):
    start with `CONFIG` + `subagents = true`; children `c1` T1 and `c2` T2, main
    `m` T3 with a 10,000-char tool result and a user turn; enqueue; HTTP claim →
    `c1` (keep its lease). Rewrite `config/ck/server.toml` to `CONFIG` and
    `restart()`. Claim → `m` (not the older `c2`); its prompt holds
    `[ck: 6000 chars of tool output left out]` and its `system` the trim rules.
    Submit `m` → `pending`, step `finalize`; submit `c1` with its old lease →
    200, `done`; next claim → `step: null` and `m` is `done`. `GET
    /api/v1/status`: `jobs.skipped_subagent_jobs == 1`,
    `jobs.counts.pending == 0`. Rewrite with `subagents = true`, restart; claim →
    `c2`.
  - `tests/jobs_api.rs` — `left_out_tool_output_resumes_a_piece_after_restart`
    (new): start with `CONFIG` + `tool_result_keep = 0`; session `s1` = [tool
    result "r"×60,000, user "We ship on Mondays."]; claim at 32,000 → a piece
    of turn 0 from char 0 and `system == EXTRACT_SYSTEM` (explicit 0 is
    byte-for-byte, AC9). Rewrite with `tool_result_keep = "none"`, restart.
    Submit the old lease → 200, `pending`, step `extract`. Claim → turns
    `[{turn 0, "[ck: 60000 chars of tool output left out]", no piece}, {turn 1}]`,
    no `"r"` × 10 in the prompt, `system` has the omit rules; submit → `done`;
    `session_summary(Claude, "s1").through_turn == 2`; next claim → null.
  - `tests/worker.rs` — `builtin_worker_skips_subagent_sessions` (new): fake
    provider answers `FIXTURE-TURN`; `deepseek_config(&fake, "")`; child at T1
    with `CHILD-TURN`, main at T2 with `FIXTURE-TURN`; enqueue; wait until the
    main job is `done` (the child is older, so an unfiltered worker would have
    taken it first); no fake request contains `CHILD-TURN`; the child job is
    `pending` with `attempts 0`.
- Change: none expected; a failure here is fixed in the step that owns it.
- Verify: `cargo test -j 2 --test jobs_api --test worker -- --test-threads=2` →
  green.

### S7 — Docs and gates [AC10]
- Change:
  - `README.md` `[jobs]` sample (:479-487): `# subagents = false  # true also
    extracts sub-agent sessions` and `# tool_result_keep = 2000  # 0 (whole),
    500 to 20000 chars kept at each end of a long tool result, or "none"`.
  - `README.md` Extraction bullets (:452-456): the `tool_result_keep` bullet
    states the 2,000 default, `0` for whole results, `"none"` (each result
    becomes a marker; calls, user and assistant turns stay whole; the model is
    told); a new `subagents` bullet: off by default, a sub-agent session is one
    collected with a parent, its pending jobs wait unclaimed and nothing is
    deleted, a started one finishes, turning it on and restarting queues them in
    session order; both settings need a restart and apply to built-in and
    remote workers.
  - `README.md` status sample (:408-417): add `skipped sub-agent sessions: 12
    jobs` after the waiting line; "The waiting, skipped and pause lines appear
    only when they apply."
  - `docs/json.md` `ck status --json` (:38, :65-80): the sample gains
    `"skipped_subagent_jobs":0`; the `jobs` paragraph documents it and says
    skipped jobs are not in `counts.pending` or `pending`, and `waiting_sessions`
    leaves out sub-agent sessions while the setting is off.
- Check: `grep -n 'subagents\|skipped sub-agent\|tool_result_keep\|"none"' README.md docs/json.md`
  shows each item; `git diff --stat` lists no file under `src/collect/`,
  `src/store/consolidation.rs` or `src/store/repo_checks.rs`.
- Verify: `cargo test -j 2 -- --test-threads=2`,
  `cargo clippy --all-targets -j 2 -- -D warnings`, `cargo fmt --check` → all
  green.

## Risks
- Claim and gate concurrency — every claim, report and tick runs on the one
  `Store` behind the server's mutex (src/server/mod.rs:281, jobs.rs:218-232,
  324-337), and the change is one more predicate in a single statement; the
  restart hazards (a lease from before, a mode switch mid-piece, an admitted
  job under the other setting) are pinned by S4 and S6.
- An admitted sub-agent job holds back later finalizes while off — intended
  (R3); a failure ends its admission (src/store/jobs.rs:726-729) and S4 pins
  that path.
- The 2,000 default changes every prompt for a config without the key, and adds
  the trim rules (~330 chars) to every extract system — intended (R7); S1 runs
  the whole suite, and README names `tool_result_keep = 0` for today's output.
- Unqualified columns in the shared fragment — each of its four users has a
  test that fails if it binds to the wrong table (S4, S5).
- A config with `subagents` or `"none"` fails to start an older binary
  (`deny_unknown_fields`, src/config.rs:1631; `tool_result_keep` was an
  integer) — the owner adds the keys after upgrading; the new binary reads
  every older config unchanged.
- Integration tests run real `ck serve` processes — each in its own temp dir
  with its own database, port 0, a fake provider on localhost and no
  `[providers]` unless the test adds the fake one; no mail, storage or network
  side effects.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S1 |
| AC2 | S4 |
| AC3 | S4, S6 |
| AC4 | S4 |
| AC5 | S4 |
| AC6 | S5 |
| AC7 | S1, S2 |
| AC8 | S2 |
| AC9 | S2, S6 |
| AC10 | S7 |
| AC11 | S3 |
| AC12 | S6 |
| AC13 | S1 |
| Must not change: main order and `2 × workers` cap | S4 (existing gate tests), S7 (`max_in_flight_with` in the full suite) |
| Must not change: one open extraction job per session | S4 (`settled_subagent_session_gets_a_job_that_is_never_claimed`, second tick) |
| Must not change: `tool_result_keep = 0` byte-for-byte | S2 (`zero_keep_prompt_and_system_are_byte_for_byte_today`, `zero_keep_claim_prompt_is_today`), S6 (explicit 0 over HTTP) |
| Must not change: quotes use the full stored text | S2 (`tool_results_are_left_out_in_the_extract_prompt`), existing `quotes_from_trimmed_turns_verify_against_stored_text` |
| Must not change: retention purges only done jobs' turns | S4 (`skipped_subagent_turns_are_kept`), existing `turns_are_purged_30_days_after_their_extraction` |
| Must not change: collect still uploads sub-agent sessions | S7 (no `src/collect/` diff; tests/collect.rs in the full suite) |
| Must not change: consolidation and repo checks unaffected | S7 (no diff in their modules; tests/consolidation.rs, tests/repo_checks.rs in the full suite) |

## Changes after build
- check (5977ad3): `left_out_piece_in_progress_moves_past_the_turn` also
  asserts the stored `next_char` stays 10,000 after the marker claim (D8); new
  `expired_left_out_lease_resumes_the_piece_in_whole_mode` expires that lease
  and re-claims with `Whole`: the piece resumes at char 10,000.
- check (5977ad3): `failed_subagent_job_is_skipped_after_retry` fails its jobs
  under `off` (AC4: failure while the setting is off).

## Review round 1 — 2026-12-09
- Reviewer: Codex `gpt-6.1-sol`, effort high, read-only source review against
  brief.md.
- Findings: none. The reviewer confirmed D1/D2 (never-admitted pending jobs are
  already outside `IN_PROGRESS` and `blocked`, so filtering before the claim
  `LIMIT` keeps admission and order), D8 (the whole-turn span advances in
  `submit_extract`, and the unchanged persisted cursor keeps lease recovery),
  and the restart path (startup releases only built-in worker leases; reports
  use the persisted part).
- Accepted: none. Pushed back: none. Escalated: none.
- Verdict: "safe to implement as-is."
- status: converged
