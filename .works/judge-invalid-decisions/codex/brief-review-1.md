The all-or-nothing failure is confirmed, but the brief is not ready for direct implementation. I found three Major gaps and two Minor corrections. Production counts and model responses remain unverified: they cannot be established from the inspected code under this guard.

1. **Major — R4 does not define how fallback survives freshness checks and retries.**  
   Brief: [R4–R6](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:24).

   `final_check` can clear **any** decision, including `New`, when either candidate snapshot differs ([jobs.rs:742](/home/risan/code/context-knowledge/src/store/jobs.rs:742)). Simply setting `decided[index] = New` without both snapshots can immediately undo fallback. A later candidate change can also reopen an exhausted finding, leaving “at most 3” undefined.

   The new counters also need durable storage. `Progress` has struct-level serde defaults, but its existing alignment only pads `judged_earlier` ([mod.rs:16](/home/risan/code/context-knowledge/src/extract/mod.rs:16), [mod.rs:54](/home/risan/code/context-knowledge/src/extract/mod.rs:54)). Retry currently resets `rejudges`, so the new budget’s reset policy must be explicit.

   **Fix:** Specify cumulative per-finding invalid-answer counts, persisted with backward-compatible defaults; increment once per listed finding per accepted answer, including omissions, and never for findings outside the claimed batch. Define exhaustion after subsequent freshness invalidation. Require fallback to establish both candidate snapshots, clear its retarget like an accepted `New`, and count/log each fallback finding once. Add restart, automatic/manual retry, batching, and fallback-then-candidate-change acceptance cases.

2. **Major — R2/R5 leave the parser boundary and malformed-entry attribution ambiguous.**  
   Brief: [R2](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:22), [R5](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:25), [AC4](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:33).

   Today `json_object_of` accepts fenced JSON and some surrounding prose; requiring the entire answer to be exactly one object would change existing behavior ([output.rs:70](/home/risan/code/context-knowledge/src/extract/output.rs:70)). R5 also needs explicit treatment of `"decisions": null`, an object, or a scalar.

   AC4’s “leaves only that finding undecided” cannot describe an entry without an identifiable finding, or an out-of-batch finding. Duplicate handling also needs to cover a valid entry paired with a malformed entry carrying the same finding index. Deserializing entries first and dropping failures could incorrectly preserve that valid decision ([output.rs:302](/home/risan/code/context-knowledge/src/extract/output.rs:302)).

   **Fix:** Preserve `json_object_of` tolerance; require an array after object extraction. Define unidentified/out-of-batch entries as ignored extras, with listed omissions handled separately. Count duplicates using identifiable listed indices before validating the remaining fields. Add those cases alongside valid siblings, and preserve today’s acceptance of `record: null` for `new`.

3. **Major — Acceptance criteria do not protect the candidate and retarget invariants the change touches.**  
   Brief: [AC1–AC6](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:30).

   Candidate snapshots deliberately differ from visible candidates: `set` includes records excluded by retarget, and `earlier` is captured **before** retarget offers ([jobs.rs:492](/home/risan/code/context-knowledge/src/store/jobs.rs:492), [jobs.rs:507](/home/risan/code/context-knowledge/src/store/jobs.rs:507), [jobs.rs:533](/home/risan/code/context-knowledge/src/store/jobs.rs:533)). Submission compares both snapshots, and clears retarget only after accepting a fresh decision ([jobs.rs:1859](/home/risan/code/context-knowledge/src/store/jobs.rs:1859)).

   AC1 can pass even if earlier candidates disappear entirely. AC2’s next batch contains only finding 0 only when finding 1’s decision remains fresh.

   **Fix:** Add positive `same`/`changed` tests proving new handles resolve to the correct earlier finding, while another finding’s handle remains invalid. Cover partial success and fallback with retarget exclusions/offers, both snapshot types, and cross-scope candidates. State that invalid decisions preserve retarget; accepted decisions clear it. Add a mixed stale/invalid batch test proving stale rejudges still count while invalid-only rounds do not. Preserve failure-event accounting and lease checks for existing failure paths.

4. **Minor — R7 is achievable, but its retry explanation and regression fixture need correction.**  
   Brief: [evidence](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:17), [AC7](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:36).

   Today:

   - Parse failure calls `set_failed`, retaining the saved extraction results, judge step, and claimed batch ([jobs.rs:1840](/home/risan/code/context-knowledge/src/store/jobs.rs:1840), [jobs.rs:598](/home/risan/code/context-knowledge/src/store/jobs.rs:598)).
   - Automatic retry requeues and resets `rejudges`; manual retry additionally resets `failures` ([jobs.rs:1332](/home/risan/code/context-knowledge/src/store/jobs.rs:1332), [jobs.rs:1577](/home/risan/code/context-knowledge/src/store/jobs.rs:1577)).
   - The next claim recomputes candidates and handles, then **overwrites** `progress.batch`; it does not replay the saved batch verbatim ([jobs.rs:1164](/home/risan/code/context-knowledge/src/store/jobs.rs:1164), [jobs.rs:1239](/home/risan/code/context-knowledge/src/store/jobs.rs:1239)).

   Therefore stored `F` strings do not themselves prevent failed jobs from resuming. Parser handle resolution already uses the persisted mapping ([output.rs:341](/home/risan/code/context-knowledge/src/extract/output.rs:341)).

   **Fix:** Test both retry paths from legacy progress lacking the new counters, asserting regenerated handles and reused extraction results. Separately reproduce job 665’s stated shape: finding 0 has only `R` candidates and receives an **unoffered** `F0`. That differs from proving compatibility with an actually offered legacy `F` handle.

5. **Minor — The handle explanation is plausible, but overstates the proven root cause.**  
   Brief: [Cause 1](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:16), [existing path](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:18).

   A finding cannot receive its own `F<n>` candidate: the builder explicitly excludes indices greater than or equal to its index ([jobs.rs:520](/home/risan/code/context-knowledge/src/store/jobs.rs:520)). However, the fixed system prompt advertises `F0, F1, ...` even when the batch contains only record candidates ([prompt.rs:40](/home/risan/code/context-knowledge/src/extract/prompt.rs:40)). Prompt priming and copying the finding index are plausible explanations; code cannot establish the model’s reasoning.

   Also, today the parser rejects every omitted decision, so its caller’s missing-decision loop is not an existing usable omission-recovery path until parsing changes ([output.rs:361](/home/risan/code/context-knowledge/src/extract/output.rs:361)).

   **Fix:** Describe handle confusion as a hypothesis supported by the observed pattern, and distinguish the reusable pending mechanism from currently reachable behavior.

I recommend **bounded-change with a short plan**. This introduces persisted per-finding state, separates two retry budgets, and adds a fallback that interacts with freshness and retargeting. The brief currently leaves consequential ordering and lifetime decisions to the builder.

No files changed; no tests, builds, or network commands ran.

VERDICT: revise