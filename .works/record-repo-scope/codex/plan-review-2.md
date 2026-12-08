Reviewed against `main @ 06d2154`, using read-only commands. No tests, network calls or file changes.

The revised D1 addresses the earlier duplicate-text and quoted-token problems. The transactional server union, preservation of `updated_at`, and claim-time offered-list snapshot fit the current code. No earlier findings need repeating.

1. **NEW — Major — `material:behavior` — Path exclusions do not invalidate persisted counts.**  
   **Plan:** D6; S8 `count_calls` and ranking; S9 retry handling.  
   **Code:** [scope.rs:126](/home/risan/code/context-knowledge/src/collect/scope.rs:126), [mod.rs:745](/home/risan/code/context-knowledge/src/collect/mod.rs:745).

   Path exclusions run only when counting, while persisted state retains identities without their paths. For example: counting discovers B, its upload fails, the owner adds B’s directory to `exclude`, then retries. The counted-offset guard skips those calls, and ranking checks only identity exclusions, so B is newly delivered despite the current path exclusion. This violates R2 and the stated exclusion behavior.

   **Fix:** Detect changes to effective path exclusions and rebuild the touched counts from readable history before delivery, without changing upload positions or carry. Add the failed-upload → add path exclusion → retry regression test.

2. **NEW — Major — `material:behavior` — Ranking uses partial history before uploading.**  
   **Plan:** D3–D4; S8 counting immediately after each `clean_records`; S9 count pass stopping at `initial.offset`.  
   **Code:** [codex.rs:429](/home/risan/code/context-knowledge/src/collect/codex.rs:429), [opencode.rs:225](/home/risan/code/context-knowledge/src/collect/opencode.rs:225), [mod.rs:730](/home/risan/code/context-knowledge/src/collect/mod.rs:730).

   Readers return bounded chunks. On a fresh large source, the first upload therefore ranks only the first chunk, even though later readable calls can change the top 20. Those early identities permanently acquire first-accepted positions on the server. Later high-reference repositories can then fall outside extraction’s first 20. Persisting cumulative counts eventually does not satisfy R3’s complete-history requirement or undo that ordering.

   **Fix:** Finish a count-only pass through the complete readable source before selecting the upload list. Preserve separate counting progress and privacy carry as needed. Test more than one reader chunk, with late calls changing the top 20, including interruption and retry.

3. **NEW — Major — `material:behavior` — Empty backfills bypass server acceptance and gap recovery.**  
   **Plan:** D5; S9’s “empty list → mark delivered” branch and empty-set test expectation.  
   **Code:** [sessions.rs:88](/home/risan/code/context-knowledge/src/store/sessions.rs:88), [mod.rs:779](/home/risan/code/context-knowledge/src/collect/mod.rs:779).

   R5 requires completion only after server acceptance. The plan instead records an empty set as delivered locally. A tracked non-repository session whose server copy was lost consequently sends no metadata request, never detects the gap, and is marked complete.

   **Fix:** Send the metadata-only upload even for an empty list; mark delivery after a successful non-gap response. Test empty-set success, failure/retry and server-gap recovery. Update S9’s expected request count.

4. **NEW — Major — `material:behavior` — Explicit `global` is ignored when repository choices are disabled.**  
   **Plan:** D8, D11; S11 `parse_step`’s `offered == None` branch.  
   **Code:** [jobs.rs:1699](/home/risan/code/context-knowledge/src/store/jobs.rs:1699), [output.rs:140](/home/risan/code/context-knowledge/src/extract/output.rs:140).

   A single-repository session uploaded without `touched_repos` has no stored choices. The planned fallback calls legacy `parse_extract`, which deliberately ignores `repo`; an explicit `"repo": "global"` is therefore filed under the session repository. R9 explicitly requires honoring `global`. Preserving the old prompt bytes does not require ignoring this output field.

   **Fix:** In the job parser, resolve output scope even when choices are disabled, using an empty offered list and the session scope as default. Keep the legacy parser unchanged for its other callers. Add a no-touched-rows extraction test returning explicit `global`.

These fixes implement the settled brief; none requires a product-behavior escalation.

**Verdict: Not safe to implement as-is; resolve the four Major findings first.**

