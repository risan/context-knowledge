# Web view and line corrections

Status: ready
Type: feature
Route: bounded-change — one server-rendered web view plus the correction job type
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Browsing slice of Context Knowledge (`.works/persistent-memory/brief.md`): "allow user to mark: these lines are inaccurate → LLM updates the knowledge base"; reading is a nice-to-have for learning and re-validating.

## Goal
The owner can read, search and correct the knowledge base in a browser, and a marked mistake is fixed by an LLM as a reviewable, reversible version.

## Target
- `/home/risan/code/context-knowledge` — `ck serve` from `core-server`; job queue from `extraction-worker`.

## Requirements
- R1 — Login: every page and endpoint behind the web view requires the owner's login with the owner password (`core-server` R10a); without it nothing is read or changed.
- R2 — Browse: list records by repo, kind and status; search with the same ranking as `ck search`; a record page shows body, status, validity window, sources with quotes, links in both directions, and version history with a difference view between any two versions.
- R3 — Owner actions: edit a record, confirm it, restore a version. Changes made here count as owner action (confirmed).
- R4 — Line correction: the owner selects lines of a record, marks them inaccurate with a note, and a correction job is queued. The job writes a new version from the note and the record's sources; the page shows the difference. Status is per record (each record states one fact, per `extraction-worker` R4): the corrected version is `unverified` unless the owner's note states its changed content, in which case it is `confirmed`; the previous version stays restorable.
- R5 — Agent flag: `ck flag <id> --note "<text>"` queues the same correction job; the corrected version is `unverified`.
- R6 — Version safety: a correction prepared against an older version is recomputed against the current one or shown as a conflict; it never overwrites a newer version.
- R7 — Light pages: server-rendered pages with minimal script; no separate frontend build.

## Edge cases and failures
- Correction job fails → the record is unchanged; the page shows the failed job with retry.
- Owner edits while a correction job is running → R6 applies.

## Must not change
- `core-server` record, version and auth contracts; `extraction-worker` job queue contract — `.works/persistent-memory/work/core-server/brief.md`, `.works/persistent-memory/work/extraction-worker/brief.md`.

## Acceptance criteria
- [ ] AC1 [R1] — Every web route returns a login redirect or 401 without a session and changes nothing.
- [ ] AC2 [R2] — A record page shows sources, links both ways and a difference between two versions.
- [ ] AC3 [R3] — An edit in the web view creates a confirmed new version; restore brings back the old text.
- [ ] AC4 [R4] — Marking two lines with a note produces a correction job; with a recorded model response, the new version changes those lines and is `unverified`; when the note states the new content, it is `confirmed`.
- [ ] AC5 [R5] — `ck flag` creates the same job; the corrected version is `unverified`.
- [ ] AC6 [R6] — A correction finishing after an owner edit does not overwrite the edit.

## Out of scope
- Dashboards, graph visualizations, multi-user accounts.

## Assumptions
- Needs `core-server` and `extraction-worker` — `.works/persistent-memory/roadmap.md` rows 1 and 3.
