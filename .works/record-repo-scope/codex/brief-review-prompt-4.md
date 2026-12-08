GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

You are the tech lead reviewing a behavior brief before planning. Repo: /home/risan/code/context-knowledge (Rust `ck`). Brief: .works/record-repo-scope/brief.md. Scout facts: .works/record-repo-scope/scout-context-knowledge.md and .works/collect-scope-progress/scout-context-knowledge.md. The brief depends on .works/collect-scope-progress/brief.md (owner patterns), which will merge first. Verify claims against src/collect/*, src/api.rs, src/server/routes.rs, src/store/{sessions,schema,jobs,similar,search}.rs, src/extract/{prompt,output,merge}.rs, src/collect/state.rs, tests/.

Review for: ambiguity a planner or builder would trip on (what counts as a tool-call input per harness, how a path maps to a repo, the backfill trigger and client state compatibility, union semantics and settle interaction, extraction default rule, prompt budget), contradictions with current code or each other, missing or unverifiable acceptance criteria, privacy risks (excluded identities leaving the machine; paths in prompts), and behavior the change could break that is not under Must not change. Do not ask for new capability.

Output: findings ranked Blocker / Major / Minor, each with evidence (file:line) and a concrete fix to the brief text. End with "VERDICT: ready" or "VERDICT: revise".

This is round 4. Earlier findings: .works/record-repo-scope/codex/brief-review-1.md, brief-review-2.md and brief-review-3.md; check each is resolved by the revised brief and look for new problems.
