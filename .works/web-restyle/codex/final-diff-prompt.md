GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

Final pre-merge review of branch feat/web-restyle (cwd) against main. Contract: .works/web-restyle/brief.md and plan.md; build-report.md (incl. S8 browser checklist) and check-report.md describe what was done and checked (suite 1180 passed, 0 failed; clippy and fmt clean). Read the whole code diff `git diff main...HEAD -- src tests`.

Look for correctness bugs, behavior changes against the brief's Must-not-change list (form ownership, hidden values, CSRF, action visibility, escaping incl. new title attributes, whitespace rendering, security headers, no scripts), contract gaps (every R/AC), and CSS that would break the dense layout or keyboard focus. Rank Blocker/Major/Minor with file:line evidence and a fix. End with "VERDICT: merge" or "VERDICT: fix first".
