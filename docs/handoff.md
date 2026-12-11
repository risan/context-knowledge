# Handoff for coding agents

What this repo is, why it is shaped this way, and what is left. It holds only
what the code cannot tell you. The code is the source of truth; `README.md` is
the user guide (commands, config keys, statuses); `docs/json.md` and
`docs/export.md` are the wire and file formats.

## What it is

`ck` (Context Knowledge) is a personal knowledge base for one owner who switches
between coding harnesses (Claude Code, Codex CLI, Oh My Pi, OpenCode, Antigravity
CLI) and machines. It reads past agent sessions, extracts durable knowledge with
an LLM, and lets an agent pull it with one CLI call when its own memory is not
enough.

Owner decisions that shape everything (2026-12-07, full list in
`.works/persistent-memory/brief.md`):

- **Pull, never push.** No auto-injection into sessions and no MCP server in
  v1. `ck` is the last resort after the harness's built-in memory.
- **Built from scratch**, small feature set, one Rust binary.
- **One dedicated server** on the owner's PC or homelab, reached over the LAN or
  Tailscale. SQLite is the store; Markdown is only an export. No offline
  fallback: clients fail loudly (exit 2) so the owner knows the server is down.
- **Agents first.** The web view is for the owner to read and correct.
- **New findings are searchable at once**, marked `unverified`. Consolidation
  and line corrections apply automatically, but every change is versioned and
  reversible.
- **Extraction is open-ended.** Example topics (accounts, deploy freezes, design
  taste) are examples, not a schema; `kind` is a free word.
- Out of scope: team sharing, session replay, a "how I work" profile, a
  handoff feature, task management, a hosted vector DB, storing secrets.

## Inspiration and research

`.works/persistent-memory/research.md` (2026-12-07) compares the existing tools
and records local fixture tests:

- **Akita ai-memory** (Rust, Markdown wiki, SQLite, local embeddings): source of
  the portable Markdown export idea and git-remote repo identity.
- **Claude-Mem** (TypeScript, SQLite canonical, model observer): source of
  "SQLite is canonical, Markdown is a projection" and of the lesson to show
  intake scope before scanning history (hence `ck collect --history --dry-run`
  and sessions-after-setup only).
- AgentMemory, Engram, Supermemory: single-binary FTS5 is practical; keyword
  search alone misses paraphrases, so embeddings were tested against real
  questions (`ck eval`).

## Architecture in one picture

```
client machines                          server (same binary: ck serve)
ck collect (timer, 15 min)  ─upload─▶    sessions + turns (SQLite)
  reads harness session files              │ job_tick: settled session → extraction job
  privacy filter, touched repos            ▼
                                         jobs queue ◀─claim/report─ built-in workers ([jobs] workers)
ck worker (optional, remote) ─claim──▶     │                         or remote `ck worker` (claude/codex/agy CLI)
                                           ▼
                            extract (per part) → judge vs existing records → decide → final_check → apply
                                           ▼
                                         records + versions (+ FTS5, + e5 vectors)
ck search/get/related  ──HTTP──▶         hybrid search (RRF of FTS5 and vectors)
browser  ──owner login──▶                web view: browse, edit, confirm, restore, mark lines inaccurate
schedules                                 consolidation (daily), Markdown export + git push (if configured)
```

- One binary is server, client CLI and worker. Providers: OpenAI-compatible APIs
  on the server (DeepSeek in use) or local Claude Code / Codex / Antigravity
  (`agy`) CLIs on a client worker. LLM jobs only get the inputs ck gives them;
  repo checks only read.
- Sessions started by ck's own jobs are never collected (job directory
  exclusion), or ck would extract its own extraction.

## Invariants that are easy to break

- **Quotes are evidence.** A finding is rejected unless each quote appears in the
  stored turn text (whitespace collapsed). Anything that shortens the prompt
  (tool output cutting) changes only what the model sees, never what quotes are
  checked against.
- **Trust.** A record becomes `confirmed` only by an owner action, the user
  stating it in a session (a user quote with `states_fact`), or a repo check at
  the default branch. An assistant's statement alone stays `unverified`. An
  unverified finding never supersedes confirmed knowledge; that is a conflict.
- **Order.** Among in-progress extraction jobs, `(order_at, id)` gates judging
  and applying, so a later session is judged against an earlier one's records.
  A failed job releases later work. Extraction itself runs in parallel; judging
  is serial. This is the throughput limit (see below).
