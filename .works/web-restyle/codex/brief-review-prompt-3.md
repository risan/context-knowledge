GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

You are the tech lead reviewing a behavior brief before planning. Repo: /home/risan/code/context-knowledge (Rust `ck` binary; server-rendered web UI with maud in src/web/). Brief: .works/web-restyle/brief.md. Verify claims against src/web/*.rs and tests/web.rs (and tests/common/web.rs).

Review for: ambiguity a planner or builder would trip on (visual requirements must be checkable), requirements that contradict current code, tests or the CSP (e.g. `style-src 'unsafe-inline'`, `img-src 'none'`, `form-action 'self'`), acceptance criteria that are not verifiable or are missing, feasibility of screenshots with >=20 records (how would the builder get sample data?), page-weight criterion, and behavior the redesign could break that is not under Must not change. Do not ask for new capability.

Output: findings ranked Blocker / Major / Minor, each with evidence (file:line) and a concrete fix to the brief text. End with "VERDICT: ready" or "VERDICT: revise".

This is round 3. Earlier findings: .works/web-restyle/codex/brief-review-1.md and brief-review-2.md; check each is resolved by the revised brief and look for new problems.
