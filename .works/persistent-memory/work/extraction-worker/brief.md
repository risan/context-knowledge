# LLM job queue and extraction

Status: ready
Type: feature
Route: bounded-change — one job queue, one worker command, two provider kinds and the extraction job
Next: draft-plan
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Extraction slice of Context Knowledge (`.works/persistent-memory/brief.md`): "make summary for each of these sessions" and extract new or changed knowledge accurately and efficiently, through DeepSeek or OpenCode Go API keys or locally installed Claude Code or Codex.

## Goal
Each collected session becomes a short summary and a set of source-backed findings that merge correctly into existing knowledge, using whichever provider is configured.

## Target
- `/home/risan/code/context-knowledge` — the `ck` crate; consumes sessions stored by `session-collect`.

## Requirements
- R1 — Job queue: the server holds LLM jobs (type, input reference, state `pending | running | done | failed`, attempts, last error). `ck worker` claims jobs, runs them, and reports results. A crashed or timed-out worker's job returns to `pending`. Other children add job types (correction, consolidation, repo check).
- R2 — Providers: a worker runs a job through an OpenAI-compatible HTTP provider (DeepSeek, OpenCode Go) or through a locally installed `claude` or `codex` CLI in headless mode. `ck serve` runs a built-in worker for API-provider jobs with keys from the server's config; `ck worker` on a client runs CLI-provider jobs (and API jobs, with keys in that client's config). Keys are never stored in the knowledge store. Each job type has a configured provider; a setup with only one provider kind runs every job type.
- R3 — Isolation: a worker gives the model only the inputs ck prepares, treats session and record text as data, and runs CLI providers with no file-writing or command tools, inside ck's job directory (excluded from collection by `session-collect` R4).
- R4 — Extraction job: for one session (or its newly appended turns), produce a summary and findings. Each finding states one fact, so a record's status applies to all of it. Each finding has a kind (free text; common kinds: decision, gotcha, fact, preference, procedure, relationship), title, body, aliases, scope, optional validity window, optional links, and quoted source lines with their author and turn timestamp. Extraction keeps only knowledge that would be costly to rediscover; sessions with no such knowledge produce a summary and zero findings. Whether a session yields findings depends on its content, never on its length; a short session with one decision yields that finding.
- R5 — Quote check: a finding whose quoted lines do not appear in the session's turns is rejected and counted.
- R6 — Trust at extraction: a finding backed by a user-authored quote that states the fact is `confirmed`; otherwise `unverified`. An assistant's statement alone is never `confirmed`.
- R7 — Merge: each accepted finding is compared with the most similar existing records in its scope. Same fact → adds its source as evidence to the existing record. Changed fact → supersedes the record only if its quoted turns are newer than the record's latest evidence (by turn timestamp; an unknown timestamp counts as unclear order) and its trust is at least the record's; the old record gets a closed validity window and stays in history. Otherwise (older source, lower trust, or unclear order) → the record is marked `conflict` showing both sides. No match → new record.
- R8 — Updates: findings from appended turns go through the same merge; the session summary is updated, not duplicated.
- R9 — Failure: invalid model output, timeouts and provider errors mark the job `failed` with the error; `ck status` lists pending and failed jobs; `ck jobs retry <id>` and automatic retry with backoff re-queue them. Nothing is half-written.
- R10 — Retention: the server deletes each uploaded turn 30 days after the extraction that processed it; later appended turns do not extend older turns' retention. Summaries, findings and their quoted lines remain.

## Edge cases and failures
- Session longer than the provider's context → processed in ordered parts; one summary results.
- Provider returns findings for another repo → scope is set from the session's repo identity, never from model text.
- Two workers claim the same job → only one result is applied.
- A record changed between job start and result → the result is recomputed against the current version or the record marked `conflict` (`core-server` R3).

## Must not change
- `core-server` record, version and auth contracts; `session-collect` session format — `.works/persistent-memory/work/core-server/brief.md`, `.works/persistent-memory/work/session-collect/brief.md`.

## Acceptance criteria
- [ ] AC1 [R4] — Each of the four harness fixtures yields one summary and findings that cite their quoted lines; a fixture containing a fact of a kind not in any example list yields a finding for it, retrievable with `ck search`.
- [ ] AC1a [R4] — A short fixture session containing one user decision yields that finding.
- [ ] AC2 [R5] — A recorded model response with a fabricated quote: that finding is rejected; the others are kept.
- [ ] AC3 [R6] — A user-stated preference becomes `confirmed`; an assistant's recommendation in the same session stays `unverified`.
- [ ] AC4 [R7] — Against a seeded store: a repeated fact adds evidence (no new record); a newer changed fact supersedes with a closed window; an unverified finding contradicting a confirmed record produces `conflict`; a finding from an older session never supersedes.
- [ ] AC5 [R8] — Appending turns to a collected session and re-running produces one updated summary and no duplicate findings.
- [ ] AC6 [R2, R3] — The same extraction job runs through a fake OpenAI-compatible endpoint by the server's built-in worker with no client worker running, and through a stub `claude`/`codex` CLI by a client `ck worker`; the CLI is invoked from ck's job directory with no write or command tools.
- [ ] AC7 [R9] — Provider down: the job is `failed` in `ck status`, no records change; `ck jobs retry` then succeeds.
- [ ] AC8 [R10] — Turns extracted 31 days ago are deleted even though newer turns of the same session were extracted yesterday; the newer turns remain; findings keep their quotes.

## Out of scope
- Vector similarity (`hybrid-search`); this child's merge uses keyword similarity, and `hybrid-search` upgrades it.
- Correction jobs (`web-view`), consolidation and repo checks (`consolidation`).
- Choosing the default models; the plan names a default per provider.

## Assumptions
- Needs `core-server` and `session-collect` — `.works/persistent-memory/roadmap.md` rows 1–2.
- Live provider calls are not part of automated tests; tests use recorded responses and stub CLIs. One manual smoke run per provider is reported in the build report.
