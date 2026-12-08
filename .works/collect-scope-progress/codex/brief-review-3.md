Reviewed checkout `b821974` using read-only commands. No skills, writes, tests, builds, or network commands.

Earlier-findings audit: Round 1’s requested changes for **1–8 are present**; **9 needs the missing-cwd qualification below**. Round 2’s **2–5 are resolved**; **1 remains partially unresolved**. No Blockers found.

1. **Major — Throttling can hide the final upload counts.**

   [brief.md:32](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:32) exempts phase entry and clearing from throttling, but not the final count update. A fast run can render `0/M sessions, 0 turns`, suppress every subsequent update, then clear. Candidate processing has no minimum duration ([collect/mod.rs:681](/home/risan/code/context-knowledge/src/collect/mod.rs:681)). AC8(g)’s PTY verification of completed counts therefore depends on runtime timing despite its prohibition on sleeps.

   **Fix:** Add: “Before leaving the uploading phase, render its latest counts immediately, bypassing throttling, then clear. On abort, render the completed-candidate count and accepted turns accumulated so far.” Extend the unit criterion to cover completion within one throttle interval.

2. **Major — R5 overstates what happens when the cwd is missing.**

   [brief.md:27](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:27) says that with no path roots a missing cwd “stays unresolved.” That must apply only to filesystem detection. Today, `repo_hint` still supplies an identity after detection fails ([scope.rs:213](/home/risan/code/context-knowledge/src/collect/scope.rs:213)); the existing test explicitly uses a deleted cwd and no include roots ([scope.rs:1034](/home/risan/code/context-knowledge/src/collect/scope.rs:1034)). Treating the parenthetical as an identity rule would break Codex pattern matching.

   **Fix:** Replace it with: “Without include path roots, missing-cwd filesystem detection returns no identity; the per-session Codex `repo_hint` fallback still applies.” Add a deleted-cwd case to AC6 covering both pattern inclusion and exclusion.

3. **Minor — Compatibility promises still contradict wildcard tightening.**

   R2 now explicitly rejects previously accepted wildcard identities, but [brief.md:49](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:49) still promises that “only the accepted entry forms grow,” and [brief.md:62](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:62) preserves exact-exclude parsing without qualification. Current excludes delegate to `canonical_identity` ([config.rs:270](/home/risan/code/context-knowledge/src/config.rs:270)), whose validation permits embedded `*` ([repo.rs:5](/home/risan/code/context-knowledge/src/repo.rs:5)).

   **Fix:** Change Interfaces to “Accepted forms expand, except for the deliberate non-path wildcard validation tightening in R2.” Qualify Must not change with “exact-exclude parsing for entries without `*`.”

4. **Minor — Must not change omits resumability and upload-loop invariants.**

   Progress must touch a loop that performs privacy cleaning, batching, checkpointing, and server-gap recovery ([collect/mod.rs:708](/home/risan/code/context-knowledge/src/collect/mod.rs:708), [collect/mod.rs:743](/home/risan/code/context-knowledge/src/collect/mod.rs:743), [collect/mod.rs:764](/home/risan/code/context-knowledge/src/collect/mod.rs:764)). Preserving summary text alone does not protect these behaviors. Existing tests verify recovery without lost turns and reconstruction after a server gap ([tests/collect.rs:250](/home/risan/code/context-knowledge/tests/collect.rs:250), [tests/collect.rs:1419](/home/risan/code/context-knowledge/tests/collect.rs:1419)).

   **Fix:** Add to Must not change: “Privacy cleaning and carry state, chunk/batch limits, checkpoint advancement, retry/deduplication, and server-gap recovery remain unchanged; progress completion never advances a checkpoint.” Require the existing recovery and batching tests to remain passing.

VERDICT: revise