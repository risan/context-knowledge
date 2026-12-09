**No Blocker or Major findings. One Minor remains. AC1–AC3 are sufficient for a quick-change build.**

1. **Minor — The A/B improvement is reported but cannot be independently verified.** [brief.md:14](/home/risan/code/context-knowledge/.works/judge-self-match/brief.md:14) lists ten run counts, but the supplied JSON files contain only one answer and its handle mappings. They establish the reproduced failure, not the comparative results or the assertion that every run had no other invalid handles.

   **Fix:** Preserve the replay prompt, run settings and ten answers, or explicitly label the A/B counts as reported observations without retained raw results. This does not block the narrow prompt change.

Each round 1 finding is addressed:

- **Unsafe normalization: resolved.** [AC2](/home/risan/code/context-knowledge/.works/judge-self-match/brief.md:19) preserves rejection, counting, retry and fallback. The parser searches only the answering finding’s handles ([output.rs:334](/home/risan/code/context-knowledge/src/extract/output.rs:334)); submit increments invalid counts and applies fallback only after the freshness check ([jobs.rs:1867](/home/risan/code/context-knowledge/src/store/jobs.rs:1867)).
- **Missing target evidence: resolved for the reproduced cause.** The JSON files contain 19 decisions, seven handle-bearing answers, six foreign handles and one valid match (`47→S54→Finding(29)`). All six claimed self-targets check out:

  | Answering finding | Handle | Listed under | Target |
  |---|---|---|---|
  | 0 | S1 | 1 | Finding(0) |
  | 21 | S12 | 37 | Finding(21) |
  | 29 | S21 | 39 | Finding(29) |
  | 36 | S11 | 37 | Finding(36) |
  | 37 | S15 | 38 | Finding(37) |
  | 40 | S28 | 41 | Finding(40) |

  These mappings appear in [job11-handles.json](/home/risan/code/context-knowledge/.works/judge-self-match/job11-handles.json:1). The identical-content explanation follows from construction: candidates clone the target finding’s content ([jobs.rs:530](/home/risan/code/context-knowledge/src/store/jobs.rs:530)), which the prompt serializes directly. The brief now clearly distinguishes replay evidence from the hypothesis about original failures.
- **Normalization boundary tests: resolved by removing normalization.** No new parser exception remains to exercise; #16’s duplicate, freshness, retarget and accounting behavior remains the contract.

AC completeness:

- **AC1:** Exact text, insertion point and unit-test requirement are clear.
- **AC2:** The new regression must reach submit/progress accounting to assert count 1. Existing tests cover foreign-handle rejection and retry/fallback; the specified fixture adds the actual self-copy shape.
- **AC3:** Supported by [judge_budget](/home/risan/code/context-knowledge/src/extract/prompt.rs:256), which subtracts the current system prompt’s character count. The existing budget test already derives its input from that length.

Read-only review completed; no files changed, skills loaded, tests, builds or network commands run.

VERDICT: ready