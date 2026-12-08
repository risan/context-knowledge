Round-1 audit: findings **1, 2, 3, 5, 7 and 9 are resolved**. Finding **4 remains partly unresolved**; **6 lacks positive walk-phase coverage**; **8 still lacks proof of zero walk invocations**. No Blockers found.

1. **Major — Wildcard rejection contradicts unchanged exclude parsing.**  
   [brief.md:23](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:23) rejects malformed wildcard entries, while R2, Interfaces, and Must not change promise unchanged exact-exclude parsing and only expanded acceptance. Today [config.rs:270](/home/risan/code/context-knowledge/src/config.rs:270) delegates to `canonical_identity`, which does not reject `*` ([repo.rs:5](/home/risan/code/context-knowledge/src/repo.rs:5)); therefore `exclude = ["github.com/a*/x"]` currently parses successfully.

   **Fix:** Say: “Path entries retain their existing literal parsing. Non-path entries containing `*` must satisfy the owner-pattern grammar. Exact exclude parsing is unchanged for entries without `*`.” Record wildcard validation as an explicit exception to the compatibility promises.

2. **Major — R6 still misdefines the upload denominator.**  
   [brief.md:31](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:31) equates candidates with “those with turns left to send.” Current candidates are selected using source positions, before reading and cleaning turns ([collect/mod.rs:631](/home/risan/code/context-knowledge/src/collect/mod.rs:631)). Cleaning can remove every turn ([privacy.rs:126](/home/risan/code/context-knowledge/src/collect/privacy.rs:126)). A candidate can therefore require processing without producing an upload. The parenthetical could lead a builder to introduce a pre-read or change candidate selection.

   **Fix:** Replace it with: “M is the final existing candidate-list length after scope and saved-position filtering, including candidates that later produce zero uploadable turns.” Extend AC8 with zero-turn, zero-accepted, and refused candidates, checking N/M and accepted-turn totals separately from summary counters.

3. **Minor — Walk coverage remains insufficient in both directions.**  
   [AC5](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:41) treats no error and no progress phase as evidence of no invocation. But `repos_under([])` already returns without error ([scope.rs:264](/home/risan/code/context-knowledge/src/collect/scope.rs:264)). Meanwhile, AC8 never requires a **positive** walk-phase observation, so omitting that phase entirely could pass every listed criterion.

   **Fix:** Require a direct zero-invocation assertion for identity/pattern-only misses. Add a PTY case whose outside-root worktree forces the lazy walk, asserting the repositories phase appears; retain the once-per-run assertion.

4. **Minor — AC8 does not fully establish stderr-only detection.**  
   [brief.md:44](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:44) redirects stdout and stderr independently, but leaves stdin attached to the PTY. The helper spawns the whole command on the slave terminal ([tests/common/mod.rs:704](/home/risan/code/context-knowledge/tests/common/mod.rs:704)). An implementation requiring both stdin and stderr to be terminals would pass these cases while violating R6.

   **Fix:** Extend case (a) with stdin redirected from `/dev/null`, keeping stderr on the PTY and stdout captured. Require progress to remain visible. This is feasible through the existing shell-wrapper approach.

5. **Minor — Zero-candidate reporting needs explicit preservation.**  
   R6 and AC8 introduce zero-candidate behavior, but [Must not change](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:57) does not protect run-report delivery in that case. Today reporting occurs after the candidate loop even when it is empty ([collect/mod.rs:841](/home/risan/code/context-knowledge/src/collect/mod.rs:841)); [tests/collect.rs:1391](/home/risan/code/context-knowledge/tests/collect.rs:1391) checks that a zero-upload rerun still fails when reporting is unreachable.

   **Fix:** Add: “Suppressing the uploading phase for zero candidates does not bypass local run-report persistence, report delivery, delivery-error handling, or existing exit behavior.”

VERDICT: revise