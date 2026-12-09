**No Blocker or Major behavior gaps remain.** The brief is ready for a bounded-change plan, with one Minor clarification.

1. **Minor — AC7 needs to distinguish invalidity from staleness.**  
   [AC7](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:41) says a round containing only invalid findings leaves `rejudges` unchanged. However, R5 correctly requires stale handling even when those entries are invalid.

   Submission and final check have independent increments ([jobs.rs:1861](/home/risan/code/context-knowledge/src/store/jobs.rs:1861), [jobs.rs:1887](/home/risan/code/context-knowledge/src/store/jobs.rs:1887), [jobs.rs:769](/home/risan/code/context-knowledge/src/store/jobs.rs:769)). Thus an invalid-only answer with stale snapshots must consume the stale budget.

   **Fix:** Qualify AC7: “With fresh claimed snapshots and no previously accepted decisions becoming stale, an invalid-only round leaves `rejudges` unchanged.” In AC3b, explicitly assert the submit-time stale increment. R5 already establishes the intended behavior, so this clarification need not block planning.

Both earlier rounds are otherwise resolved:

| Earlier finding | Resolution |
|---|---|
| Round 1: fallback persistence, snapshots, retries and repeated fallback | R4/R5 and AC3/AC4 define cumulative counts, both snapshots, retarget clearing and once-per-finding accounting. |
| Round 1: parser boundary and malformed-entry attribution | R2/R3 and AC5/AC6 cover array validation, omissions, extras, duplicates and nullable records. |
| Round 1: candidate, retarget and scope invariants | R3/R5 and AC1/AC3b/AC7/AC8 preserve them, subject to the clarification above. |
| Round 1: legacy retry explanation | R7/AC9 correctly distinguish regenerated handles from the unoffered-`F0` regression. |
| Round 1: overstated root cause | The brief now labels handle confusion a hypothesis and omission recovery a currently unreachable mechanism. |
| Round 2: freshness versus third invalid answer | R5 explicitly gives freshness precedence; AC3b covers both snapshot types. |
| Round 2: two stale-check increments | R6/AC7 now preserve both increments and the existing exhaustion threshold. |
| Round 2: nonzero count surviving manual retry | AC3 now introduces an actual retryable failure and covers automatic/manual retry plus restart. |

The root-cause reading is supported. The builder emits `F{earlier_index}` and excludes self/later findings ([jobs.rs:519](/home/risan/code/context-knowledge/src/store/jobs.rs:519)); the system prompt advertises `F` handles unconditionally ([prompt.rs:40](/home/risan/code/context-knowledge/src/extract/prompt.rs:40)). The model could invent a self-handle from the finding index or copy that handle from another item’s candidates. The parser performs an exact lookup within the named finding’s mapping; it does not convert an `R` answer into `F` ([output.rs:341](/home/risan/code/context-knowledge/src/extract/output.rs:341)). Code cannot establish which model behavior occurred.

R7 is achievable. Today:

- Parse failure occurs before applying decisions and calls `set_failed`, which retains extraction results, step and saved batch ([jobs.rs:1840](/home/risan/code/context-knowledge/src/store/jobs.rs:1840), [jobs.rs:598](/home/risan/code/context-knowledge/src/store/jobs.rs:598)).
- Automatic retry resets `rejudges`; manual retry also resets `failures` ([jobs.rs:1332](/home/risan/code/context-knowledge/src/store/jobs.rs:1332), [jobs.rs:1577](/home/risan/code/context-knowledge/src/store/jobs.rs:1577)).
- The next judge claim rebuilds candidates and overwrites `progress.batch`, without rerunning extraction ([jobs.rs:1164](/home/risan/code/context-knowledge/src/store/jobs.rs:1164), [jobs.rs:1239](/home/risan/code/context-knowledge/src/store/jobs.rs:1239)).
- Handles are serialized strings paired with targets, so saved `F` handles remain deserializable ([mod.rs:105](/home/risan/code/context-knowledge/src/extract/mod.rs:105)). Progress already uses serde defaults and snapshot alignment; R4 appropriately requires equivalent compatibility for the new counts ([mod.rs:16](/home/risan/code/context-knowledge/src/extract/mod.rs:16), [mod.rs:54](/home/risan/code/context-knowledge/src/extract/mod.rs:54)).

The rebuilt question is not guaranteed identical if candidates changed. Production counts, attempt totals and job 665’s actual response remain unverified under this guard.

**Bounded-change with a plan is the correct route.** No additional Must-not-change items are necessary. No skills, writes, tests, builds or network commands were used.

VERDICT: ready