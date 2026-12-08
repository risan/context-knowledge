1. **Blocker — The privacy promise is broader than the specified behavior.**  
   Brief lines 25 and 35 guarantee that excluded identities never leave the machine, but AC2 checks only the stored repository set. An included session can already contain `github.com/acme/secret` or its local path in tool arguments; those arguments remain uploaded transcript text. Separately, deriving identities before cleaning could expose a repository mentioned only inside `<private>` content. Cleaning currently happens after harness parsing: [mod.rs:477](/home/risan/code/context-knowledge/src/collect/mod.rs:477), [privacy.rs:126](/home/risan/code/context-knowledge/src/collect/privacy.rs:126).

   **Brief fix:** Replace the absolute guarantee with: “New repository metadata contains only permitted canonical identities, never filesystem paths. Repository derivation respects existing private-block and secret cleaning; removed content cannot contribute identities. Existing cleaned transcript upload behavior remains unchanged.” Extend AC2 to inspect outgoing metadata and cover private-only paths, configured path exclusions, and symlinks into excluded paths.

2. **Major — The 20-repository bound contradicts cumulative union semantics.**  
   R3 bounds the set per session, while R4 unions every upload. Two valid, disjoint lists of 20 produce 40 stored identities. Changing frequency rankings across runs can cause the same problem with one client. R6 then offers the entire stored union. The schema identifies sessions independently of device, so multiple devices can also contribute: [schema.rs:98](/home/risan/code/context-knowledge/src/store/schema.rs:98). AC3 tests only one upload.

   **Brief fix:** To retain union semantics, explicitly distinguish the limits: “Each client upload contains at most 20 identities. The stored union may exceed 20. Extraction offers at most 20 identities: the session repository first, then identities in first-accepted order.” Define reference counting for the client ranking—such as one reference per repository per tool call—and require incremental, retry, and multi-upload tests.

3. **Major — Exact-scope dedupe needs a stronger contract and acceptance test.**  
   R8 and “Must not change” cite stored-record filtering, but two other assumptions break when one session yields several scopes. Stored candidates currently use the **session’s** scope for every finding: [jobs.rs:247](/home/risan/code/context-knowledge/src/store/jobs.rs:247). Candidates among earlier findings have no scope filter: [similar.rs:208](/home/risan/code/context-knowledge/src/store/similar.rs:208), [similar.rs:227](/home/risan/code/context-knowledge/src/store/similar.rs:227). A `same` decision can consequently attach B’s evidence to A’s record: [merge.rs:270](/home/risan/code/context-knowledge/src/extract/merge.rs:270).

   **Brief fix:** Add: “Every dedupe stage uses the finding’s resolved scope, including stored candidates, earlier findings, semantic candidates, retargeting and final revalidation. `same` and `changed` never target another scope.” Add an extraction test with matching titles across A, B and global, including existing records and findings from earlier parts. Include `src/store/similar.rs` in Target.

4. **Major — Backfill completion and state compatibility are underspecified.**  
   Unchanged sessions currently skip processing entirely: [mod.rs:631](/home/risan/code/context-knowledge/src/collect/mod.rs:631). Empty-turn requests do not create missing sessions, and a gap returns before committing: [sessions.rs:88](/home/risan/code/context-knowledge/src/store/sessions.rs:88), [sessions.rs:127](/home/risan/code/context-knowledge/src/store/sessions.rs:127). Client state is migrated SQLite, including privacy carry state—not merely a serializable flag: [state.rs:12](/home/risan/code/context-knowledge/src/collect/state.rs:12). OpenCode sessions are database-backed: [mod.rs:45](/home/risan/code/context-knowledge/src/collect/mod.rs:45).

   **Brief fix:** Specify that unchanged, tracked, currently eligible sessions remain candidates while backfill is pending; historical rereading leaves existing turn checkpoints and privacy carry unchanged; completion is recorded only after successful metadata delivery, including an empty set. Failed delivery retries. Define a missing server session as deferred to ordinary gap recovery. Require an additive **client-state** migration preserving setup time, headers, reports, positions and carry. AC5 should cover all four harness sources, failed delivery, empty results, and excluded sessions.

5. **Major — Settle preservation does not ensure backfill precedes extraction.**  
   Restarting `ck serve` starts its configured worker and job ticker: [server/mod.rs:313](/home/risan/code/context-knowledge/src/server/mod.rs:313). Already-settled historical sessions can be extracted before the next collector run supplies their repositories: [jobs.rs:1290](/home/risan/code/context-knowledge/src/store/jobs.rs:1290). Metadata arriving afterward does not make completed turns eligible again. Thus “no records exist yet” does not by itself make the rollout safe.

   **Brief fix:** Add a rollout constraint: “Keep extraction workers stopped while the upgraded API receives the first backfill; resume extraction only after backfill succeeds.” Clarify R4 as: “Metadata-only changes leave `updated_at` unchanged; accepting new turns retains today’s timestamp behavior.” Add a test that backfilled repositories are available to the first extraction of an already-settled session.