- **Judge candidates are a set.** A judge answer stays valid while the set of
  `(record id, version)` it was made against is unchanged; their rank order is
  not compared (it moves with index statistics). Sets are stored sorted by id,
  but progress saved earlier holds rank order, so compare with `same_members`.
  The full candidate scan (`final_check`) runs once, when every finding is
  decided. Every path that decides and applies a finding (the claim, the
  `submit_result` tail, the claim's empty-turns branch, `submit_judge`) waits
  through `must_wait` while an earlier session's job is in progress or the
  vector index is behind: the engine is still loading or indexing, a batch is
  being applied, or a record changed in the last two minutes is still queued.
  A model that is off, missing or failed never holds the queue, and neither does
  a build that has not finished within 30 minutes (`EMBED_BUILD_GRACE`): a
  stalled index build costs accuracy, never liveness. Without this gate, a
  finding judged against a partial index is filed `new` and becomes a duplicate.
- **An assistant message is complete, not merely superseded.** OpenCode keeps
  adding parts to an earlier assistant message after a later message exists, so
  the reader ends a message only on `time.completed`, an `error`, or one hour
  without a change to it or its parts (`ABANDONED_AFTER`). Ending it earlier
  loses the rest of that message for good: the cursor never goes back.
- **Link types are stored trimmed.** The store normalizes them on every write
  (`normalize_state`) and the import normalizes again, so one relation has one
  spelling and the conflict checks that compare the type string hold.
- **Repo identity** is the normalized git remote; every trailing `.git` is
  stripped. A renamed clone keeps its records; a same-named repo with another
  remote does not.
- **Collect rules key.** Touched-repo counts are cached per session under a key
  (exclusion fingerprint + `touched-detection` version). Change the detection
  logic → bump the version, or old sessions are never re-counted.
- **Turn retention.** Turns are deleted 30 days after their extraction is done.
  Turns of skipped or never-finished jobs are kept.
- **Secrets.** `~/.config/ck/server.toml` holds provider credentials; the owner
  password hash lives in the database. Never print either. `[jobs]` uses
  `deny_unknown_fields`: a new key breaks an older binary.
- **CLI steps get no tools and no instructions.** Each CLI's default setup
  brings the owner's global rules (which hold ck's own setup block) and its
  tools, so every CLI kind is started to refuse both: claude by flags, codex by
  a separate `CODEX_HOME`, agy by the `ck-step` agent written into the step
  directory (agy's default agent costs ~15k input tokens of rules and tool
  schemas, the `ck-step` agent ~600) plus deny-all `--settings`.
- **Out of credit from CLI text.** A usage-limit error returns the job to
  `pending` without a failure and pauses the provider, so a false match retries
  the job forever. Match only the CLI's own error: claude's error result,
  codex's last stderr line (codex echoes the prompt to stderr first), agy's
  result `error`. Never the answer or anything that can hold the prompt.

## The owner's live setup (2026-12-10)

- Runs on the owner's WSL: `ck-serve.service` (user unit) on 127.0.0.1:7878,
  `ck-collect.timer` every 15 min, binary `~/.local/bin/ck`, DB
  `~/.local/share/ck/ck.db`, embedding model multilingual-e5-small (int8 ONNX).
  Upgrade: follow README's **Upgrading** section (back up the stopped DB with
  its WAL/SHM files first; older binaries refuse a migrated DB).
- Live override `[jobs] workers = 16` (default 4). Defaults since PR #19:
  sub-agent sessions skipped, tool results cut to the first/last 2,000 chars.
- Provider: DeepSeek `deepseek-flash`. The balance belongs to Sasi, not the
  owner; HTTP 402 pauses the provider server-wide.
