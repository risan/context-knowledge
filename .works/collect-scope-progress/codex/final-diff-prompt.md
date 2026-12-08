GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

Final pre-merge review of branch feat/collect-scope-progress (cwd) against main. Contract: .works/collect-scope-progress/brief.md and plan.md; build-report.md and check-report.md describe what was done and checked (suite 1166 passed, 0 failed; clippy and fmt clean). Read the whole code diff `git diff main...HEAD -- src tests README.md`.

Look for correctness bugs, contract gaps (every R/AC), Must-not-change violations, unsafe code issues (the ioctl), terminal-output bugs (stdout pollution, wrapping, leftovers on error), and privacy/scope regressions. Rank Blocker/Major/Minor with file:line evidence and a fix. End with "VERDICT: merge" or "VERDICT: fix first".
