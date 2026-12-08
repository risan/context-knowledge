GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

You are the tech lead reviewing a behavior brief before planning. Repo: /home/risan/code/context-knowledge (Rust, `ck` binary). Brief: .works/collect-scope-progress/brief.md. Scout facts: .works/collect-scope-progress/scout-context-knowledge.md. Verify claims against the code (src/config.rs, src/repo.rs, src/collect/scope.rs, src/collect/mod.rs, src/cli/collect_commands.rs, tests/collect.rs, README.md).

Review for: ambiguity a planner or builder would trip on, requirements that contradict current code or each other, missing acceptance criteria, edge cases that matter (identity normalisation of patterns, chain-root vs whole-chain semantics, worktrees, Codex repo_hint, the include walk, TTY detection and test feasibility with portable-pty), and behavior the change could break that is not listed under Must not change. Do not ask for new capability.

Output: findings ranked Blocker / Major / Minor, each with evidence (file:line) and a concrete fix to the brief text. End with a verdict line: "VERDICT: ready" or "VERDICT: revise".

This is round 4. Earlier findings: .works/collect-scope-progress/codex/brief-review-1.md, brief-review-2.md and brief-review-3.md; check each is resolved and look for new problems.