6. **Major — “Offered repositories” needs a stable meaning during an active model call.**  
   R7 does not say whether validation uses the list actually sent to the model or the session’s latest union. Session metadata is loaded at claim and loaded again at submission: [jobs.rs:1042](/home/risan/code/context-knowledge/src/store/jobs.rs:1042), [jobs.rs:1446](/home/risan/code/context-knowledge/src/store/jobs.rs:1446). An intervening upload could make a previously unoffered model value pass validation.

   **Brief fix:** Add: “Each extraction step validates against the exact offered list sent with that step. Later uploads affect subsequent steps. Passage preparation and final submission use the same list and default.” Add a claim → repository upload → submission test.

7. **Major — R1 leaves the tool-input grammar to the builder.**  
   The harness readers have distinct input envelopes: Claude `tool_use.input`, Codex `function_call.arguments` and `custom_tool_call.input`, OMP `toolCall.arguments`, and OpenCode `state.input`: [claude.rs:396](/home/risan/code/context-knowledge/src/collect/claude.rs:396), [codex.rs:380](/home/risan/code/context-knowledge/src/collect/codex.rs:380), [omp.rs:453](/home/risan/code/context-knowledge/src/collect/omp.rs:453), [opencode.rs:422](/home/risan/code/context-knowledge/src/collect/opencode.rs:422). Both inputs and results become `Author::Tool`; that author alone cannot distinguish them. “Paths that appear” also leaves quoting, embedded file contents, command strings and malformed JSON undefined.

   **Brief fix:** Enumerate those envelopes and define whether discovery scans all string values or designated path fields. Specify a conservative lexical grammar for shell paths and `cd`, including quoted spaces, unsupported substitutions, and multiple `cd` commands. State that commands are never executed and that relative targets use the fixed session cwd. For `apply_patch`, name the supported Add/Update/Delete/Move headers and exclude patch-body text from relative-header detection. Expand AC1 with these boundary cases and a tool result shaped exactly like a call.

8. **Major — The extraction promises conflict with the explicit default rule.**  
   Three contradictions need resolution:
   
   - R6–R7 allow `global` in a single-repo session; R8 promises exactly today’s attribution, which always uses the caller’s scope: [output.rs:140](/home/risan/code/context-knowledge/src/extract/output.rs:140).
   - Line 14 says findings about excluded repos become global, but an excluded model identity falls back to the included session repo under R7.
   - Line 54 says missing `repo` degrades to today’s behavior, but a session without a primary repo and with one touched repo now defaults to that touched repo.

   **Brief fix:** Preserve R7 and narrow the promises: “Missing or invalid model values follow R7. Single-repo attribution remains unchanged when the model omits `repo`; explicit `global` is honored. The prompt instructs the model to use global when a finding’s repository is unavailable, including excluded repositories; this is a model instruction, not a server-enforced determination of subject matter.” Update R8, AC9 and line 54 accordingly.

9. **Major — Prompt-budget preservation has no acceptance criterion.**  
   R6 adds metadata and instructions without requiring them to participate in budgeting. Existing budgeting subtracts the system prompt and rendered session context: [prompt.rs:196](/home/risan/code/context-knowledge/src/extract/prompt.rs:196). The piece planner deliberately emits at least one new character even when room is insufficient: [prompt.rs:289](/home/risan/code/context-knowledge/src/extract/prompt.rs:289). Counting identities alone does not establish that the final prompt fits, especially with the currently unbounded union.

   **Brief fix:** Add: “The rendered offered list and applicable system instructions count toward the existing provider input limit; existing summary/title trimming and turn splitting remain effective.” Require a budget test using the smallest supported provider limit, maximum-length identities, escaping, summary and prior titles, asserting that the complete system-plus-user input fits and extraction advances.

10. **Minor — “Malformed `repo`” needs explicit wrong-type tests.**  
    AC7 could be satisfied using only malformed strings. Adding `repo: Option<String>` would make numbers, arrays or objects fail `RawFinding` deserialization and drop the finding, rather than apply the promised default: [output.rs:215](/home/risan/code/context-knowledge/src/extract/output.rs:215).

    **Brief fix:** Add to AC7: “Missing, null, number, boolean, array, object and malformed-string `repo` values preserve an otherwise valid finding and apply the default; they do not increase its invalid/rejected count.”

VERDICT: revise