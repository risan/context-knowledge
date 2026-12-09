No Blocker or Major findings. The runtime implementation follows the plan; I found two **Minor coverage gaps**:

1. **Minor — Per-prompt handle uniqueness is not protected.**  
   **Plan:** D1/S2; R1/AC1. **Location:** [src/store/jobs.rs:4411](/home/risan/code/context-knowledge/.claude/worktrees/judge-invalid-decisions/src/store/jobs.rs:4411).  
   The test checks prefixes, candidate preservation, and resolution using handles read back from the batch. It would still pass if `session_number` restarted for each finding, reusing handles across findings. The parser’s cross-finding test uses a separate, handcrafted batch and would not catch that regression.  
   **Fix:** Assert that session handles are unique across the generated batch and reject a handle copied from another finding in that actual batch. The current production counter placement is correct.

2. **Minor — Retarget offers are not exercised by the invalid-answer test.**  
   **Plan:** S6; R3/R5/AC8. **Location:** [src/store/jobs.rs:5024](/home/risan/code/context-knowledge/.claude/worktrees/judge-invalid-decisions/src/store/jobs.rs:5024).  
   Every case uses an empty `offer`. Clearing only offers after an invalid answer would therefore leave this test passing, despite violating AC8. This follows the planned fixture, but that fixture only partially protects the contract.  
   **Fix:** Include a nonempty, same-scope offer; verify its preservation after an invalid answer and its removal on acceptance or fallback. Also retain it through a stale threshold-crossing submit.

The critical paths otherwise check out: invalid counts increase before freshness checks; stale submissions cannot trigger fallback; valid stale entries do not increase invalid counts; submit-time and final-check staleness retain separate rejudge increments. Automatic retry, manual retry, restart serialization, and replace-import preserve the new state. Legacy progress defaults and regenerated handles match R7. Fallback logging occurs after commit.

Removing `RawDecision.finding` is a justified deviation because grouping already validates and converts it. Splitting the earlier-candidate fallback test and adding the test type alias are also justified. I found no undocumented runtime scope expansion.

No deployment, backfill, or rollback tasks were promised by this plan. Retrying the 50 production jobs is explicitly deferred until after deployment. S7’s passing results are recorded in the build report; I did not rerun tests or lints, as instructed.

**Verdict: the implementation faithfully delivers the functional plan, with two nonblocking test-coverage gaps.**