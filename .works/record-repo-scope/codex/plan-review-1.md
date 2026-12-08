I found **three Major issues and two Minor corrections**. The transactional server union, unchanged settle timestamp, claim-time repository loading, and per-step scope snapshot are sound.

1. **Major — `material:behavior` — D1, S2 `survives`, S8 cleaning/counting.**  
   Plan: [D1](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:47). Code: [privacy.rs:53](/home/risan/code/context-knowledge/src/collect/privacy.rs:53), [mod.rs:500](/home/risan/code/context-knowledge/src/collect/mod.rs:500).

   A matching substring elsewhere in the call does not prove the candidate’s original occurrence survived cleaning. For example:
   ```json
   {"api_token":"/home/u/code/private/f","description":"see /home/u/code/private/f please"}
   ```
   Redaction removes the `api_token` value. The description is not a whole-value path candidate under R1, but its delimited substring makes `survives` accept the removed candidate. That violates R2. The risk paragraph acknowledges this case but incorrectly treats it as safe.

   **Fix:** Preserve candidate provenance through cleaning—associate each candidate with its original occurrence and require that occurrence to survive. Add this duplicate-text regression case. Allowing unrelated text to rescue a removed candidate would require a product escalation.

2. **Major — `material:behavior` — D1, S2 shell lexer, S8 `count_calls`.**  
   Plan: [S2](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:211). Code: [mod.rs:237](/home/risan/code/context-knowledge/src/collect/mod.rs:237).

   Quote removal means valid lexer output need not appear verbatim in the cleaned command. For:
   ```sh
   cat /home/u/code/"my repo"/f
   ```
   the lexer produces `/home/u/code/my repo/f`, while today’s renderer preserves the embedded quotes. `survives` therefore drops a valid R1 candidate. The planned test covers quoting the entire token, which misses this case.

   **Fix:** Keep the decoded candidate separately from its original source span or spans, and check survival using those spans. Add mixed quoted/unquoted token tests through the collector.

3. **Major — `material:behavior` — S2 `resolve`, D2/S5 exclusion checks.**  
   Plan: [S2 normalization](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:195), [D2](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:56). Code: [scope.rs:31](/home/risan/code/context-knowledge/src/collect/scope.rs:31).

   Lexically collapsing `..` before calling `PathForms::of` loses the path needed for symlink exclusion. Suppose `~/code/b/link` points to excluded `~/scratch/nested`. The candidate `~/code/b/link/../f` resolves through the symlink into `~/scratch/f`. The planned normalization instead produces `~/code/b/f`, allowing it to contribute repository `b`. Current scope resolution canonicalizes the existing ancestor before rebuilding missing suffixes.

   **Fix:** Perform exclusion checks on the expanded absolute path while preserving symlink-sensitive components, before lexical collapse. Add a symlink-followed-by-`..` regression test.

4. **Minor — `material:behavior` — S8 `touched_list_is_bounded_and_ranked`.**  
   Plan: [expected ranking](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:425). Code: [tool-call fixture](/home/risan/code/context-knowledge/tests/common/sessions.rs:270), [reader call handling](/home/risan/code/context-knowledge/src/collect/claude.rs:402).

   `r22` already has one reference from the initial sequence. The additional call naming it three times contributes **one more reference**, so it ties `r01` at two. The stated expected list contradicts R3 and S3.

   **Fix:** Expect `[r00, r24, r23, r01, r22, r02..r16]`. Retain the assertion that repeated paths within that call add only one reference.

5. **Minor — `nonmaterial` — S6 downgrade statement.**  
   Plan: [S6 Data](/home/risan/code/context-knowledge/.works/record-repo-scope/plan.md:325). Code: [state.rs:79](/home/risan/code/context-knowledge/src/collect/state.rs:79), [store/mod.rs:231](/home/risan/code/context-knowledge/src/store/mod.rs:231).

   “A downgrade ignores the new tables” is false: the earlier client rejects `user_version = 2` because it knows only migration 1.

   **Fix:** State that older clients refuse the upgraded state database. Do not change migration behavior to match the current wording.

Reviewed read-only against `main` at `06d2154`, after the dependency merged during review. No tests were run and no files were changed.

**Verdict: Not safe to implement as-is; fix candidate provenance, quote handling, exclusion-check ordering, and the two Minor corrections first.**

