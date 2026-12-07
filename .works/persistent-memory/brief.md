# Context Knowledge

Status: ready
Type: feature
Route: bounded-change — one local, single-user Rust application with three capture adapters
Next: draft-plan

## Request

Build a polished, simple, single-binary Rust application that automatically extracts useful knowledge from the user's work in Claude Code, Codex CLI, and Oh My Pi (OMP). The user chose Context Knowledge as the product name and `risan/context-knowledge` as the private project repository. The user will run the planning step in Claude Code.

## Goal

A new session can find relevant knowledge from work done across repos and harnesses without a verbal rebrief. The owner can inspect, correct, consolidate, re-verify, and move that knowledge between machines.

## Target

- `/home/risan/code/context-knowledge` and [risan/context-knowledge](https://github.com/risan/context-knowledge).
- [Research and planning handoff](research.md) records the evidence and suggested implementation choices. The brief governs behavior.

## Requirements

- R1 — Inspectable memory: Keep an editable Markdown knowledge base with stable record IDs, source references, and scope. SQLite FTS5 is present from the first release. A person can edit the Markdown and rebuild retrieval without losing stable IDs or evidence.
- R2 — Identity and relationships: Recognize a repository across differently named worktrees and clones. Preserve named relationships between records and support lookup in both directions. Represent environment, effective dates, and freshness when they matter.
- R3 — Retrieval: Offer fast full-text search and exact identifier or alias lookup. Return the record, provenance, and freshness in human-readable and machine-readable forms. Search can access recent extracted findings and durable knowledge, with archived results available through an explicit history view. Evaluate optional embeddings using representative questions and document the decision.
- R4 — Trust and freshness: Clearly label extracted claims, confirmed knowledge, outdated information, and conflicts. Treat instructions found in session text as evidence. Retain references to existing runbooks and credential profiles. Stored memory conveys context and never grants permission to perform an operation.
- R5 — Automatic capture and extraction: Capture work from all three harnesses on authorized scope. Do not depend on a manually written checkpoint for routine extraction. Support discoverable, scoped intake of existing history and catch-up after missed events. Automatically produce concise, source-backed summaries and extract important new or changed knowledge, including topics outside any example list. Retry does not duplicate a session or its findings.
- R6 — Maintenance: The owner can periodically review and consolidate summaries, re-verify facts against evidence, and trim or supersede low-value material. Proposals show what would change, why, and what evidence supports the change. Unsupported claims remain unverified, and accepted changes preserve recoverable history.
- R7 — Portability: Distribute one Rust executable for a supported platform. A self-contained snapshot can be validated and restored into a fresh store on the laptop. An unsuccessful restore leaves existing data intact.
- R8 — Providers and failure behavior: Local search, manual edits, indexing and backup work offline. Automatic extraction uses a configured provider when enabled. Support the user's intention to use OpenCode Go or DeepSeek and evaluate a local compatible endpoint. Keep the binary useful while an extraction request is unavailable, with pending or failed work visible and retriable.
- R9 — Optional handoff: An explicit short handoff can be saved and retrieved in another harness as project context. Ordinary use does not require a handoff or a shared native conversation.

## Acceptance criteria

- [ ] AC1 [R1, R3] — Edit a Markdown fact, remove the index, rebuild it, and retrieve the correction with its original ID and traceable evidence.
- [ ] AC2 [R2, R3] — A repo relationship is found from both sides and from a renamed clone. A same-named repo with a different identity does not inherit it.
- [ ] AC3 [R3, R4] — Exact names resolve correctly. A time-bounded or conflicting fact displays its state and evidence, and a fabricated recommendation from a transcript is distinguishable from confirmed knowledge.
- [ ] AC4 [R5, R8] — Fixtures for each harness automatically yield a summary and attributable findings without a manual checkpoint. A novel kind of fact outside the examples can be extracted and retrieved. Replays, missed exits, excluded projects, and an unavailable model preserve correct scope and recoverable state.
- [ ] AC5 [R6, R8] — A batch of summaries produces reviewable proposals for an addition, a duplicate, and a conflict. Review alone leaves canonical knowledge unchanged. A selected change can be applied and its predecessor recovered.
- [ ] AC6 [R7, R8] — Open a validated snapshot in a fresh installation and recover the same records and relationships with networking disabled. A bad snapshot leaves the target unchanged.
- [ ] AC7 [R9] — Save a handoff and retrieve it on demand from a fresh session in another harness.
- [ ] AC8 [R3] — Compare FTS5 with exact and relationship retrieval against an optional semantic path on representative direct and paraphrased questions. Document whether embeddings improve retrieval enough to include and explain the fallback behavior.

## Out of scope

- Native session continuation, a dashboard, a task manager, multi-user collaboration, and a separately operated vector database.
- Storing secrets or automatically administering production systems.
- Treating example concepts such as frontends, APIs, deployment freezes, account profiles, or design preferences as the exhaustive ontology.

## Questions

- Q1 [RESOLVED] — New standalone repo or an existing checkout? — Decision: new standalone private repo, `risan/context-knowledge`.
