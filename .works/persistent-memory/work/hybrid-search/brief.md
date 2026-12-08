# Hybrid search, evaluation and usage signals

Status: ready
Type: feature
Route: bounded-change — one retrieval upgrade with its measurement tools
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Search-quality slice of Context Knowledge (`.works/persistent-memory/brief.md`): "I want the search to be accurate and relevant", fast and memory-efficient.

## Goal
Agents find the right record even when they word the question differently, within the speed and memory targets, and the owner can measure it.

## Target
- `/home/risan/code/context-knowledge` — the `ck` crate: search from `core-server`, merge step from `extraction-worker`.

## Requirements
- R1 — Vectors: the server embeds every record version that is searchable, with a small local CPU embedding model that handles more than one language, and stores the vectors in the same SQLite database. New and edited records are embedded without blocking writes.
- R2 — Hybrid ranking: `ck search` combines keyword and vector rankings into one list, after filtering by scope and status. Exact ID, title and alias matches stay first.
- R3 — Fallback: when the model is missing or failing, search answers from keywords only and `--json` says so; `ck status` shows the embedding state.
- R4 — Merge upgrade: the extraction merge step (`extraction-worker` R7) uses the hybrid similarity to find candidate matches.
- R5 — `ck eval`: runs a versioned question set stored in the repo (exact IDs, aliases, relationships, direct and paraphrased wording, time-scoped facts, superseded facts, a topic absent from the examples) against a fixture store, and reports hit@1 and hit@5 for keyword-only and hybrid search, per question type. Stale and wrong-scope hits count as failures.
- R6 — Quality gate: every exact-ID and alias question is correct at rank 1; hybrid hit@5 is at least 0.85 overall and on paraphrased questions; hybrid is no worse than keyword-only on any question type.
- R7 — Usage signals: each record returned by `ck search`, `ck get` or `ck related` is counted; searches with no result are logged with their query and scope. `ck status` shows the top unused and most-used records and recent zero-result queries.
- R8 — Speed and memory: on the owner's server host, with a 50k-record store (bodies up to 2 KB), the model loaded and one extraction job running, 200 sequential `ck search` calls from the eval set have p95 under 100 ms over the LAN, and the server stays under 300 MB resident.

## Edge cases and failures
- Query in a different language from the record → still matched by the vector side.
- Re-embedding after a model change → done in the background; keyword search works meanwhile.

## Must not change
- `core-server` search output format, exit codes and `--json` shape (fields may be added, none removed) — `.works/persistent-memory/work/core-server/brief.md`.

## Acceptance criteria
- [ ] AC1 [R5, R6] — `ck eval` on the fixture store passes the quality gate and prints the per-type table for both modes.
- [ ] AC2 [R3] — With the model disabled, every exact-ID question still passes and search returns keyword results with the fallback flag.
- [ ] AC3 [R2] — A paraphrased question with no shared keywords returns its record in the top 5; a record from another repo is not returned.
- [ ] AC4 [R4] — A finding worded differently from an existing record is merged as the same fact (no duplicate).
- [ ] AC5 [R7] — After searches and gets, `ck status` shows the counts and the zero-result query.
- [ ] AC6 [R8] — A benchmark command reproduces the speed and memory measurement and reports p50, p95 and peak resident memory.

## Out of scope
- A separate vector database or a hosted embedding service; reranking models.

## Assumptions
- Needs `core-server` and `extraction-worker` (merge step, and a job to run during the benchmark) — `.works/persistent-memory/roadmap.md` rows 1 and 3.
