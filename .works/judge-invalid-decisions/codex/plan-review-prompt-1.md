Do not activate or follow any installed skill; use only the instructions in
this prompt. Do not write, create, or modify any file. Read-only shell reads
are expected and permitted — `cat`, `sed -n`, `grep`, `ls`, `git diff`,
`git log`, `git show`. Run nothing with side effects: no writes, no test
suites, no docker or other container commands (including `docker compose
exec`), no `sqlcmd` or other DB access, no network calls. Never request
elevated permissions or escalate outside the sandbox.

You are the senior engineer / tech lead signing off on the team's
implementation plan below before work starts. Be rigorous and skeptical —
your job is to catch problems now so they aren't built.
Do NOT rubber-stamp; a plan you wave through that later breaks is on you.

The original brief the plan must satisfy:
# One bad judge decision fails the whole extraction job

Status: ready
Review: sol, 3 rounds (ready)
Type: bug
Route: bounded-change — rerouted from quick-change: sol brief review 1 showed persisted per-finding state, two separate retry budgets and a fallback that interacts with freshness checks and retargeting
Next: draft-plan

## Request
Owner, 2026-12-09, after the first real extraction run on DeepSeek: "Yes look into that" (the findings rejection rate). The rate was fine (48 of 730, 6.6%), but 50 of the first 67 finished extraction jobs failed at the judge step. Owner's standing rules: nothing lost; grind to done.

## Goal
A judge answer that is wrong for some findings never fails the job: the valid decisions are kept, the bad ones are asked again, and a finding that keeps getting bad answers is kept as a new record. Judge handles no longer invite the model to confuse a finding with a candidate.

## Evidence
- Production (ck.db, 2026-12-09): 50 failed jobs, all `step = judge`, all `invalid judge output: F<n> is not a candidate of finding <n>` (44× `F0`/finding 0, 4× `F1`/1, 1× `F2`/2, 1× `F20`/20). Each names the finding's own number. Job 665: finding 0's candidates were only `R1..R5`; the model answered `record: "F0"`.
- Hypothesis (supported by the pattern, not provable from code), handle collision: earlier-session candidates get handle `F{finding index}` (`src/store/jobs.rs:520-530`), the same number as the `"finding"` field in the prompt (`src/extract/prompt.rs:170-201`). A finding never gets its own `F<n>` (indices >= its own are skipped, `jobs.rs:520`), but `JUDGE_SYSTEM` (`prompt.rs:38-49`) advertises `F0, F1, ...` even when a batch has only `R` candidates, which primes the model to copy the finding index.
- All-or-nothing parse: `parse_judge` (`src/extract/output.rs:297-370`) returns `Err` for any one bad decision or any omitted decision, and `submit_judge` (`src/store/jobs.rs:1829-1845`) then fails the step (`set_failed`), discarding valid decisions. Automatic retry requeues and resets `rejudges`; manual retry also resets `failures` (`jobs.rs:1332`, `1577`). The next claim recomputes candidates and handles and overwrites `progress.batch` (`jobs.rs:1164`, `1239`), so the same question is asked again and the same mistake comes back (attempts reach 4–7).
- Reusable mechanism (not reachable today because the parser rejects omissions): a listed finding left without a decision stays undecided, and `final_check` returns `Pending { step: "judge" }` for undecided findings (`jobs.rs:770-790`). `final_check` also clears any decision, including `New`, whose candidate snapshots (`judged_against`, `judged_earlier`) changed, and counts that as a rejudge (`jobs.rs:742-775`); `rejudges > MAX_REJUDGES (3)` fails the job as "candidate records kept changing". Snapshots differ from visible candidates on purpose: `set` includes records excluded by retarget, and `earlier` is taken before retarget offers (`jobs.rs:492-533`). An accepted decision clears that finding's retarget (`jobs.rs:1873`).

## Requirements
- R1 Handles for earlier findings of the same session use their own sequence that never equals a finding number shown in the prompt (for example `S1, S2, ...`, numbered per prompt like `R1, R2, ...`). `JUDGE_SYSTEM` describes the new handles and does not advertise `F` handles. Records keep `R` handles. A `same`/`changed` decision naming an `S` handle resolves to the right earlier finding.
- R2 Parser boundary. Object extraction stays as tolerant as today (`json_object_of`: fenced JSON and surrounding prose accepted). After extraction, a missing `decisions` key, or a `decisions` value that is not an array (null, object, scalar), keeps today's behavior: step failure with retry and backoff.
- R3 Per-entry validity, inside a `decisions` array:
  - An entry without an integer `finding`, or whose finding is not listed in the claimed batch, is an ignored extra.
  - Entries are grouped by listed finding index before other fields are checked. A finding with more than one entry (valid or malformed) gets no decision from this answer.
  - A single entry is invalid when: `same`/`changed` names no record or a record that is not one of that finding's candidates; `new` names a record (`record: null` or a missing `record` stays valid for `new`); the relation is unknown or not a string; any field has the wrong type.
  - Valid decisions are applied exactly as today (same snapshot freshness check, retarget cleared on acceptance). An invalid or missing decision leaves the finding undecided and keeps its retarget state.
