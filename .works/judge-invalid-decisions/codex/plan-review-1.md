No findings requiring a plan change.

Verified against `ca20b6f`. The design correctly separates whole-answer failures from invalid entries, preserves retry state, checks freshness before fallback, retains both stale-check increments, and logs fallbacks after commit. The planned tests cover the production regression, legacy progress, retry/restart persistence, and retarget behavior.

Read-only review only; no tests, network calls, or file changes.

Verdict: safe to implement as-is.

