# Consolidation, repo checks and server schedules

Status: ready
Type: feature
Route: bounded-change — one maintenance job type, one check job type and the server scheduler
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Maintenance slice of Context Knowledge (`.works/persistent-memory/brief.md`): "periodically summarize on top of these summaries, validate each one, remove unneeded or contradictory things after automated verification", and run export periodically.

## Goal
The knowledge base stays small, current and consistent without the owner's routine attention, and every automatic change can be explained and reverted.

## Target
- `/home/risan/code/context-knowledge` — the `ck` crate; job queue from `extraction-worker`, usage signals from `hybrid-search`, export from `markdown-export-import`.

## Requirements
- R1 — `ck consolidate`: a job over the summaries and findings since its last run that: adds durable records from repeated or important findings; merges duplicates into one record (sources combined); resolves conflicts that evidence settles and leaves the rest as `conflict`; marks records outdated whose validity window has passed; archives low-value records (unused for a long time per usage signals, superseded, or trivial); and uses zero-result searches: when an existing record answers a logged zero-result query, the query wording is added to its aliases; queries no record answers are listed in the report as knowledge gaps.
- R2 — Evidence rule: a record is raised to `confirmed` only by evidence per the parent rule — owner action, a user-written statement, or a repo check. Nothing is confirmed from an assistant's statement alone.
- R3 — Repo checks: claims about a repo's code or config are checked by a check job on a client worker that has the repo, read-only, against the default branch as last fetched from the remote. Content seen only on other branches or uncommitted changes does not confirm. A claim the check contradicts becomes `conflict` or `outdated` with the check as evidence. A check is recorded as a repo-check source (`core-server` R2).
- R4 — Report: each run writes a report listing every change with its reason and evidence, readable in `ck status` and the web view.
- R5 — Revert: every change of a run can be reverted one by one or as a whole run; archived records stay in history and in `--history` searches.
- R6 — Server scheduler: `ck serve` runs consolidation and export (with push) on configured schedules (default daily); `ck status` shows each schedule's last run, result and next run. A run that fails is reported and retried at the next slot.

## Edge cases and failures
- No client worker has the repo → its check jobs stay pending and are listed; the claims keep their status.
- Consolidation result based on a record that changed meanwhile → recomputed or `conflict` (`core-server` R3).
- Provider unavailable → the run fails visibly; nothing is half-applied.

## Must not change
- Contracts of `core-server`, `extraction-worker`, `hybrid-search`, `markdown-export-import` — their briefs under `.works/persistent-memory/work/`.

## Acceptance criteria
- [ ] AC1 [R1] — On a fixture batch, one run adds a durable record, merges a duplicate, flags a conflict it cannot settle, marks an expired record outdated, and archives an unused one.
- [ ] AC1a [R1] — A logged zero-result query that a fixture record answers becomes an alias of that record, and the same query then finds it with keyword search; an unanswered query appears in the report's gaps.
- [ ] AC2 [R2] — An assistant-only claim stays `unverified` after a run.
- [ ] AC3 [R3] — A claim matching a fixture repo's default branch is confirmed; one present only on a feature branch is not; one contradicted becomes `conflict` or `outdated`.
- [ ] AC4 [R4, R5] — The run report lists each change with reason and evidence; reverting the run restores every record to its prior version.
- [ ] AC5 [R6] — With short test schedules, consolidation and export run without a manual command and `ck status` shows last and next runs.

## Out of scope
- New collection or extraction behavior; the export format (`markdown-export-import`).

## Assumptions
- Needs `extraction-worker`, `markdown-export-import` and `hybrid-search` — `.works/persistent-memory/roadmap.md` rows 3, 4 and 5.
- "Unused for a long time" defaults to 90 days with no retrieval; configurable.
