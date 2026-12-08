# Context Knowledge

Status: ready
Type: feature
Route: initiative — rerouted from bounded-change: a server, four collectors, LLM extraction, hybrid search, a web view, consolidation and export are separate workstreams that cannot be listed as one plan
Next: decompose
Scout: scout-context-knowledge.md

## Request
"Researching a way to create some kind of persistent agent memory and knowledgebase, so I don't need to explain everything again when I'm switching between harness or switching from PC to laptop."

Decisions from the design discussion (2026-12-07):
- "Built this from scratch, something we truly have control over … we also probably don't need all the features."
- "I hate the idea to auto-inject memory each time to a new session. This tool is only the last resource … it still needs to rely on the built-in memory first. I think CLI is a better fit."
- "I'm lean toward a dedicated server … Rust … efficient and works well with agent."
- "Agents first." Reading the knowledge base is a nice-to-have for a human learning or re-validating.
- Extraction through OpenCode Go or DeepSeek API keys, and through locally installed Claude Code or Codex CLI.
- "I want the search to be accurate and relevant."
- Browsing allows marking lines inaccurate, and an LLM updates the knowledge base.
- Commands to collect Claude Code, Codex CLI, OMP and OpenCode sessions with a summary per session; a periodic consolidation that validates, removes unneeded or contradictory material after automated verification; a periodic Markdown dump pushed to a repo; and a way to turn the Markdown back into the database.
- No offline fallback: "I'll set this up on my local PC or homelab anyway. This way the user also knows when their setup is down."
- "Latest Rust version, fast and memory efficient; extraction and knowledge collection accurate and efficient."

## Goal
An agent in any of the four harnesses, on any of the user's machines, can pull accurate, source-backed context from past work with one CLI call when its built-in memory is not enough. Knowledge is collected and kept clean automatically, and the owner can read and correct it.

## Acceptance criteria
- [ ] AC1 — Editing a record (`ck edit` or the web view) creates a new version with the same ID and its sources intact; the previous version can be restored. A change made through the owner's web login counts as owner action; a claim changed from a `ck` client is unverified until it meets AC3. A change prepared against an older version (an edit or an LLM job) is never applied over a newer one: it is recomputed against the current version or reported as a conflict.
- [ ] AC2 — A repo relationship is found from both sides and from a renamed clone. A same-named repo with a different git remote does not inherit it.
- [ ] AC3 — An exact ID, name or alias resolves to its record. A time-bounded fact shows its validity window, a conflicting fact shows its state and both sides' evidence, and an unverified agent guess is visibly distinct from confirmed knowledge. A record becomes confirmed only by an owner action (`ck confirm`, the web view), a statement the user wrote in a session, or a check against the repo it describes at its default branch as last fetched from the remote (content seen only on another branch or in uncommitted changes does not confirm); an assistant's statement alone stays unverified.
- [ ] AC4 — For fixture sessions from each of Claude Code, Codex CLI, OMP and OpenCode, `ck collect` produces a session summary and attributable findings with no hook and no manual checkpoint. A kind of fact outside any example list is extracted and retrievable. A rerun creates no duplicate session or finding. Turns appended to a session after an earlier run are collected exactly once on a later run and update that session's summary and findings. Sessions from excluded repos and text inside `<private>` tags never reach the server or a provider, and secret-shaped values are removed before upload.
- [ ] AC5 — `ck consolidate` on a batch of summaries adds a durable record, merges a duplicate, resolves or flags a conflict, and archives a low-value record. Its run report lists each change with its reason and evidence. Every change can be reverted. A claim without supporting evidence (per AC3) is never raised to confirmed.
- [ ] AC6 — `ck export` writes every record as Markdown and pushes it to a configured Git repo. `ck import` of that export into an empty server recovers the same IDs, statuses, sources, links, validity windows, archived records and version history, with networking disabled. Invalid input leaves the target store unchanged.
- [ ] AC8 — `ck eval` runs a fixed question set (exact IDs, relationships, direct and paraphrased wording, time-scoped facts, superseded facts, a topic absent from the examples) and reports hit@5 for keyword-only and hybrid search, per question type. Stale and wrong-scope hits count as failures. Passing requires: every exact-ID and alias question correct at rank 1; hybrid hit@5 of at least 0.85 overall and on paraphrased questions; hybrid no worse than keyword-only on any question type. With embeddings unavailable, search still answers through keywords.
- [ ] AC9 — `ck search` returns a compact ranked list (default top 5, one line per result with ID, status, scope, title, snippet); `ck get <id>` returns the full record; `ck related <id>` follows links both ways; each offers `--json`. Scope comes from the current directory's git remote, and results for that repo rank first.
- [ ] AC10 — When the server is unreachable, every `ck` client command exits with code `2` and a message naming the server; there is no silent fallback. Found results exit `0`, no results `1`. `ck collect` loses nothing while the server is down and delivers on its next run.
- [ ] AC11 — A new finding that matches an existing record adds evidence instead of a duplicate. One that changes a fact supersedes it only when its source is newer than the record's latest evidence and its trust is at least the record's (an unverified finding never retires confirmed knowledge; that case is a conflict): the old record gets a closed validity window and stays in history. A finding from an older source (for example from a history import) never supersedes newer knowledge, and a disagreement whose order is unclear is flagged as a conflict.
- [ ] AC12 — A finding whose quoted evidence does not appear in its source transcript is rejected.
- [ ] AC13 — In the web view, the owner selects lines of a record, marks them inaccurate with a note, and an LLM job writes a corrected new version; the view shows the difference and the previous version can be restored. `ck flag <id> --note` takes the same path for agents. Claims changed by a correction are unverified until they meet AC3 on their own; the owner's note counts as owner evidence only for what it states.
- [ ] AC14 — Every LLM job (extraction, consolidation, line correction) runs with an OpenAI-compatible API provider (DeepSeek, OpenCode Go) configured on the server, and with locally installed Claude Code or Codex CLI on a client worker; a configuration with only one of the two kinds supports all jobs. Checks against a repo's current state run on a client worker that has that repo. Workers treat session and record text as data, never as instructions: an LLM job gets only the inputs ck gives it, cannot change files or run commands, and repo checks only read. Sessions started by any `ck` job (extraction, consolidation, correction, checks), including their child sessions, are never collected. A failed or unavailable provider leaves the job visible in `ck status` and retriable.
- [ ] AC15 — Each retrieval is counted per record, and searches with no result are logged; both are visible in `ck status` and used by `ck consolidate`.
- [ ] AC16 — `ck setup` adds one marked instruction block ("use `ck` only when you lack context") to the Claude Code, Codex, OMP and OpenCode instruction files; a rerun changes nothing, and other content in those files is untouched.
- [ ] AC17 — One Rust executable (stable 1.100, edition 2024) serves as server, CLI and worker, built for Linux x86_64. [Q2]
- [ ] AC18 — On the owner's server host, with a 50k-record store (bodies up to 2 KB), the embedding model loaded and one extraction job running: 200 sequential `ck search` calls drawn from the `ck eval` question set have p95 under 100 ms over the LAN, and the server stays under 300 MB resident. [Q3]
- [ ] AC19 — The server deletes an uploaded transcript 30 days after its extraction; the findings keep their quoted evidence lines. [Q4]
- [ ] AC20 — `ck` client commands authenticate with a per-device token, and the web view and every endpoint behind it require the owner's login; unauthenticated requests read and change nothing. The server is not reachable from the public internet by default.
- [ ] AC21 — After `ck setup`, collection runs on each client every 15 minutes, and consolidation and export run on the server on a configured schedule, with no manual command. `ck status` shows each schedule's last run, result and next run.
- [ ] AC22 — Scheduled collection covers only sessions that started after `ck setup`. Older history is collected only by `ck collect --history`; with `--dry-run` it lists the harnesses, repos and session counts it would process, and uploads and extracts nothing.

