# Judge answers match a finding with its own copy

Status: ready
Review: sol, 2 rounds (ready)
Type: bug
Route: quick-change — one prompt sentence on top of #16; cause reproduced and the fix A/B-tested on real data
Next: build

## Request
Owner, 2026-12-09: "Yes look into that" (extraction quality). Follow-up to #16: after it shipped, no job failed, but 45 findings in 9 jobs fell back to `new` after 3 invalid judge answers each.

## Evidence
- Replay (not the original failing submits): job 11's claimed judge batch (19 findings, 143,927-char prompt) rebuilt from ck.db with #16's `judge_item_json` shape and `JUDGE_SYSTEM`, sent to `deepseek-flash` through opencode. `job11-handles.json` holds the claimed batch's `Listed.handles` with serialized targets; `job11-answer.json` the first answer.
- In that answer, 6 handle-bearing decisions named a handle that is not the finding's own candidate. Each is listed under a later finding of the same batch, and its target (in `job11-handles.json`) is `Finding(<the answering finding's index>)`: 0→S1, 21→S12, 29→S21, 36→S11, 37→S15, 40→S28. The candidate text under that handle is the finding's own content (candidates of finding `i` include earlier findings `j < i`, `src/store/jobs.rs` `build_judge_items`, so when `i` and `j` share a batch, `j`'s text appears twice).
- A/B on the same prompt, 5 runs each (`deepseek-flash` via `opencode run`, default settings; the replay prompt holds private session text and is not kept): current `JUDGE_SYSTEM` gave 6, 2, 2, 1, 4 self-copy answers per 19 decisions; with the AC1 sentence added before "Give exactly one decision..." it gave 1, 0, 0, 1, 0. No other invalid handles in any run. The decisions of 9 of the 10 runs are in `ab-answers.json` (the first current-prompt run is `job11-answer.json`).
- Hypothesis (consistent with the replay, not provable for the original submits): the pre-#16 `F<n> is not a candidate of finding <n>` errors were the same self-copy matches, and #16's handle-collision reading was not the cause. #16's per-entry parsing, re-ask and fallback remain correct and handle the residual self-copies.

## Acceptance criteria
- AC1 `JUDGE_SYSTEM` gains, directly before "Give exactly one decision for every finding in the input.", the sentence: `A finding of the input can also appear as a candidate of a later finding. Never answer that a finding is the same as, or changed by, its own copy: compare each finding only with the candidates listed under it.` A unit test pins the sentence.
- AC2 A self-copy answer (a `same`/`changed` handle listed under another finding of the batch whose target is the answering finding) stays invalid exactly as in #16: the finding is re-asked, counted, and falls back after 3. A test covers job 11's shape (finding 0 with only `R` candidates answered `S1`, where `S1` is listed under finding 1 with target `Finding(0)`) and asserts finding 0 undecided with count 1.
- AC3 `judge_budget` still accounts for the longer system prompt (it subtracts `JUDGE_SYSTEM`'s length); existing budget tests pass or are updated only for the new length.

## Must not change
- Everything #16 settled: R2 whole-output failures, per-entry validity, duplicates, freshness precedence, stale accounting, cumulative counts, fallback at 3, legacy progress.
- Valid-answer semantics, extraction, record writes, dedupe, #15 scope rules.
