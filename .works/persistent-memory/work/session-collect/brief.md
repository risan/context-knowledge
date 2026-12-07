# Session collection

Status: ready
Type: feature
Route: bounded-change — one client command family over four known session stores, uploading to the core server
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Collection slice of Context Knowledge (`.works/persistent-memory/brief.md`): "a command to collect all Claude Code, Codex CLI, OMP, OpenCode sessions", automatically, without hooks.

## Goal
Every work session from the four harnesses reaches the server exactly once, cleaned of private text and secrets, with no manual step and no hook.

## Target
- `/home/risan/code/context-knowledge` — the `ck` crate built by `core-server`.
- Session stores (scout): Claude Code `~/.claude/projects/<encoded-cwd>/*.jsonl`; Codex `~/.codex/sessions/YYYY/MM/DD/*.jsonl`; OMP `~/.omp/agent/sessions/<encoded-cwd>/*.jsonl`; OpenCode `~/.local/share/opencode/opencode.db` (SQLite, WAL).

## Requirements
- R1 — Readers: `ck collect` reads sessions from all four stores into one normalized form: harness, native session ID, working directory, repo identity (per `core-server` R4), start time, and ordered turns with author (user, assistant, tool), text and the turn's own timestamp (marked unknown when the harness stores none). It reads the OpenCode database without blocking OpenCode.
- R2 — Exactly once: a session is keyed by harness and native session ID. A rerun uploads nothing already accepted. Turns appended after an earlier run are uploaded exactly once on a later run. The local position advances only after the server confirms receipt, so an unreachable server loses nothing.
- R3 — Privacy filter, before anything leaves the machine: sessions in excluded repos or paths are skipped; text inside `<private>…</private>` is removed; secret-shaped values (API keys, tokens, private keys, passwords in URLs and connection strings) are replaced by a marker. [Q1]
- R3a — Collection scope [Q1]: by default every session is collected except those under an exclude list (default: `~/.cache`, `/tmp`, ck's job directory). Optional include roots narrow it: when set, a session is collected only if its working directory is under an include root, or its repo identity matches a repo found under an include root (so worktrees elsewhere still count). The owner's configuration sets the include root `~/code`.
- R4 — Own jobs excluded: sessions whose working directory is inside ck's job directory, including their child sessions, are never collected. `extraction-worker` runs every LLM job there.
- R5 — Scope in time: scheduled collection covers only sessions that started after `ck setup` on that machine. `ck collect --history` collects older sessions; `ck collect --history --dry-run` lists harnesses, repos and session counts it would process and uploads nothing.
- R6 — Setup: `ck setup` registers the server URL and device token, installs a per-user timer that runs `ck collect` every 15 minutes, and adds one marked instruction block ("use `ck` only when you lack context") to the Claude Code, Codex, OMP and OpenCode instruction files. A rerun changes nothing; content outside the marked block is untouched.
- R7 — Server side: the server stores each uploaded session's turns as pending extraction and lists them; `ck status` shows sessions collected per harness, the last collection run per device, its result and its next run.

## Edge cases and failures
- A session file still being written → the complete turns so far are taken; the rest follow on a later run.
- A malformed line or record → skipped and counted in the run result; the rest of the session is collected.
- Server unreachable → `ck collect` exits `2`; nothing is lost; the next run delivers.
- A harness not installed → its reader reports zero sessions, not an error.
- Unknown future format version → that session is skipped and reported in `ck status`.

## Must not change
- The user's harness instruction files and configs outside ck's marked block — `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`, `~/.config/opencode/AGENTS.md`, OMP config (scout).
- `core-server` contracts: record IDs, exit codes, device-token auth — `.works/persistent-memory/work/core-server/brief.md`.

## Acceptance criteria
- [ ] AC1 [R1] — Fixture sessions for each of the four harnesses are collected into the normalized form with correct author, order, cwd and repo identity.
- [ ] AC2 [R2] — Running `ck collect` twice uploads each fixture once; appending two turns to a fixture and rerunning uploads exactly those two.
- [ ] AC3 [R2] — With the server stopped, `ck collect` exits `2`; after restart, the next run delivers every session once.
- [ ] AC4a [R3a] — With include root set to a fixture folder: a session in a repo under it is collected, a session in a worktree of that repo outside the folder is collected, and a session in an unrelated folder is not.
- [ ] AC4 [R3] — A fixture with `<private>` text, an excluded repo and a fake API key: the private text and the excluded session never reach the server, and the key arrives only as a marker.
- [ ] AC5 [R4] — A fixture session whose cwd is inside ck's job directory is not collected.
- [ ] AC6 [R5] — After `ck setup`, an older fixture is not collected by the timer run; `--history --dry-run` lists it and uploads nothing; `--history` collects it.
- [ ] AC7 [R6] — `ck setup` run twice leaves one marked block in each instruction file and the rest of each file byte-identical.
- [ ] AC8 [R7] — `ck status` shows per-harness session counts and the last and next collection run.

## Out of scope
- Summaries and findings (`extraction-worker`); server-side schedules (`consolidation`).
- Harness hooks; Windows or macOS session paths.

## Assumptions
- Needs `core-server` (store, auth, repo identity, `ck status`) — `.works/persistent-memory/roadmap.md` row 1.

## Questions
- Q1 [RESOLVED] — Which sessions count as your work? — Decision: exclude-list default for the product; optional include roots; the owner's setup uses include root `~/code`, matching worktrees by repo identity (user answer: "all the sessions when I'm working on all the work repo on ~/code").
