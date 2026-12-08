Round-1 findings **2, 3, 4, 6, 8, 9 and 10 are resolved**. Findings **1, 5 and 7 remain partially resolved**.

1. **Major — The rollout’s settle workaround does not stop extraction.**  
   [R10, brief.md:38](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:38) proposes a large `settle_minutes`. Settle controls enqueueing; already-pending extraction jobs are claimed without checking it ([jobs.rs:1026](/home/risan/code/context-knowledge/src/store/jobs.rs:1026)). The setting is also capped at seven days ([config.rs:1582](/home/risan/code/context-knowledge/src/config.rs:1582)). Restarting with providers configured starts the worker immediately ([server/mod.rs:313](/home/risan/code/context-knowledge/src/server/mod.rs:313)).

   **Brief fix:** Replace the settle example with: “Run the upgraded API with no configured providers and keep external workers stopped until backfill succeeds; then restore providers and resume workers. This also prevents already-queued jobs from being claimed.” Extend AC9 to cover a job queued before backfill.

2. **Major — The detection rules give conflicting answers for absolute shell tokens.**  
   [R1, brief.md:25](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:25) accepts every JSON string beginning with `/`, while the next rule rejects shell tokens containing substitutions or globs. For `{"cmd":"/code/b/*.rs"}`, the generic rule still discovers B through its existing ancestor, contradicting AC1’s “a glob … add nothing.” Dispatch is also unclear for malformed encoded arguments versus raw custom-tool patches: Codex currently handles these separately ([codex.rs:390](/home/risan/code/context-knowledge/src/collect/codex.rs:390), [codex.rs:434](/home/risan/code/context-knowledge/src/collect/codex.rs:434)).

   **Brief fix:** Specify exclusive parsing: “Command values use only the shell lexer; they are not also whole-string path candidates. Decode JSON-encoded function arguments before scanning; malformed encoded arguments contribute nothing. Raw custom `apply_patch` input uses the patch-header grammar without JSON decoding.” Add absolute glob and absolute substitution cases to AC1.

3. **Major — AC2 still requires behavior that R2 explicitly preserves.**  
   [AC2, brief.md:42](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:42) requires outgoing bodies to contain “no excluded identity and no path field.” Uploads necessarily contain the filesystem path `cwd` ([api.rs:393](/home/risan/code/context-knowledge/src/api.rs:393), [collect/mod.rs:735](/home/risan/code/context-knowledge/src/collect/mod.rs:735)). R2 also preserves cleaned transcript text, which can mention excluded identities and paths. Thus a correct implementation can fail this criterion.

   **Brief fix:** Replace that assertion with: “The **new identity-list field** contains no excluded identity or filesystem path; existing `cwd` and cleaned transcript behavior remain unchanged.” Include a transcript that retains an excluded-repository mention while its metadata omits that identity. Add a secret-redacted-only path case alongside the private-block case.

4. **Major — Cross-scope suppression can happen before the dedupe stages covered by R8.**  
   [R8, brief.md:36](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:36) protects candidate matching and merging, but extraction already suppresses previously recorded facts. `claim_titles` drops scope and sends only titles from earlier findings and records ([jobs.rs:407](/home/risan/code/context-knowledge/src/store/jobs.rs:407)); the prompt tells the model not to repeat those facts ([prompt.rs:31](/home/risan/code/context-knowledge/src/extract/prompt.rs:31)). An A finding titled “Deploy day” can therefore suppress a distinct B finding before scope-aware dedupe runs. AC8’s scripted findings would bypass this problem.

   **Brief fix:** Add to R6: “When repository choices are enabled, `already_extracted` identifies each title’s resolved scope, and suppression applies within that scope.” Extend prompt acceptance tests to cover identical titles from different scopes, including earlier parts and completed extraction jobs. Preserve the legacy prompt for sessions without touched metadata.

5. **Minor — The exclusion promise needs an explicit temporal exception.**  
   [Decision, brief.md:14](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:14) says excluded repositories are “never offered,” but [the edge case at line 59](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:59) retains previously delivered identities. R3 continues offering identities from that stored union.

   **Brief fix:** State: “Repositories excluded at collection time are not newly delivered. Adding an exclusion later stops future delivery but does not retract previously accepted identities or prevent their inclusion in later prompts.” This preserves the explicitly chosen no-deletion scope.

VERDICT: revise