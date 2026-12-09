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
