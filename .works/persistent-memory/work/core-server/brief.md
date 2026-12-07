# Core server, store and agent CLI

Status: ready
Type: feature
Route: bounded-change — one new Rust crate with a coherent first slice: store, keyword search, CLI and auth
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
First slice of Context Knowledge (`.works/persistent-memory/brief.md`): the single `ck` binary, the server that owns the knowledge store, and the agent-facing CLI to read and write records.

## Goal
An agent can save, find, read and follow records on one central server with one fast CLI call, and the owner can edit, confirm and restore them.

## Target
- `/home/risan/code/context-knowledge` — empty repo; this child creates the Rust project.

## Requirements
- R1 — One binary: a single Rust executable `ck` (stable 1.100, edition 2024, Linux x86_64) runs as server (`ck serve`) and as client for every other command.
- R2 — Records: each record has a stable ID, kind (free text, not a fixed list), title, body, aliases, scope (global, or one repo identity), status (`unverified`, `confirmed`, `outdated`, `conflict`, `archived`), sources, each one of: a session reference with quoted lines, their authors and turn timestamps; the owner (with an optional note); a client (device name, for records an agent wrote with `ck add` or `ck edit`; never counts as owner evidence or confirms); or a repo check (repo identity, commit checked, paths, result), typed directed links to other records, and an optional validity window (valid from, valid until).
- R3 — Versions: every change to a record creates a new version under the same ID; any earlier version can be restored as a new version. A change prepared against an older version is never applied over a newer one: it is rejected as a version conflict for the caller to redo.
- R4 — Repo identity: a repo's identity is its normalized git remote (SSH and HTTPS forms of the same remote are equal). A renamed or second clone resolves to the same identity; a same-named repo with a different remote does not.
- R5 — Keyword search and exact lookup: `ck search <query>` ranks records by keyword relevance over title, aliases and body, with exact ID, title or alias matches first. After those, results are ordered by relevance, with a ranking boost for the current directory's repo: a strong global match can outrank a weak repo match. [Q2] Other repos' records are excluded unless asked for. Archived records are excluded unless `--history` is given.
- R6 — Agent output: `ck search` prints the top 5 by default, one line per result: ID, status, scope, title, snippet. `ck get <id>` prints the full record with sources, links and validity window. `ck related <id>` lists linked records in both directions with the link type. Each accepts `--json` with a documented, stable shape.
- R7 — Writes: `ck add` creates a record (status `unverified`, a client source naming the calling device). `ck edit <id>` opens the record as Markdown in `$EDITOR` and saves a new version; claims changed from a client are `unverified`. `ck confirm <id>` and `ck restore <id> <version>` are owner actions: they require the owner password, read interactively from the terminal (never from a flag, environment variable or file), and fail with exit `2` when no terminal is available. [Q3] `ck link <a> <type> <b>` adds a link.
- R8 — Status display: a time-bounded record shows its validity window; a `conflict` record shows both sides with their evidence; `unverified` is visibly marked in every output form.
- R9 — Exit codes: `0` results found or action done; `1` no results; `2` error, including an unreachable server, with a message naming the server URL. There is no fallback to any local copy.
- R10 — Auth: every client request carries a per-device token issued by the server (`ck device add <name>`, `ck device revoke <name>`); requests without a valid token read and change nothing. By default the server listens only on addresses the owner configures (LAN or Tailscale), never all interfaces.
- R10a — Owner password: the server stores one owner password as a salted slow hash, set on the server host (`ck owner set-password`). The same password is the web view's login (`web-view` R1). A wrong password changes nothing; repeated failures are slowed down.
- R11 — Status: `ck status` reports server reachability, version, record counts by status, and the calling device's name.

## Edge cases and failures
- Directory with no git remote → scope is global only; the command still works and says so in `--json`.
- Repo with several remotes → `origin` defines identity.
- Unknown ID in `ck get` / `ck related` → exit `1`, message naming the ID.
- `ck edit` saved with no change → no new version.
- `ck edit` after someone else saved a newer version → version conflict, edit text kept in a temp file and its path printed.
- Server database locked or corrupt → exit `2` with the cause; no partial write.

## Acceptance criteria
- [ ] AC1 [R2, R3, R7] — Edit a record with `ck edit`; `ck get` shows the new text, same ID and the original sources; `ck restore` brings back the old text as a newer version.
- [ ] AC2 [R3] — Two edits prepared from the same version: the second is rejected as a version conflict and the first is kept.
- [ ] AC3 [R4, R5] — A record scoped to a repo is found from a renamed clone of it and from an SSH-vs-HTTPS clone, and not from a same-named repo with a different remote.
- [ ] AC4 [R5, R6] — An exact ID and an alias each return their record at rank 1; `ck search` output is at most 5 lines by default and `--json` parses with the documented shape.
- [ ] AC5 [R6, R7] — After `ck link A consumes B`, `ck related A` and `ck related B` each list the other with the link type.
- [ ] AC6 [R8] — A record with a validity window, a `conflict` record and an `unverified` record each show their state in text and `--json` output.
- [ ] AC7 [R9] — With the server stopped, `ck search`, `ck get` and `ck status` exit `2` naming the server; a search with no hit exits `1`.
- [ ] AC8 [R10] — A request with no token or a revoked token is refused and changes nothing; a fresh server listens only on configured addresses.
- [ ] AC4a [R5] — A global record matching every query term outranks a current-repo record that shares only one term; between equally relevant records, the current-repo one ranks first.
- [ ] AC8a [R7, R10a] — `ck confirm` and `ck restore` with a valid device token but no terminal, or with a wrong password, exit `2` and change nothing; with the right password they succeed.
- [ ] AC9 [R1] — `cargo build --release` on stable 1.100 produces one `ck` executable that serves and acts as client.

## Out of scope
- Collection (`session-collect`), LLM jobs (`extraction-worker`), vector search and `ck eval` (`hybrid-search`), the web view (`web-view`), consolidation and schedules (`consolidation`), Markdown export/import (`markdown-export-import`).
- Confirmation by a user statement or a repo check (`extraction-worker`, `consolidation`); this child provides only the owner's `ck confirm`.

## Assumptions
- Client config (server URL, device token) lives in a per-user config file outside the knowledge store — parent brief Out of scope: no secrets in the store.

## Questions
- Q2 [RESOLVED] — Scope first or relevance first after exact matches? — Decision: relevance with a current-repo boost (user answer, 2026-12-07).
- Q3 [RESOLVED] — How are owner actions protected from agents holding a device token? — Decision: an interactively entered owner password, shared with the web login (user answer, 2026-12-07).