## Out of scope
- Injecting memory into sessions automatically; an MCP server (a later addition if a harness cannot run shell commands).
- An offline fallback copy on clients.
- Team or multi-user sharing, session replay, a "how I work" profile (the harness instruction files already cover it), and a handoff feature (a normal record covers it).
- Native session continuation, a dashboard beyond the browse-and-correct web view, a task manager, and a separately operated vector database.
- Storing secrets, and administering production systems.
- Treating example topics (frontends, APIs, deployment freezes, account profiles, design preferences) as a fixed list of kinds.

## Questions
- Q1 [RESOLVED] — New standalone repo or an existing checkout? — Decision: new standalone private repo, `risan/context-knowledge` (user answer).
- Q2 [RESOLVED] — Which platforms must the binary support? — Decision: Linux x86_64 only; the laptop runs Linux or WSL (user answer).
- Q3 [RESOLVED] — Speed and memory targets? — Decision: `ck search` p95 under 100 ms at 50k records; server under 300 MB resident including the embedding model (user answer).
- Q4 [RESOLVED] — Transcript retention? — Decision: delete 30 days after extraction; keep quoted evidence lines (user answer).
- Q5 [RESOLVED] — Build on an existing tool or from scratch? — Decision: from scratch, with a reduced feature set (user answer).
- Q6 [RESOLVED] — How do agents get memory? — Decision: pull only, through a CLI, as a last resort after built-in memory; no auto-injection, no MCP server in v1 (user answer).
- Q7 [RESOLVED] — Where is the knowledge kept? — Decision: one dedicated server (the same binary, `ck serve`) on the owner's PC or homelab, reached over the LAN or Tailscale; SQLite is the store; Markdown is an export (user answer).
- Q8 [RESOLVED] — Do new findings wait for approval? — Decision: no; they are searchable at once, labeled unverified (user answer).
- Q9 [RESOLVED] — Import existing session history? — Decision: yes, with a dry run that shows the scope first (user answer).
- Q10 [RESOLVED] — Embeddings? — Decision: hybrid keyword and vector search in v1, with keyword-only fallback, judged by `ck eval` (user answer: "accurate and relevant").
- Q11 [RESOLVED] — Do consolidation and line corrections apply automatically? — Decision: yes, with every change versioned and reversible (user answer).
- Q12 [RESOLVED] — Offline fallback when the server is down? — Decision: none; clients fail clearly (user answer).
