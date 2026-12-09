GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

Final pre-merge review of branch fix/judge-invalid-decisions (cwd) against main. Contract: .works/judge-invalid-decisions/brief.md and plan.md (incl. "Changes after build"); build-report.md and check-report.md describe what was done and checked (suite 1271 passed, 0 failed; clippy and fmt clean).

Read the whole code diff `git diff main...HEAD -- src tests`. This fixes a live production bug (judge answers naming F<n> for finding n failed whole extraction jobs). Focus:
1. Can any judge answer still fail a job other than R2's whole-output cases? Can the judge loop forever (no progress toward decision, fallback, or MAX_REJUDGES)?
2. Freshness precedence (R5), rejudge accounting (R6), cumulative per-finding counts across retry/restart (R4), retarget preservation, legacy progress (R7).
3. Any change to valid-answer behavior, extraction, record writes, dedupe, scope rules from #15.
4. The fallback stats field and log line: emitted once per finding, only after a successful commit.
Rank Blocker/Major/Minor with file:line evidence and a fix. End with "VERDICT: merge" or "VERDICT: fix first".