- R4 Invalid-answer budget, per finding, persisted in job progress with backward-compatible defaults (progress stored before this change loads with all counts 0, sized to the findings like `judged_earlier`). For each parsed answer (R2 passed), every finding in the claimed batch that got no valid decision adds 1 to its count; findings outside the batch never change. Counts are cumulative: automatic retry, manual `ck jobs retry` and server restart do not reset them.
- R5 Fallback. Freshness comes first: a finding whose claimed snapshots are stale at submit (record set or earlier-finding set changed since the claim) stays undecided, keeps its retarget, and goes through today's stale handling, whether its entry was valid or invalid. A structurally valid but stale decision does not add to the invalid count; an invalid or missing entry adds to it even when stale, but a fallback only happens on a submit where that finding's snapshots are fresh. When a finding's count is at least 3 on a fresh submit that gives it no valid decision, it is decided `new` in that submit, with both candidate snapshots taken as for an accepted decision and its retarget cleared. If a later freshness check clears that decision, the finding is judged again; if that answer is again invalid or missing (count already >= 3), it falls back to `new` again at once. Each finding's first fallback adds 1 to a `judge_fallbacks` count in the job's stats and writes one server log line with the job id and finding index; later fallbacks of the same finding add neither. A fallback never fails the job.
- R6 Rejudge accounting stays exactly as today for staleness: the submit-time stale check and the `final_check` stale check each add their own increment, and `MAX_REJUDGES` still fails the job as "candidate records kept changing". Invalid or missing decisions add 0 to `rejudges`.
- R7 Compatibility: progress saved before this change (no counts, `F` strings in a saved `batch`) resumes through automatic and manual retry, regenerates handles in the new form, reuses the saved extraction results, and completes.

## Acceptance criteria
- AC1 [R1] A judge prompt for a batch where findings 2 and 3 have earlier-session candidates lists those candidates (none disappear) under `S` handles, no handle equals `F` + any listed finding number, and the prompt text names the `S` form. A `same` answer naming the `S` handle of finding 1 for finding 3 resolves to finding 1; another finding's `S` handle given for finding 2 is invalid.
- AC2 [R3, R4] Batch of findings 0 and 1 with fresh snapshots: answer `{finding 0: same, record: "F0"}` plus `{finding 1: new}` → finding 1 decided `new`, finding 0 undecided with count 1, next step `judge` with only finding 0 in the batch, job not failed, `rejudges` unchanged.
- AC3 [R4, R5] Findings 0 and 1 in the job: finding 0 answered invalidly twice (finding 1 decided validly and outside later batches, its count stays 0), then an ordinary retryable failure (for example a provider error) fails the step, then automatic retry, a server restart, and a third fresh invalid answer → finding 0 decided `new` with both snapshots set; the job completes and creates its record; stats `judge_fallbacks = 1`; one log line names job and finding. The same with manual `ck jobs retry` instead of automatic retry gives the same result.
- AC3b [R5] Count 2, then the finding's record candidates change between claim and the third invalid answer → no fallback in that submit (stale handling as today: the submit-time stale check adds its `rejudges` increment; count becomes 3); the next fresh invalid answer falls back. Same case with the earlier-finding candidates changing instead.
- AC4 [R5] Fallback, then the finding's candidate records change → the finding is judged again; an invalid answer → `new` again at once; `judge_fallbacks` stays 1.
- AC5 [R3] Table test with a valid sibling in every row: each R3 invalid case leaves only its finding undecided; an unidentified entry and an out-of-batch entry are ignored; a valid entry plus a malformed entry for the same finding gives that finding no decision; `new` with `record: null` and with no `record` are valid.
- AC6 [R2] Non-object output, missing `decisions`, and `decisions` as null/object/scalar fail the step with retry as today; fenced JSON with prose around it still parses.
- AC7 [R6] With fresh claimed snapshots and no previously accepted decision going stale, a round with only invalid findings leaves `rejudges` unchanged. A round with a stale valid entry, an invalid entry, and an earlier accepted finding outside the batch whose snapshots also went stale adds exactly what today's code adds (2: one per stale check); stale rounds past `MAX_REJUDGES` still fail with "candidate records kept changing".
- AC8 [R3, R5] With retarget active: an invalid decision keeps the finding's retarget exclusions and offers; an accepted decision and a fallback clear them; cross-scope candidates stay excluded (#15).
- AC9 [R7] Legacy progress without counts, retried automatically and with manual retry, regenerates `S` handles, keeps the saved findings (no extract call), and completes. Regression of production job 665's shape: finding 0 has only `R` candidates and the answer names an unoffered `F0` → finding 0 undecided, not a job failure.

