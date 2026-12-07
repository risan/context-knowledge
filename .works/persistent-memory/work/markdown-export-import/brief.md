# Markdown export and import

Status: ready
Type: feature
Route: bounded-change — two commands over the core store with a lossless file format
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Portability slice of Context Knowledge (`.works/persistent-memory/brief.md`): "periodically dump as markdown and push to repo, also a way to turn these markdown back as the database".

## Goal
The whole knowledge base exists as readable Markdown in a Git repo and can rebuild an empty server without loss.

## Target
- `/home/risan/code/context-knowledge` — the `ck` crate built by `core-server`.

## Requirements
- R1 — Export: `ck export <dir>` writes one Markdown file per record (front matter: ID, kind, scope, status, aliases, sources with quotes, links, validity window; body as Markdown), grouped by scope so a person can browse it, plus each record's earlier versions. Archived records are included and marked.
- R2 — Git push: with a configured Git remote, `ck export --push` commits the changes with a message summarizing them and pushes. No change → no commit.
- R3 — Stable output: exporting an unchanged store twice yields byte-identical files, so Git diffs show only real changes.
- R4 — Import: `ck import <dir>` into an empty server restores every record with the same IDs, statuses, sources, links, validity windows, archived state and version history. It needs no network.
- R5 — Safety: import validates the whole input first; any invalid file → nothing is written and every problem is listed. Import into a non-empty server is refused unless `--replace`, which still validates first and keeps the old store recoverable until the import succeeds.
- R6 — Derived data: search indexes (and later, vectors) are rebuilt after import, not exported.

## Edge cases and failures
- Push fails (auth, network) → the local commit stays; exit `2` with the Git error; the next export pushes it.
- A hand-edited file with a broken link target → listed as invalid; nothing imported.
- Two files claiming the same ID → invalid.

## Must not change
- `core-server` record and version contracts — `.works/persistent-memory/work/core-server/brief.md`.

## Acceptance criteria
- [ ] AC1 [R1, R4] — Export a seeded store (with versions, links, a conflict, an archived record, and session, owner, client and repo-check sources), import into an empty server with networking disabled, and `ck get --json` for every record matches the original, including history.
- [ ] AC2 [R3] — Two exports of an unchanged store are byte-identical.
- [ ] AC3 [R2] — `--push` to a local bare repo creates one commit; a second run with no change creates none.
- [ ] AC4 [R5] — Importing a directory with one corrupt file writes nothing and names the file; the target store is unchanged.
- [ ] AC5 [R5] — Import into a non-empty server without `--replace` is refused.

## Out of scope
- The export schedule (`consolidation`); offline search from the export (parent Out of scope).

## Assumptions
- Needs `core-server` — `.works/persistent-memory/roadmap.md` row 1.
