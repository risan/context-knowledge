**VERDICT: revise** — two Major behavior gaps remain. Bounded-change with a plan is the right route. No Blockers found.

Round 1 resolution:

- **Finding 1: mostly resolved.** Persistence, cumulative budgets, snapshots, repeated fallback, and once-per-finding accounting are specified. Freshness at the moment fallback triggers remains ambiguous.
- **Finding 2: resolved.** R2/R3 define the parser boundary, malformed-entry attribution, duplicates, extras, and nullable records.
- **Finding 3: mostly resolved.** Candidate preservation, retargeting, scope, and mixed rounds are covered, subject to the counting conflict below.
- **Finding 4: resolved.** Retry regeneration and the unoffered-`F0` regression are correctly distinguished.
- **Finding 5: resolved.** Handle confusion is labelled a hypothesis, and omission recovery is described as currently unreachable.

1. **Major — R5 does not resolve fallback versus freshness when candidates change during the claim.**

   [R3–R5](< /home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:27>) require existing freshness checks, but also require `new` in the same submission when the invalid count reaches three.

   Consider a finding with count two: claim its batch, change its candidates, then submit another invalid answer. Today, even a valid `new` is rejected when either claimed snapshot differs from current candidates ([jobs.rs:1859](/home/risan/code/context-knowledge/src/store/jobs.rs:1859)). Subsequently, `final_check` clears decisions whose saved snapshots differ ([jobs.rs:762](/home/risan/code/context-knowledge/src/store/jobs.rs:762)).

   The brief permits materially different outcomes: defer fallback, establish fallback against obsolete snapshots and immediately clear it, or establish it against current snapshots and bypass the claim’s freshness protection. AC4 only covers changes **after** fallback.

   **Fix:** State freshness precedence explicitly. To preserve the existing invariant, stale claims should remain undecided, preserve retarget, and consume the stale budget; the invalid count can still advance, with fallback eligible on the next fresh submission. Specify that a structurally valid but stale decision does not consume the invalid-answer budget. Add acceptance cases for both record-snapshot and earlier-finding-snapshot changes during the third invalid answer.

2. **Major — R6/AC7 conflict with existing rejudge accounting when both freshness checks detect staleness.**

   [R6](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:30) says a mixed stale/invalid round adds one “as today,” while Must-not-change preserves final-check behavior.

   Today there are **two independent increments**: submission detects stale claimed decisions ([jobs.rs:1861](/home/risan/code/context-knowledge/src/store/jobs.rs:1861), [jobs.rs:1887](/home/risan/code/context-knowledge/src/store/jobs.rs:1887)); `final_check` separately detects stale previously accepted decisions ([jobs.rs:769](/home/risan/code/context-knowledge/src/store/jobs.rs:769)).

   A submission containing a stale valid entry and an invalid entry can also invalidate an earlier accepted finding outside that batch. Existing accounting then adds two. With `rejudges = 2`, that fails the job; AC7’s single increment would leave it pending.

   **Fix:** Define the counting unit. To preserve existing behavior, say invalid/missing entries contribute zero, while existing stale increments remain unchanged; revise AC7 accordingly and cover both stale checks firing together. If one increment per submission is intended, explicitly exempt that behavior from Must-not-change and specify it for valid-only rounds too.

3. **Minor — Acceptance criteria do not demonstrate preservation of a nonzero budget through manual retry.**

   [R4](/home/risan/code/context-knowledge/.works/judge-invalid-decisions/brief.md:28) requires cumulative counts across manual retry. AC9 starts with legacy progress lacking counts, so it proves initialization and compatibility, not preservation. AC3 mentions automatic retry but provides no failure that would trigger it: under the proposed behavior, invalid entries leave the job pending, whereas manual retry currently requires a failed job ([jobs.rs:1568](/home/risan/code/context-knowledge/src/store/jobs.rs:1568)).

   **Fix:** Add a case that accumulates two invalid answers, injects an ordinary retryable failure, manually retries, and verifies the next invalid answer triggers fallback. Make AC3’s automatic-retry trigger explicit. Include another finding outside the claimed batch whose count remains unchanged.

The code supports the root-cause hypothesis: earlier candidates use `F{index}`, self/later candidates are excluded ([jobs.rs:519](/home/risan/code/context-knowledge/src/store/jobs.rs:519)), and the system prompt advertises `F` handles unconditionally ([prompt.rs:40](/home/risan/code/context-knowledge/src/extract/prompt.rs:40)). Inventing a handle for the finding itself, or copying a handle from another item’s candidates, also fits the prompt structure. Code cannot establish the model’s reasoning. Parsing performs an exact lookup in that finding’s persisted mapping ([output.rs:341](/home/risan/code/context-knowledge/src/extract/output.rs:341)); it does not transform an `R` answer into `F`.

R7 is achievable. `Listed.handles` stores ordinary strings and targets ([mod.rs:105](/home/risan/code/context-knowledge/src/extract/mod.rs:105)). Parse failure retains findings, step, and batch because `set_failed` does not replace progress ([jobs.rs:598](/home/risan/code/context-knowledge/src/store/jobs.rs:598)). Automatic retry resets `rejudges`; manual retry additionally resets `failures`. The next claim rebuilds candidates and overwrites the saved batch ([jobs.rs:1179](/home/risan/code/context-knowledge/src/store/jobs.rs:1179), [jobs.rs:1239](/home/risan/code/context-knowledge/src/store/jobs.rs:1239)). Consequently, saved `F` strings do not themselves prevent resumption or require extraction again. The rebuilt question need not be identical if candidates changed.

Production counts, attempt totals, and job 665’s actual response remain unverified under this guard. No skills, file changes, tests, builds, or network commands were used.

VERDICT: revise