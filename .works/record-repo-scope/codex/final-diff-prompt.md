GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show/diff). Do not run tests, builds or network commands.

Final pre-merge review of branch feat/record-repo-scope (cwd) against main. Contract: .works/record-repo-scope/brief.md and plan.md (incl. "Changes after build"); build-report.md and check-report.md describe what was done and checked (suite 1252 passed, 0 failed; clippy and fmt clean; check fixed a symlink exclusion leak, an offered-prefix budget bug and a keyword-limit count).

Read the whole code diff `git diff main...HEAD -- src tests README.md docs`. Focus:
1. Privacy: can any excluded repository, path under an excluded path, or content from a <private> block / redacted secret ever produce an identity in the `touched_repos` upload or in a record's scope? Include symlinks, `..`, `~`, relative paths, Codex encoded arguments, apply_patch headers.
2. Model-chosen scopes accepted only from that step's exact offered list; default rule (session repo, else sole offered repo, else global).
3. Dedupe and similarity never cross scopes.
4. Client-state and server migrations keep existing data; a metadata-only upload does not change `updated_at`; backfill reaches all sessions once.
5. Any regression for sessions started inside one repo (must behave exactly as before).
Rank Blocker/Major/Minor with file:line evidence and a fix. End with "VERDICT: merge" or "VERDICT: fix first".