## Must not change
- Judge semantics for valid answers (same/changed/new, retarget, final check, per-scope candidates from #15).
- Extraction step, quote checks, record writes, dedupe.
- Failure backoff, failure-event accounting, lease checks and manual `ck jobs retry` behavior for other errors.

## Out of scope
- Prompt wording beyond the handle description.
- Retrying the 50 production jobs: an operational step after deploy (`ck jobs retry <id>` where the automatic retry has stopped).

Reviewer context:
- The brief (above, Status: ready after 3 review rounds) settles product
  behavior. A finding that would change product behavior is an escalation for
  a human, not a plan fix: mark it as such.
- Production bug: 50 of 67 extraction jobs failed at the judge step with
  "invalid judge output: F<n> is not a candidate of finding <n>". Relevant
  code: src/extract/output.rs parse_judge; src/extract/prompt.rs JUDGE_SYSTEM
  and judge_item_json; src/store/jobs.rs build_judge_items, submit_judge,
  final_check, MAX_REJUDGES, Store::submit_step; src/extract/mod.rs Progress.
- The builder is DeepSeek Flash in a sandbox: Steps must be test-first, small,
  with exact files and test names. Only the final Step runs the full suite.
  Max 2 test workers (`cargo test -j 2 -- --test-threads=2`); the final Step
  also runs `cargo clippy --all-targets -j 2 -- -D warnings` and
  `cargo fmt --check`.
- Repo root is the current directory, main @ ca20b6f, unmodified.

The repos involved are under the current directory; read any source, schema,
config, or test files you need (read-only) to check the plan against reality —
do not trust the plan's claims about the codebase, verify them. This plan is NOT
implemented yet — judge it against the codebase's CURRENT state; do not report a
planned change as already missing from the code.

Review for:
- Correctness bugs and broken assumptions: steps that won't work as written,
  wrong file paths / names / signatures, APIs that don't exist, schema/type
  mismatches, ordering hazards, race conditions, auth/validation gaps.
- Gaps vs the brief: requirements unaddressed, edge cases / error paths / empty
  states missed, missing rollback or backwards-compatibility, untested behavior.
- Better approaches: where a simpler, safer, or more idiomatic design exists,
  name the concrete alternative.
- Risk: what is most likely to go wrong, and what's missing to de-risk it.

For every finding give: severity (Blocker / Major / Minor / Nit), a materiality
tag — `material:behavior` (fixing it changes what gets built or how it behaves)
or `nonmaterial` (style, wording, nice-to-have) — the exact location in the
plan (section/step) and the codebase file:line it concerns, why it's wrong or
risky, and the concrete fix. If a part is solid, say so briefly. Never
manufacture a finding to justify the review: report only problems you would
defend as real to the engineer who must fix them. A round with ZERO new
findings is a fully valid, welcome answer — "nothing new" is a verdict, not a
failure. End with a one-line verdict: is this plan safe to implement as-is, or
what must change first.

=== PLAN ===
# One bad judge decision fails the whole extraction job — plan

Status: needs-review
Contract: brief.md
Scout: none — the brief's Evidence and codex/brief-review-1..3.md hold the verified code facts; every path below was re-read at main ca20b6f
Review: none

## Approach
Four small changes in the judge path, built test-first. (1) `build_judge_items`
gives earlier-session candidates `S1, S2, ...` handles from one per-prompt
counter, mirroring how `R` handles are numbered today, and `JUDGE_SYSTEM`
describes them. (2) `parse_judge` keeps failing only at the object/array
boundary (R2) and otherwise returns just the valid decisions, judged entry by
entry after grouping by listed finding (R3). (3) `Progress` gains a per-finding
invalid-answer count and a set of findings that fell back, both serde-defaulted
like `judged_earlier`, so retries, restarts and legacy rows need no reset code.
(4) `submit_judge` walks the claimed batch instead of the decisions: it counts
each finding without a valid decision, applies today's freshness check to every
listed finding, applies a valid decision or (count >= 3, fresh) a fallback `new`
exactly as an accepted decision, and adds to `rejudges` only for staleness.
`Store::submit_step` prints one log line per first fallback after its commit.

## Decisions
- D1 — `S` handles come from one counter per prompt (`session_number`, next to
  `handle_number` in `build_judge_items`), so the same earlier finding offered
  to two findings gets two handles, exactly as a record does with `R` — the
  brief's R1 example; rejected: `S{finding index}`, which keeps a finding
  number inside the handle, the confusion R1 removes.
- D2 — `parse_judge` keeps its signature `Result<Vec<(usize, Decision)>,
  String>`; `Err` means R2 failed, `Ok` holds only valid decisions in batch
  order, and the caller treats a listed finding absent from it as "no valid
  decision". No caller needs the reason an entry was invalid, and
  `src/bench.rs:1432` keeps compiling unchanged; rejected: a per-entry result
  enum.
- D3 — Entries are read as `serde_json::Value`: identified by
  `entry.get("finding").and_then(Value::as_u64)` and grouped before any other
  field is looked at; a single entry is then decoded with
  `serde_json::from_value::<RawDecision>(entry.clone())` (the existing struct,
  `src/extract/output.rs:58-64`), whose error marks only that entry invalid.
  Unknown extra keys stay ignored as today; rejected: decoding the whole array
  into `Vec<RawDecision>` (one bad entry fails all).
- D4 — New `Progress` fields (`src/extract/mod.rs:16-44`, struct-level
  `#[serde(default)]` already present): `judge_invalid: Vec<i64>` (per
  finding, resized with 0 in `align_snapshots`) and `judge_fallbacks:
  BTreeSet<usize>` (findings that fell back at least once; the stats count is
  its size). The set is what makes "first fallback only" exact; rejected: one
  job-level counter (cannot tell a finding's repeat fallback from a new one),
  and a DB column (a migration for job-local state).
- D5 — In `submit_judge` the invalid count is added before the freshness
  check, and the fallback happens only after it passes; the old `undecided`
  flag becomes `stale`, set only by the freshness check, so invalid or missing
  entries add 0 to `rejudges` (R5, R6). `final_check` is untouched, so its own
  stale increment stays.
- D6 — `pub const JUDGE_INVALID_LIMIT: i64 = 3;` (new) next to `MAX_REJUDGES`
  (`src/store/jobs.rs:32`).
- D7 — The log line is printed by `Store::submit_step` after
  `transaction.commit()?` (`src/store/jobs.rs:1541`), for each index in
  `judge_fallbacks` after the step that was not in it before, via a small pure
  helper `fallback_lines` (new) so the text and the once-only rule are
  unit-tested. Rejected: `eprintln!` inside `submit_judge`, because
  `run_prepared` (`src/server/jobs.rs:24-104`) reruns the whole step after a
  `NotPrepared` rollback and would print a line for a fallback that was rolled
  back; rejected: the `StepOutcome` message, which a remote `ck worker` prints
  on its own machine, not in the server log.
- D8 — The replace-import reset (`src/store/portable.rs:226-265`) is left as
  is: it clears decisions, `rejudges` and retargets but not the new counts or
  fallback set, consistent with R4's "counts are cumulative" (its
  `align_snapshots` call sizes `judge_invalid`). No code change there.
- D9 — Tests that hardcode `F<n>` handles switch to a helper
  `session_handle(batch, finding, earlier)` (new, test-only) that reads the
  handle from the claimed batch; rejected: hardcoding `S<n>`, whose number
  depends on candidate ranking order.

## Tests
- One test: `cargo test -j 2 --lib <module path>::tests::<name> -- --test-threads=2`
- One module: `cargo test -j 2 --lib store::jobs -- --test-threads=2`
- Full suite, final Step only: `cargo test -j 2 -- --test-threads=2`, then
  `cargo clippy --all-targets -j 2 -- -D warnings`, then `cargo fmt --check`
  (README.md:626-628).
- Constraints: at most 2 build jobs and 2 test threads. Tests use in-memory
  stores, `tempfile` dirs and an isolated HOME (`tests/common/mod.rs:28-40`);
  never start or touch the running server, `~/.config/ck` or
  `~/.local/share/ck`.
- Code style: braces on every control-flow body, an empty line after a block,
  no comments except a non-obvious why.

## Steps

### S1 — Reproduce production job 665 [AC9]
- Tests first: `src/store/jobs.rs` tests module —
  `unoffered_handle_does_not_fail_the_job` (new): `judge_case(&mut store)`
  (`src/store/jobs.rs:3598`, one finding whose only candidate is `R1`); claim
  at `T2` with `offers(&[("fake", 150_000)])`; submit
  `judge_json(json!([decision_json(0, "same", Some("F0"))]))`; assert
  `outcome.state == JobState::Pending` (message `"{}", outcome.message` so the
  failure shows the reason), `outcome.step == "judge"`,
  `job_row_of(..).failures == 0`, `last_error == None`, and
  `progress_at(..).decided[0] == None`.
- Change: none.
- Verify: `cargo test -j 2 --lib store::jobs::tests::unoffered_handle_does_not_fail_the_job -- --test-threads=2`
  → FAILS: state `Failed`, message `failed: invalid judge output: F0 is not a
  candidate of finding 0` (the production error). It stays failing until S3;
  S2 runs the module with `--skip` for it.

### S2 — `S` handles for earlier findings [AC1, AC8]
- Tests first:
  - `src/extract/prompt.rs` tests — `judge_system_names_session_handles`
    (new): `JUDGE_SYSTEM` contains `findings from earlier in the same session
    (handles S1, S2, ..., status "this session")` and does not contain `F0`.
  - `src/store/jobs.rs` tests — `session_candidates_get_s_handles` (new):
    `judge_job_with(&mut store, &settings, &[("first finding", "alpha"),
    ("second finding", "beta"), ("third finding", "gamma"), ("fourth
    finding", "delta")])` (`src/store/jobs.rs:3882`; keyword search makes each
    finding's earlier findings its candidates, as `old_judge_batch_resumes_to_done`
    shows for two); claim at `T3` with `offers(&[("fake", 100_000)])`; read
    `progress_at(&store, 1).batch` and the prompt JSON. Assert: findings 2 and
    3 each have at least one `Target::Finding` handle (fixture precondition);
    for every listed finding, the set of `Target::Finding(j)` in its handles
    equals the set of its `earlier` (none disappear); every handle with a
    `Target::Finding` target starts with `S` and every `Target::Record` handle
    with `R`; no prompt candidate `record` equals `format!("F{n}")` for any
    listed `n`; the prompt's candidate handles per finding equal the batch's.
    Then `parse_judge` on an answer where finding 3 says `same` with
    `session_handle(&batch, 3, 1)` and findings 0, 1, 2 say `new` returns
    `(3, Decision::Same(Target::Finding(1)))` (direct call with the stored
    batch; the cross-finding invalid case is in S3).
  - Helper (new, tests module): `fn session_handle(batch: &[Listed], finding:
    usize, earlier: usize) -> String` — the handle in `finding`'s listed
    handles whose target is `Target::Finding(earlier)`; panics with the batch
    when absent.
  - Strengthen `judge_candidates_stay_in_scope` (`src/store/jobs.rs:6248`):
    replace the `!= "F1"` string check (line 6286) with
    `built[1].handles.iter().all(|(_, target)| *target != Target::Finding(1))`,
    which still proves the cross-scope offer stays excluded (AC8, #15).
- Change:
  - `src/store/jobs.rs` `build_judge_items` (474-546): add `let mut
    session_number = 0;` beside `handle_number`; in the earlier-candidate loop
    (519-530), after the `>= index`/excluded `continue`, `session_number += 1;
    let handle = format!("S{session_number}");`.
  - `src/extract/prompt.rs:40`: `(handles F0, F1, ..., status "this
    session")` → `(handles S1, S2, ..., status "this session")`; no other
    wording changes.
  - `src/extract/mod.rs:113` doc: `Handle ("R1".. or "S1"..; batches saved
    before S handles hold "F<j>") to the target it names.`
  - Existing tests that hardcode `F` handles now look them up (D9):
    `final_check_rejudges_when_earlier_candidates_appear` (3878: assert
    `built[0].handles` has an `S` handle with target `Target::Finding(0)`);
    `import_reset_then_hybrid_final_check_rejudges` (3956: same check on
    `stored_progress(&store, 1).batch` for finding 1, and the prompt lists that
    handle); `changes_across_parts_leave_one_current_record` (4733, 4741);
    `restated_value_after_a_change_is_judged_against_the_replacement` (4865,
    4870); `three_change_chain_ends_after_two_redo_rounds` (4971-4972, 4991);
    `long_redo_chain_ends_in_evidence_for_a_restatement` (5100-5114). Each
    `Some("F<j>")` for finding `i` becomes
    `Some(&session_handle(&progress_at(&store, step.job).batch, i, j))`, read
    after the claim and before the submit; each `contains(&"F0")` becomes a
    contains check on that handle.
  - `src/extract/prompt.rs:837` test literal `"F2"` → `"S1"` (no behavior;
    no `F` handle left outside legacy tests).
- Verify: `cargo test -j 2 --lib extract::prompt -- --test-threads=2` and
  `cargo test -j 2 --lib store::jobs -- --test-threads=2 --skip unoffered_handle_does_not_fail_the_job`
  → green. Before the change, the two new tests fail (`F0` in the prompt, `F`
  handles in the batch).

### S3 — Parser judges each entry on its own [AC5, AC6, AC1, AC9, R7]
- Tests first, `src/extract/output.rs` tests. Replace
  `judge_output_needs_one_valid_decision_per_finding` (711-758; its broken
  list now leaves findings undecided instead of erroring) and its `batch()`
  helper (690-708) with a three-finding batch shaped like a real claim:
  finding 0 `[("R1", Record("rec0000000"))]`; finding 1
  `[("R2", Record("rec0000002")), ("S1", Finding(0))]`; finding 2
  `[("S2", Finding(0)), ("S3", Finding(1))]`.
  - `judge_entries_are_checked_one_by_one` (new, AC5, fails before): a table;
    every row holds the row's entry plus a valid entry for another listed
    finding, and the expected result is exactly the decisions listed.
    Invalid rows (the row's finding gets no decision): `same` with no
    `record`; `same` with `record: null`; `same` naming `R9`; finding 0
    `changed` naming `R2` (finding 1's handle); finding 2 `same` naming `S1`
    (finding 1's `S` handle — AC1's "another finding's `S` handle is
    invalid"); `new` with `record: "R1"`; relation `"maybe"`; relation `1`;
    `same` with `record: 1`; `new` with `record: false`. Ignored rows (the
    entry is dropped, so its intended finding has no decision): `finding: "0"`,
    `finding: -1`, `finding: 0.5`, a bare string entry `"x"`; `finding: 7`
    (not listed) next to valid entries for 0, 1 and 2, which all stay decided.
    Duplicate rows: finding 0 valid + finding 0 `relation: 5`, and finding 0
    valid twice — no decision for 0 in both. Omission: finding 0 has no entry.
    Valid rows: `new` with `record: null`; `new` with no `record`; a `new`
    entry with an extra `"reason"` key; finding 0 `same` `R1` →
    `Same(Record("rec0000000"))`; finding 2 `changed` `S3` →
    `Changed(Finding(1))`.
  - Pins (pass before and after; R2 and R7 keep today's behavior):
    `judge_output_without_a_decisions_array_fails` (AC6): `"not json"`,
    `"[1]"`, `{}`, `{"decisions": null}`, `{"decisions": {"finding": 0}}`,
    `{"decisions": 3}`, `{"decisions": "x"}` each return `Err`;
    `judge_output_in_fences_or_prose_parses` (AC6): a valid answer inside
    ```` ```json\n...\n``` ```` and inside `Here: ... done` parses to the same
    decisions; `legacy_finding_handle_in_a_saved_batch_resolves` (R7): a batch
    whose finding 1 holds `("F0", Target::Finding(0))` (claimed before this
    change) and an answer `changed` `F0` → `Changed(Target::Finding(0))`.
- Change: `src/extract/output.rs` `parse_judge` (297-370), sketch:
  ```rust
  let object = json_object_of(text)?;
  let Some(decisions) = object.get("decisions") else {
      return Err("invalid judge output: no decisions array".to_string());
  };
  let Some(entries) = decisions.as_array() else {
      return Err("invalid judge output: decisions is not an array".to_string());
  };
  let mut by_finding: BTreeMap<usize, Vec<&Value>> = BTreeMap::new();
  for entry in entries {
      let Some(finding) = entry.get("finding").and_then(Value::as_u64) else { continue; };
      let Ok(finding) = usize::try_from(finding) else { continue; };
      if batch.iter().any(|listed| listed.finding == finding) {
          by_finding.entry(finding).or_default().push(entry);
      }
  }
  // for listed in batch: exactly one entry → judge_entry(entry, listed) → push (listed.finding, decision)
  ```
  `judge_entry(entry: &Value, listed: &Listed) -> Option<Decision>` (new):
  `from_value::<RawDecision>` (`None` on error); `"new"` with `record ==
  None` → `New`; `"same"`/`"changed"` with `Some(record)` found in
  `listed.handles` → `Same`/`Changed(target)`; anything else `None`.
- Verify: `cargo test -j 2 --lib extract::output -- --test-threads=2` and
  `cargo test -j 2 --lib bench::tests::bench_judge_output_answers_every_listed_finding -- --test-threads=2`
  → green. S1's test now also passes (the job stays pending); S5 tightens it.

### S4 — Persisted invalid counts and fallback set [R4, R7, AC9]
- Tests first, `src/store/jobs.rs` tests:
  - `old_progress_loads_with_zero_judge_counts` (new): serialize a progress
    with three findings (`push_finding`), remove the `judge_invalid` and
    `judge_fallbacks` keys from the JSON, store it with `UPDATE jobs SET
    progress` as `old_progress_resumes_to_done` does (4102), then
    `progress_at` → `judge_invalid == vec![0, 0, 0]`, `judge_fallbacks`
    empty. Extend `align_snapshots_pads_old_progress` (4086): a non-zero
    count is kept by a second `align_snapshots`.
  - `legacy_progress_resumes_with_s_handles` (new, AC9): for `manual in
    [false, true]`: `judge_job_with` the two findings `("first finding",
    "alpha")`, `("second finding", "beta")`; claim; submit `"not json"` →
    `Failed` (batch saved). Rewrite the stored progress JSON: remove
    `judge_invalid` and `judge_fallbacks`; in `batch`, rename each handle with
    a `Finding(j)` target to `F<j>`. Retry: automatic = `job_tick` at the row's
    `retry_at`; manual = `store.retry_job(1, ..)`. Claim → `step == "judge"`
    (extraction results reused, no extract step), the prompt's finding titles
    equal the saved ones, every non-`R` handle starts with `S`, stored
    `judge_invalid == [0, 0]`; answer `new` for each listed finding until
    `Done` (at most 3 rounds, like 3985-4044) → 2 records.
- Change:
  - `src/extract/mod.rs` `Progress`: add, after `judged_earlier`,
    `/// Per finding: judge answers that gave it no valid decision.`
    `pub judge_invalid: Vec<i64>,` and `/// Findings decided new after
    repeated invalid judge answers.` `pub judge_fallbacks: BTreeSet<usize>,`
    (import `BTreeSet`). `align_snapshots` (55): also
    `self.judge_invalid.resize(self.findings.len(), 0);`, doc updated.
  - `src/store/jobs.rs` `submit_extract` (1779-1782): push `0` to
    `progress.judge_invalid` with the other per-finding pushes.
- Verify: `cargo test -j 2 --lib store::jobs -- --test-threads=2` → green.

### S5 — Keep valid decisions; count invalid ones; rejudges only for staleness [AC2, AC6, AC7, AC9]
- Tests first, `src/store/jobs.rs` tests. Helpers (new, tests module):
  `fn edit_progress(store: &Store, job: i64, edit: impl FnOnce(&mut
  Progress))` (load with `progress_at`, apply, `write_progress`) and
  `fn job_stats(store: &Store, job: i64) -> Value` (`SELECT stats FROM jobs
  WHERE id = ?1`, parsed).
  - Extend `unoffered_handle_does_not_fail_the_job` (S1): also
    `judge_invalid == vec![1]`, `rejudges == 0`, `retry_at == None`,
    `failure_events(&store) == 0`, and the next claim lists finding 0 again.
  - `one_invalid_decision_keeps_the_valid_ones` (AC2): `judge_job_with` the
    two findings (finding 0 has no candidates); answer `{0: same "F0"}`,
    `{1: new}` → `Pending`/`judge`, `decided == [None, Some(New)]`,
    `judge_invalid == [1, 0]`, `rejudges == 0`, `failure_events == 0`; the
    next claim's batch is exactly `[0]`.
  - `invalid_only_round_leaves_rejudges_unchanged` (AC7): same fixture, both
    answers invalid → `rejudges == 0`, `judge_invalid == [1, 1]`.
  - `mixed_stale_round_adds_one_rejudge_per_stale_check` (AC7):
    `seed_record("Deploy day", "monday", "global", Confirmed, T0)`;
    `judge_job_with` `("Deploy day", "we deploy on monday")`, `("Deploy day",
    "we deploy on tuesday")`, `("Kafka retention", "seven weeks")`. Round 1:
    `{0: same <its R handle>}`, `{1: same "F0"}`, `{2: same "R9"}` →
    `decided[0]` set, `judge_invalid == [0, 1, 1]`, `rejudges == 0`. Round 2:
    claim (batch `[1, 2]`), `bump` the record, answer `{1: new}`,
    `{2: same "R9"}` → `rejudges == 2` (submit-time stale for 1, final-check
    stale for 0), `decided` all `None`, `judge_invalid == [0, 1, 2]` (stale
    valid entry adds 0). Assert the fixture precondition: the record is a
    candidate of findings 0 and 1 and not of 2.
  - `stale_invalid_rounds_still_exhaust_rejudges` (AC7): `judge_case`; four
    rounds of claim, `bump`, `{0: same "F0"}` → rounds 0-2 `Pending`, round 3
    `Failed` with `candidate records kept changing`; `judge_invalid == [4]`;
    `judge_fallbacks` empty (never fresh).
  - `unparseable_judge_output_fails_the_step_with_retry` (AC6; a pin, passes
    before and after): for each of
    `"not json"`, `{"decisions": null}`, `{"decisions": {"finding": 0}}`,
    `{"decisions": 3}`, `{"verdict": []}` on a fresh `judge_case` store:
    submit → `Failed`, `failures == 1`, `retry_at == T2 + 60 s`,
    `failure_events == 1`, `judge_invalid == [0]`.
- Change: `src/store/jobs.rs` `submit_judge` (1829-1894): collect
  `parse_judge`'s `Ok` into a `BTreeMap<usize, Decision>`; call
  `progress.align_snapshots()`; replace the loop over decisions and the
  `for listed in &batch` undecided loop with one loop over `&batch`:
  ```rust
  let mut stale = false;
  for listed in &batch {
      let index = listed.finding;
      if index >= progress.findings.len() { continue; }
      let decision = decisions.get(&index).cloned();
      if decision.is_none() {
          // add 1 to progress.judge_invalid[index] (get_mut, like the other slots)
      }
      let earlier_now = job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
      if sets[index] != listed.set || earlier_now != listed.earlier {
          stale = true;
          continue;
      }
      let Some(decision) = decision else { continue; };
      // set decided, judged_against = sets[index], judged_earlier = listed.earlier,
      // retarget.remove(&index) — exactly today's lines 1864-1873
  }
  if stale {
      progress.rejudges += 1;
  }
  ```
- Verify: `cargo test -j 2 --lib store::jobs -- --test-threads=2` → green,
  including S1's test and the unchanged stale tests
  (`record_changed_after_the_judge_claim_is_judged_again`,
  `judge_submit_with_changed_earlier_candidates_stays_undecided`,
  `rejudge_limit_fails_the_job`, `rejudge_exhaustion_then_retry_succeeds`).
  Before the change the new tests fail on `rejudges` (the old loop adds 1 for
  every undecided listed finding).

### S6 — Fall back to `new` after 3 invalid answers [AC3, AC3b, AC4, AC8]
- Tests first, `src/store/jobs.rs` tests:
  - `fallback_lines_name_each_new_fallback_once` (unit, sets built with
    `BTreeSet::from(..)`): before `{}`, after `{0}`, job 665 → one line
    containing `job 665` and `finding 0`; before `{0}`, after `{0}` → no line;
    before `{0}`, after `{0, 2}` → one line, for finding 2.
  - `invalid_answers_survive_retry_and_restart_then_fall_back` (AC3): for
    `manual in [false, true]`: `judge_job_with` `("first finding", "alpha")`,
    `("second finding", "beta")`. Round 1 `{0: same "F0"}`, `{1: new}`;
    round 2 (batch `[0]`) `{0: same "F0"}` → `judge_invalid == [2, 0]`. Round
    3: claim, then `fail_step(.., "provider fake: HTTP 503", ..)` → `Failed`.
    Automatic: `job_tick` at the row's `retry_at`; manual: `retry_job`. Then
    restart: `let (_dir, mut store) = store_copy(&store);` (4506). Assert on
    the copy `judge_invalid == [2, 0]`, `decided[1] == Some(New)`. Claim,
    `{0: same "F0"}` → `Done`; `job_stats` has `judge_fallbacks == 1` and
    `new == 2`; `all_records` has 2 records.
  - `stale_third_invalid_answer_defers_the_fallback` (AC3b): record variant —
    `judge_case`; two fresh rounds of `{0: same "F0"}` (count 2); third round:
    claim, `bump`, same answer → `Pending`/`judge`, `judge_invalid == [3]`,
    `rejudges == 1`, `decided[0] == None`, `judge_fallbacks` empty; fourth
    round fresh, same answer → `Done`, `judge_fallbacks == 1`. Earlier-finding
    variant — `judge_job_with(.., &REWORDED)` (3906), `edit_progress` to
    `judge_invalid = vec![0, 2]`; claim without vectors (finding 1 lists no
    earlier finding), then `store.set_semantic(hybrid_semantic())` as
    `judge_submit_with_changed_earlier_candidates_stays_undecided` (3960)
    does; answer `{0: new}`, `{1: same "F0"}` → `decided[1] == None`,
    `judge_invalid == [0, 3]`, `rejudges == 1`; next claim and the same
    invalid answer → `Done`, `judge_fallbacks == 1`.
  - `fallback_then_changed_candidates_falls_back_again_at_once` (AC4):
    `seed_record("first finding", "alpha record", "global", ..)`;
    `judge_job_with` the two findings; `edit_progress` →
    `judge_invalid = vec![2, 0]`. Round A: `{0: same "F0"}`, `{1: same "F0"}`
    → `decided[0] == Some(New)`, `judged_against[0] == Some(set with the
    record)`, `judged_earlier[0] == Some(..)`, `judge_fallbacks == {0}`,
    `rejudges == 0`, `judge_invalid == [3, 1]`. `bump` the record. Round B
    (batch `[1]`): `{1: new}` → `decided[0] == None` (final check),
    `rejudges == 1`. Round C (batch `[0]`): `{0: same "F0"}` → `Done`,
    `job_stats` `judge_fallbacks == 1`.
  - `invalid_answer_keeps_retarget_and_fallback_clears_it` (AC8; each case
    on a fresh store): `judge_job_with` three findings `("first finding", "alpha")`, `("second
    finding", "beta")`, `("third finding", "gamma")`; `edit_progress` →
    `retarget.insert(1, Retarget { excluded: vec![Target::Finding(0)], offer:
    vec![] })`. Case keep (count 0): claim → finding 1's handles have no
    `Finding(0)`; `{0: new}`, `{1: same "F0"}`, `{2: new}` → `retarget[&1]`
    unchanged, `judge_invalid[1] == 1`. Case accept: `{0: same "F0"}`,
    `{1: new}`, `{2: new}` → `retarget` has no 1. Case fallback (count 2
    preset): `{0: new}`, `{1: same "F0"}`, `{2: same "F0"}` → `decided[1] ==
    Some(New)`, `judged_earlier[1] == Some(vec![0])` (the pre-retarget
    snapshot), `judged_against[1] == Some(..)`, `retarget` has no 1, job
    `Pending` (finding 2 undecided).
- Change, `src/store/jobs.rs`:
  - `pub const JUDGE_INVALID_LIMIT: i64 = 3;` (new, D6).
  - In the S5 loop: `let decision = match decision { Some(decision) =>
    decision, None if <count> >= JUDGE_INVALID_LIMIT => {
    progress.judge_fallbacks.insert(index); Decision::New } None => continue,
    };` then the existing apply lines (snapshots and `retarget.remove`).
  - `final_check` stats (848-852): `stats["judge_fallbacks"] =
    json!(progress.judge_fallbacks.len());`.
  - `fn fallback_lines(job: i64, before: &BTreeSet<usize>, after:
    &BTreeSet<usize>) -> Vec<String>` (new): for each index in `after` not in
    `before`, `format!("ck serve: job {job}: finding {index} had no valid
    judge decision after repeated answers; kept as a new record")`. Import
    `BTreeSet` at line 1.
  - `Store::submit_step` (1442-1543): `let fallbacks_before =
    progress.judge_fallbacks.clone();` after `progress_of`; after the final
    `transaction.commit()?;` (1541), `eprintln!` each line of
    `fallback_lines(job, &fallbacks_before, &progress.judge_fallbacks)` (D7).
- Verify: `cargo test -j 2 --lib store::jobs -- --test-threads=2` → green.
  Before the change, the fallback tests fail (finding 0 stays undecided and
  the job never completes).

### S7 — Full suite and lints [Must not change]
- Tests first: none; this Step runs every existing test as the pin for the
  brief's Must-not-change list.
- Change: only what clippy or rustfmt report.
- Verify, in order: `cargo test -j 2 -- --test-threads=2` → all pass
  (including `tests/extraction.rs`, `tests/extraction_hybrid.rs`,
  `src/store/portable.rs` tests and
  `bench::tests::bench_judge_output_answers_every_listed_finding`);
  `cargo clippy --all-targets -j 2 -- -D warnings` → clean;
  `cargo fmt --check` → clean. `grep -rn '"F{' src` → no match.

## Risks
- Hardcoded `F` handles in seven existing tests — S2 lists each by line and
  replaces them with a batch lookup, so a missed one fails loudly in S2's
  module run.
- Keyword-candidate fixtures could drift — each new store test asserts its
  fixture precondition (which findings have which candidates) before the
  behavior it tests.
- Between S3 and S5 an invalid answer still adds a rejudge — branch-internal;
  S5's tests pin the final accounting.
- A model that keeps answering badly costs up to 3 extra judge calls per
  finding instead of a failed job — bounded by `JUDGE_INVALID_LIMIT`, and a
  stale round still consumes the `MAX_REJUDGES` budget.
- The log line is `eprintln!`, which tests cannot capture — its text and the
  first-fallback-only rule are unit-tested in `fallback_lines`, and the set it
  reads is asserted by the store tests.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S2 (`session_candidates_get_s_handles`, `judge_system_names_session_handles`), S3 (finding 2 naming finding 1's `S1`) |
| AC2 | S5 (`one_invalid_decision_keeps_the_valid_ones`) |
| AC3 | S6 (`invalid_answers_survive_retry_and_restart_then_fall_back`, `fallback_lines_name_each_new_fallback_once`) |
| AC3b | S6 (`stale_third_invalid_answer_defers_the_fallback`) |
| AC4 | S6 (`fallback_then_changed_candidates_falls_back_again_at_once`) |
| AC5 | S3 (`judge_entries_are_checked_one_by_one`) |
| AC6 | S3 (`judge_output_without_a_decisions_array_fails`, `judge_output_in_fences_or_prose_parses`), S5 (`unparseable_judge_output_fails_the_step_with_retry`) |
| AC7 | S5 (`invalid_only_round_leaves_rejudges_unchanged`, `mixed_stale_round_adds_one_rejudge_per_stale_check`, `stale_invalid_rounds_still_exhaust_rejudges`) |
| AC8 | S6 (`invalid_answer_keeps_retarget_and_fallback_clears_it`), S2 (`judge_candidates_stay_in_scope`) |
| AC9 | S1/S5 (`unoffered_handle_does_not_fail_the_job`), S4 (`legacy_progress_resumes_with_s_handles`, `old_progress_loads_with_zero_judge_counts`), S3 (`legacy_finding_handle_in_a_saved_batch_resolves`) |
| Must not change: judge semantics for valid answers | S2 (updated redo/retarget tests), S5 (existing stale tests), S7 |
| Must not change: extraction, quote checks, record writes, dedupe | S7 (full suite) |
| Must not change: backoff, failure events, leases, manual retry for other errors | S5 (`unparseable_judge_output_fails_the_step_with_retry`), S7 (`provider_failure_backs_off_and_auto_retries`, `failure_events_survive_retry_and_success`, `stale_lease_result_is_refused`, `retry_requeues_a_failed_job`, `repeated_rejudge_exhaustion_backs_off`) |