- First full main-session run (2026-12-09/10, from `ck status` token counts and
  DeepSeek's price page): ~595 jobs, records 1,998 → ~11,100, about $28–35.
  ~0.17 input tokens per session char after cutting; output (likely the model's
  reasoning) is ~60% of the cost.

## Known limits and open items

- **Judge is serial.** Sessions with 100–275 findings take 10–20 minutes each and
  hold up every later job. Throughput ~25–45 sessions/hour regardless of workers.
  A temporary 3,000-record micro-benchmark with 275 findings took 46.7 s in claim
  and 94.0 s in submit across 14 claim+submit cycles before the batch-lazy
  candidate work, and 3.2 s and 6.6 s after it (dev build, keyword-only;
  measured 2026-12-10, benchmark not committed). How much of a live 10–20-minute
  session that store-side share was is not measured; model latency per step is
  still there.
- **Output tokens dominate cost.** `[jobs] judge` routes the judge step to its
  own provider and `[providers.<name>] extra_body` sets provider-specific
  request fields (for example a thinking switch), so a cheaper or non-thinking
  judge can be configured; neither has been tried on live data.
- **Invalid model JSON.** An extraction step with malformed JSON fails (seen on
  2 of ~600 jobs); automatic retries wait 1/4/16/64/256 minutes, then a manual
  `ck jobs retry` is needed. DeepSeek JSON mode is already on; answers are read
  up to the first complete JSON object, so trailing text no longer fails a step.
  Consolidation retries a malformed answer twice at once, and a
  failed run resumes at the next scheduled slot; one run saw 271 invalid answers
  and left 2 sweeps unfinished.
- **Consolidation failure.** DeepSeek drops a long review call every few runs
  (`io: Peer disconnected`, `timeout: global`; 3 of 24 runs on 2026-12-11). A run
  that dies on one used to wait a full day for the next slot, and the ordinary
  backoff (60 s, 4×, 16 min) stalled the backlog. Such a failure now retries
  after 30 s up to 60 times without using the ordinary failure budget; any other
  failure (a bad answer, a refused key) still waits for the schedule. The batch
  cannot be shrunk below `MIN_BATCH_ITEMS` (20) through `max_input_chars`.
- **Consolidation throughput.** A run reviews at most ~400 records
  (`MAX_RUN_RECORDS`); a run that leaves inputs queues the next run when it
  applies (same trigger), and a run that bound nothing never chains. Before
  this, the daily schedule alone needed weeks for an 11k-record extraction.
  2026-12-11 the backlog ran on Claude Sonnet with 600 000-char batches
  (60 records per call, ~45–60 records/minute).
- **Search quality:** `ck eval` v2 paraphrased hit@5 0.87 (gate 0.85), held-out
  0.78, cross-language 0.75. `RRF_K` 20 came from the v1 work; `VECTOR_WEIGHT` 3
  was chosen on v2 TUNE only. These are retrieval scores on a fixed synthetic
  question set; extraction quality on real sessions is unmeasured.
- **Scope:** records stored before PR #20 may be filed `global` when they belong
  to a repo the session read through a Codex script; many JB 2027-switch records
  are `global` but project-specific: they span several repositories, so they
  stay `global`. `ck rescope` moves only records whose title names one of their
  sessions' repositories (2026-12-11: 266 of 4,777 moved; DB backup
  `~/.local/share/ck/ck.db.pre-rescope`). A session-level rule ("all sessions
  sat in repo X") is wrong: `global` there was usually the model's own choice.
- **Repo checks run** since 2026-12-11: `[checks] repos` in the client config
  lists 42 checkouts (the limit is 64, raised from 16 that day), and
  `ck-worker.service` (`ck worker --follow`) gathers. The first 250 checks:
  45 supported, 57 contradicted, 148 unknown.
- **Skipped sub-agent sessions** keep their turns forever (~239M chars).
- Never done on real hardware: `ck search` p95 over the LAN on the server host
  (AC18), the owner's browser check over Tailscale, smoke runs with
  `opencode-go` and the `codex` CLI provider. The `agy` provider was smoke-run
  through `run_step` on 2026-12-11 (a small and a 215 KB prompt) but has not
  run live jobs.
- Small known issues: the shell lexer reads paths in heredoc patch bodies;
  `tests/providers.rs descendant_holding_stdin_is_stopped_after_the_answer` is
  flaky under load.

## Ideas not built

- A short, owner-reviewed list of standing preferences (from records backed by
  the owner's own words) for agents to load at session start. Owner asked for it
  on 2026-12-10 (this decision and the rejected ranking idea below come from
  that day's session, not from a work folder); a draft exists. It must never be written into the owner's
  existing `CLAUDE.md` or `AGENTS.md`; the owner chooses where it lives.
- An MCP server, only if a harness cannot run shell commands.
- Ranking user-stated records higher was considered and rejected: the owner can
  be wrong and the agent may correct them, so the speaker is not a truth signal.
- Local LLM pre-summaries were rejected: no GPU on the server, and summaries
  break verbatim quote checks.

## How work is done here

- Every change has a work folder `.works/<name>/`: `brief.md` (the contract,
  with requirement and criterion IDs), `build-report.md`, `check-report.md`, and
  for a bounded change a reviewed `plan.md` (a quick change builds from the
  brief alone). The `persistent-memory` folder holds the original
  initiative: research, brief, roadmap and eight child folders under `work/`.
  Read the folder of the feature you touch before changing it.
- Flow: brief → Codex `sol` review → plan → `sol` review → build test-first in a
  worktree → check (suite + `sol` gate) → PR → squash merge. Follow the owner's
  current merge rules (their global agent instructions), including the cases
  that need the owner's approval first.
- Tests: see README's **Tests** section. The machine is shared: never more than
  2 test threads; test servers never on port 7878; read the live DB only with
  `sqlite3 -readonly`.
- Never time anything under `strace -f` (it inflated p95 from 45 ms to 254 ms).
