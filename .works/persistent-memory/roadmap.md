# Context Knowledge — roadmap

Status: done

| # | Child | Route | After | Conflicts | Covers | Status |
|---|---|---|---|---|---|---|
| 1 | `work/core-server/` — `ck` binary, server, versioned store, repo identity, keyword search, agent CLI, device auth | bounded-change | — | — | AC1, AC2, AC3, AC9, AC10, AC17, AC20 | merged #1 |
| 2 | `work/session-collect/` — `ck collect` for four harnesses, privacy filter, exactly-once upload, history dry run, `ck setup` and client timer | bounded-change | 1: store, auth, repo identity, `ck status` | 4: CLI command list, schema migrations, server routes | AC4, AC10, AC14, AC16, AC21, AC22 | merged #2 |
| 3 | `work/extraction-worker/` — job queue, `ck worker`, API and CLI providers, extraction with quote check, trust and merge, retention | bounded-change | 2: stored sessions and the job-directory exclusion | — | AC3, AC4, AC11, AC12, AC14, AC19 | merged #3 |
| 4 | `work/markdown-export-import/` — lossless Markdown export with Git push, validated import | bounded-change | 1: record and version model | 2: CLI command list, schema migrations, server routes | AC6 | merged #4 |
| 5 | `work/hybrid-search/` — local embeddings, hybrid ranking with fallback, `ck eval` gate, usage signals, speed and memory benchmark | bounded-change | 3: merge step to upgrade, a job to run during the benchmark | 6: search module, server routes | AC8, AC15, AC18 | merged #5 |
| 6 | `work/web-view/` — owner login, browse and history, owner edits, line corrections, `ck flag` | bounded-change | 3: job queue for correction jobs | 5: search module, server routes | AC1, AC3, AC13, AC20 | merged #6 |
| 7 | `work/consolidation/` — consolidation job, read-only repo checks, run report and revert, server schedules for consolidation and export | bounded-change | 3: job queue; 4: export; 5: usage signals | — | AC3, AC5, AC15, AC21 | merged #7 |
| 8 | `work/end-to-end/` — one scenario across all children | quick-change | 1–7: every child built | — | AC4, AC6, AC10 | merged #8 |

Build order with one builder (DeepSeek workers): 1 → 2 → 3 → 4 → 5 → 6 → 7 → 8.

## Integration
- Session upload contract between #2 and #3, job queue contract between #3, #6 and #7, record/version model between #1 and every child, and Markdown format between #4 and #7's scheduled export — owner: final row #8 — check: the AC1 scenario in `work/end-to-end/brief.md` run against the combined branches.
