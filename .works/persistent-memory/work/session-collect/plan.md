# Session collection — plan

Status: ready
Contract: brief.md
Scout: .works/persistent-memory/scout-context-knowledge.md, .works/persistent-memory/work/session-collect/scout-context-knowledge.md
Review: converged — 9 rounds (Codex `sol`, high). Round 9: "Verdict: Safe to implement".

## Approach
Add collection to the existing `ck` crate. Branch `feat/session-collect` from `main` @ `8fe0d0e`: `core-server` is merged there, so this is not stacked. Server side, migration 2 adds `sessions`, `session_turns` and `collect_runs`; three routes under `/api/v1` accept turn uploads, list pending sessions and take run reports; `ck status` gains a `collection` section. Client side, `ck collect` runs four readers, one per harness store. They produce one normalized form, and scope rules decide which sessions count. A privacy filter cleans every turn before it leaves the machine. The upload is exactly-once: turns are numbered per session, the server keeps a per-session `turn_count`, and the client moves its local position only from the server's answer. `ck setup` registers the server and token, stores the setup time, adds a marked block to the four instruction files and installs a systemd user timer. Build order: bottom-up, the same way core-server did it. First the server store and routes, so later Steps can upload. Then the privacy filter, local state, the readers, the scope rules, the collect command, setup, and docs. Integration tests drive the real binary against a real `ck serve` on `127.0.0.1:0`. They use fixture session stores written under a temp HOME outside `/tmp`, which collection excludes by default.

Seams for later children: `sessions.extracted_turns` with `Store::list_sessions`/`Store::session_turns` is what `extraction-worker` reads and advances. `turn_count` is a stored counter, so that child's 30-day retention can delete `session_turns` rows without reopening turn numbers. `config::LocalPaths::job_dir` is the directory `extraction-worker` must run every job in (R4). `CollectRunReport` only gains fields.

The implementer is a DeepSeek worker. Everything a Step needs is in Contracts C1–C12 and the Step itself. One commit per Step.

## Decisions
- D1 — The collector lives in the library as `src/collect/`: one file per harness reader plus a shared JSONL line reader, scope, privacy, local state and the run loop. CLI glue goes in `src/cli/collect_commands.rs`; `ck setup` logic goes in `src/setup.rs`. A `match` on `Harness` dispatches to the four readers. Rejected: a `Reader` trait with four impls (no generic caller needs it).
- D2 — Exactly-once (R2). On the client, turns are numbered `0..` per session in source order, after privacy filtering and chunking (D12). Numbering is deterministic: reading the same source from the same checkpoint gives the same turns with the same numbers. An upload carries `first_turn`. In one transaction the server stores only turns with seq ≥ its `turn_count` and answers with the new `turn_count`. The client saves its position only from that answer. So a lost answer means a resend that stores nothing twice. A gap (`first_turn > turn_count`, e.g. a restored server) makes the client re-read the source from the start and send from the server's count. `turn_count` is a column, never `COUNT(*)`, so deleting turns for retention keeps numbering stable. Rejected: per-turn content hashes (more storage, and order is unclear), and a server-side cursor per device.
- D3 — Local state is a SQLite file, `<state dir>/collect.db`, with its own migration list. It runs through the migration runner extracted from `Store` (its second caller). Each acknowledged batch is one small transaction. A header cache means the ~4 000 session file heads are not re-read every 15 minutes (a Codex first line is tens of KB). Rejected: a JSON state file rewritten after every acknowledgement (megabytes times thousands of writes on a `--history` run).
- D4 — Incremental reads (edge "file still being written"):
  - A file position is the byte offset after the last complete line consumed. Only `\n`-terminated lines are parsed; a trailing partial line waits for the next run.
  - A saved position is a checkpoint at a source-record boundary: `{offset, turns, carry}`, where `turns` is the number of turns that all records before `offset` produced, and `carry` is the open `<private>` state at that point (D12). Batches may cut through a record (D13). The checkpoint only moves past a record once every turn of that record is acknowledged. So an interrupted record is read again from its start and sent with the same numbers, and the server drops the ones it already has.
  - A file shorter than its saved offset is re-read from 0 with the turn numbers starting at 0 and no carry, as if it were new. The server keeps the seqs it has and stores only the ones past its `turn_count`.
  - The OpenCode position is the last consumed `session_message.seq`. An assistant message counts as complete when `data.time.completed` or `data.error` is set, or when a later message exists. Before that, reading stops.
- D5 — OpenCode is opened with `SQLITE_OPEN_READ_ONLY`, never `immutable` (immutable would miss uncheckpointed writes). Busy timeout is 2 s, with one short read transaction per session. Rows are copied to memory, and the transaction ends before any upload. A WAL reader neither blocks OpenCode's writer nor waits for it (scout probe). Only `session_v2`, `session_message` and `session_part` are read; the legacy `session` rows also exist in `session_v2` (scout).
- D6 — Authors (AC1 "correct author"; the parent brief's AC3 trust rule):
  - Only text a person typed is `user`.
  - Text a harness injects never becomes `user`. Claude `isMeta`/`isCompactSummary` lines are skipped. Claude user strings wrapped in output tags become `tool` (C5). Codex `developer` messages and injected AGENTS.md or environment messages are skipped. OMP `attribution: "agent"` becomes `assistant`. OpenCode `synthetic` and `system` messages are skipped.
  - In a child (subagent) session, every `user` turn becomes `assistant`, because the parent agent wrote it.
  - Tool calls (`<name> <input>`) and tool results are `tool`.
  - Thinking and reasoning are dropped: often encrypted or empty, and a statement by neither side.
  - Rejected: keeping harness roles verbatim (a subagent prompt would then count as user evidence).
- D7 — Child sessions are separate sessions with `parent` set. They are Claude subagent files, OMP child files, Codex sessions with `parent_thread_id`, and OpenCode sessions with `parent_id`. They follow their root session's scope decision, plus the exclusions of their own cwd and of every ancestor's cwd. A Claude child's native ID is `<sessionId>/<file stem>`, because its lines repeat the parent's `sessionId`.
  - Ancestry fails closed (R4 says "never"). The parent map holds every session header discovery read, including unknown-format sessions whose header was readable. The walk to the root stops only at a session that is not a child (`child: false`) and has no parent, and detects cycles with a visited set; it has no depth limit.
  - A header known to be a child but without a parent ID (a Codex `source.subagent` session with no `parent_thread_id`, or an OMP child file whose root file has no readable header yet) cannot be traced, so it is unresolved too, wherever it appears in the chain.
  - A child whose parent (or any ancestor) is not in the map, or whose chain has a cycle, is skipped this run and counted as `unresolved_parent`. Nothing is saved for it, so a later run decides again once the parent appears.
- D8 — Unknown future format (edge). Each reader has a named constant for the newest version it knows: Claude CLI major 2, Codex CLI major 0, OMP session format 3, OpenCode major 2. A session above it is skipped and listed in the run report. So is a file that must have a recognizable header and does not: a Codex first line that is not `session_meta`, or an OMP root file with no `session` record in its first 5 records. Missing OpenCode tables or columns report the whole harness as unknown format. The version is checked on every record that carries one, not only the header: a Claude session resumed after an upgrade gets newer `version` values on later lines, and a Codex file can gain a later `session_meta`. The read stops before the first record above the known version; the records before it are collected, the session is reported as unknown format, and its checkpoint stays before that record, so a later ck with a raised constant continues there. OpenCode's `session_v2.version` is read fresh every run. Rejected: best-effort parsing of unknown versions (silent misattribution). Consequence: a harness major upgrade pauses that harness until the constant is raised, and `ck status` shows it (Risks).
- D9 — Scope order: own job directory, then excludes, then include roots, then time (C7). Configured `exclude` entries are added to the built-in `~/.cache`, `/tmp` and job directory: config can only tighten privacy. The job directory is always excluded (R4). Paths compare on whole path components. Every root (job directory, exclude and include paths) and every session cwd is compared in two forms: as written, and resolved. The resolved form canonicalizes the nearest ancestor that `fs::canonicalize` accepts and appends the remaining components, so a deleted directory reached through a symlink still resolves to where the symlink points (`/` always resolves). A match in any pair counts, so a symlinked job directory or excluded path is caught either way. Config entries must be absolute after `~` expansion and may not contain `.` or `..` components (config error, exit 2). Rejected: config that replaces the defaults (adding one repo would silently re-admit `/tmp` and `~/.cache`).
- D10 — Repo identity of a session is `repo::detect(cwd)` (core-server R4), cached per cwd per run.
  - When detection gives none, a Codex `git.repository_url` normalized by `repo::normalize_remote` is the fallback.
  - When the cwd no longer exists (a deleted worktree), detection runs at its nearest existing ancestor `a`, but only if `a` is strictly under an include root, and the identity counts only if that repo's top level (`git -C a rev-parse --show-toplevel`) is also under that include root. Git searches upward past the include root, so without the second check a dotfiles repo at `~` would claim the session.
  - Repos under include roots are found once per run, lazily (only when a session outside every include root needs the check), by a walk of each root with no depth limit. It does not follow symlinks (no cycles), does not enter `.git`, `node_modules`, `vendor` or `target` (dependency and build trees, whose nested clones are other people's repos), and keeps descending below a repo, so nested repos, worktrees and hidden directories are all found. It stops after `MAX_WALK_DIRS = 200_000` directories and records the run error `include-root walk stopped after 200000 directories`, so a cut is never silent; sessions it then leaves out are not saved and are decided again next run.
- D11 — Time scope (R5, AC6):
  - `ck setup` stores `setup_at` once; a rerun keeps it.
  - Without `--history`, a session not yet tracked is collected only if its root started at or after `setup_at`.
  - A tracked session continues regardless: one that has a local position, or whose root has one. So a session collected by `--history` keeps getting its appended turns and its new child sessions (R2).
  - `ck collect` without `--history`, on a machine where setup never ran, exits 2.
  - `--dry-run` contacts no server and saves no position; only the header cache may fill.
- D12 — The privacy filter runs on every turn before upload, in this order:
  1. Remove `<private>` blocks and private-key blocks. Nesting is counted and `<private>` tags match ASCII case-insensitively. A `-----BEGIN … PRIVATE KEY-----` line starts a key: it is replaced by `[redacted private-key]` and everything after it is dropped up to and including the matching `-----END … PRIVATE KEY-----`. The open depth carries across the turns of one source message: Claude lines sharing `message.id` (a user line is its own message, keyed by `uuid`), the blocks of one Codex, OMP or OpenCode message. Both states, the `<private>` depth and "inside a key", carry the same way. An unclosed block or key therefore removes the rest of that message, including later records of it, and both reset at the next message. The state at a checkpoint is saved with it (`carry`, D4), so a message split across runs keeps it.
  2. Redact secret patterns (C6).
  3. Drop the turn if nothing but whitespace is left.
  - Tool inputs reach step 1 with every string written as its decoded text, never JSON-escaped (C5 `tool_input_text`), so a quote, tab or newline inside a tool input is the real character and the patterns match it as in any other text. Step 2 also treats a JSON-escaped quote (`\"`) as a quote, because tool outputs often print escaped JSON. So `Password=\"a;b\"` is one quoted value, and the order above holds for every turn, tool inputs included.
  4. Split a turn longer than `MAX_TURN_BYTES = 65_536` into consecutive turns of at most that many bytes, cut on char boundaries, with the same author and time. Concatenating them gives the cleaned text back, so nothing is lost; redaction runs first, so no cut splits a secret before it is matched.
  - Rejected: filtering on the server (R3 says before anything leaves the machine), and truncating long turns (loses text the brief asks to collect).
- D13 — Upload size. A request carries at most 500 turns and at most 1 MiB of turn text, cut anywhere, including inside a source record (D4 keeps that safe). One turn is at most 64 KiB (D12), so a batch is always well under the body limit. The upload route raises axum's 2 MiB default body limit to 8 MiB (`DefaultBodyLimit::max`). The server refuses more than 1 000 turns or a turn text over 70 000 bytes with `400`.
- D14 — Failures during a run:
  - An unreachable server or any refusal other than `400` stops the run at once. It exits 2, uploads nothing more and keeps the positions already saved.
  - Every run that got past its start checks (lock, state, setup; not a dry run) ends with a report, `failed` when it stopped early. The report is stored locally first (`last_run`, C8), then posted once. A post that fails leaves it local and undelivered. The next run's own report is newer and replaces it, so an old report is never posted late.
  - `ck status` adds, on the machine that ran it, `collect (this machine): last run <T> <result>…; not reported to the server: <why>` when the local last run is undelivered (C10). When the server itself is unreachable, `ck status` keeps the core-server behavior (exit 2 naming the server, R9), which states the same cause.
  - A `400` for one session records an error and the run continues.
  - The run report (`ok` or `partial`) is posted at the end. Exit is 0 only for `ok`.
  - One run at a time: `File::try_lock` on `<state dir>/collect.lock`. If it is held, exit 2.
- D15 — `ck setup` credentials (R6):
  - With `--server <url>`, the token comes from stdin, or from a hidden `rpassword` prompt when stdin is a terminal.
  - Without `--server`, the current client config is used (file, then `CK_SERVER`/`CK_TOKEN`).
  - Setup checks them with `GET /api/v1/status` before writing anything. It then writes `server` and `token` to the client config with `toml_edit`, which keeps other keys and comments, at mode `0600`.
  - The config file holds the token, so it is created `0600` before any byte is written (C11 `write_file`), and setup also narrows an existing config file to `0600` when its credentials are already right.
  - Rejected: a `--token` flag (it would land in shell history and the process list).
- D16 — The timer (R6) is a systemd user unit pair in `<config home>/systemd/user`: `Type=oneshot`, `ExecStart="<absolute ck>" collect`, `OnCalendar=*:0/15`, `Persistent=true`.
  - `systemctl --user daemon-reload` runs only when a unit changed; `systemctl --user enable --now ck-collect.timer` runs every time.
  - The service pins the environment setup resolved its paths with, because the user manager neither sees a shell's variables nor is guaranteed to lack its own: `UnsetEnvironment=CK_SERVER CK_TOKEN` (so only the config file's credentials count), `Environment="CK_CONFIG=<absolute client config path>"`, and `Environment="XDG_CONFIG_HOME=…"`, `XDG_DATA_HOME` and `XDG_STATE_HOME` set to the effective directories setup used (the variable's value, or its default under `$HOME`). So the timer run reads the same config, credentials, state, setup time and job directory as setup, whatever the manager's environment holds (`UnsetEnvironment=` needs systemd ≥ 235; the owner's machine runs 255).
  - The next run the client reports is the next quarter hour after the run finished, which is the timer's calendar (every real UTC offset is a multiple of 15 minutes; a oneshot still running at a boundary is not started twice). It is `null` without setup.
  - `ck status` marks it `overdue` 5 minutes after it passes.
  - Rejected: parsing `systemctl show` (timestamps depend on locale).
- D17 — The instruction block (R6, AC7):
  - Its lines sit between `<!-- ck:begin -->` and `<!-- ck:end -->`.
  - It is appended after the existing bytes, which stay a byte-identical prefix, behind the separator C11 defines.
  - A different block is replaced in place; an equal block means no write at all.
  - Any marker count other than none, or exactly one begin followed by exactly one end, makes setup exit 2 naming the file, with the file unchanged.
  - Writes go to a temp file next to the symlink-resolved target, then `rename`, keeping the file mode.
  - A harness whose home directory is missing is reported `not installed` and skipped.
- D18 — Harness store locations come from `HOME`, plus `XDG_DATA_HOME`/`XDG_CONFIG_HOME` for OpenCode, which follows XDG. `CODEX_HOME`, `CLAUDE_CONFIG_DIR` and `PI_CODING_AGENT_DIR` are not read: the systemd timer would not see a shell's value, and none is set on the owner's machines (scout). Path functions take environment values as arguments, as core-server's C8 does.
- D19 — The server keeps only the latest run report per device (`collect_runs` keyed by device, the report as JSON). `ck status` needs only the last run; history belongs to `consolidation` if it ever needs one.
- D20 — Test isolation:
  - Collection and setup tests run `ck` through `CollectHome` (C12). HOME is a temp dir under `env!("CARGO_TARGET_TMPDIR")`, outside `/tmp`, which collection excludes by default; the XDG dirs come from the core helper `ck_command` and sit inside it.
  - A stub `systemctl` comes first on `PATH`.
  - The environment is the core harness's cleared one. With no `XDG_RUNTIME_DIR` or `DBUS_SESSION_BUS_ADDRESS`, even a real `systemctl --user` cannot reach the user manager.
  - Fixture stores are written by helpers that mirror the scout's record shapes. No test reads `~/.claude`, `~/.codex`, `~/.omp` or `~/.local/share/opencode`.
  - Reader unit tests take explicit paths and never read the environment.

## Contracts

### C1 — Module layout
| Path | Holds |
|---|---|
| `src/model.rs` (changed) | `Harness`, `Turn`, `Author::as_str`/`Author::parse` (C5) |
| `src/api.rs` (changed) | session and run wire types (C4); `StatusResponse` gains `#[serde(default)] pub collection: CollectionStatus` |
| `src/store/mod.rs` (changed) | `pub(crate) fn open_file(path) -> Result<Connection, StoreError>`, `pub(crate) fn open_memory() -> Result<Connection, StoreError>`, `pub(crate) fn run_migrations(conn: &Connection, migrations: &[&str]) -> Result<(), StoreError>`, extracted from `Store::open`/`setup`/`migrate` with the same behavior (S4) |
| `src/store/schema.rs` (changed) | `MIGRATIONS = &[MIGRATION_1, MIGRATION_2]` (C3) |
| `src/store/sessions.rs` (new) | `impl Store`: session and run storage (C3) |
| `src/server/mod.rs`, `src/server/routes.rs` (changed) | three routes, `status` fills `collection` (C4) |
| `src/client.rs` (changed) | `upload_session`, `list_sessions`, `report_collect_run` |
| `src/config.rs` (changed) | `CollectConfig`, `load_collect_config`, `LocalPaths`, `LocalPathsInput` (C8) |
| `src/collect/mod.rs` (new) | `RunOptions`, `RunSummary`, `run`, `next_quarter_hour`, `checkpoint`, `run_report`, `SessionHeader`, `SourceRef`, `Found`, `Discovery`, `SourceRecord`, `TurnsRead` (C5, C9) |
| `src/collect/jsonl.rs` (new) | `read_complete_lines` |
| `src/collect/claude.rs`, `codex.rs`, `omp.rs`, `opencode.rs` (new) | `discover`, `read_turns` per harness (C5) |
| `src/collect/privacy.rs` (new) | `PrivateScan`, `redact_secrets`, `clean_turn`, `MAX_TURN_BYTES` (C6) |
| `src/collect/scope.rs` (new) | `ScopeRules`, `SkipReason`, `Identities`, `repos_under`, `is_under` (C7) |
| `src/collect/state.rs` (new) | `CollectState`, `Position`, `RunLock` (C8) |
| `src/setup.rs` (new) | `INSTRUCTION_BLOCK`, `upsert_block`, `write_file`, `unit_files` (C11) |
| `src/lib.rs` (changed) | `pub mod collect; pub mod setup;` |
| `src/cli/mod.rs` (changed) | `Command::Collect`, `Command::Setup` (C10) |
| `src/cli/collect_commands.rs` (new) | `collect`, `setup`: environment reading, client, printing (C10, C11) |
| `src/cli/output.rs` (changed) | `collection_text` (C10) |
| `src/cli/read_commands.rs` (changed) | `status(client, json, local_run: Option<(CollectRunReport, Option<String>)>)` (the undelivered report and its delivery error, C8) prints `collection_text` and the local-run line, and adds `collection` (with `local_run`) to `--json`; `cli/mod.rs` reads the local run (C10) |
| `tests/common/mod.rs` (changed) | `pub mod sessions;`, `TestServer::stop`, `TestServer::restart` (C12) |
| `tests/common/sessions.rs` (new) | `CollectHome` and fixture writers (C12) |
| `tests/session_api.rs`, `tests/collect.rs`, `tests/setup.rs` (new) | integration tests |
| `docs/json.md`, `README.md` (changed) | status `collection`, session API, `ck collect`, `ck setup` |

### C2 — Dependencies
Versions verified 2026-12-07 (scout; `cargo info`, compile probe).

| Crate | Spec | Step |
|---|---|---|
| regex | `"1.13.2"` | S3 |
| toml_edit | `"0.25.21"` (default features `parse`, `display`) | S9 |

No other new crate. `rusqlite`, `serde_json`, `jiff`, `rpassword`, `ureq` and `axum` are already dependencies; `std::fs::File::try_lock` and `std::io::IsTerminal` are std (probed on 1.100.1).

### C3 — Server schema and session store
`MIGRATION_2` (appended; MIGRATION_1 unchanged):

```sql
CREATE TABLE sessions (
    seq INTEGER PRIMARY KEY,
    harness TEXT NOT NULL CHECK (harness IN ('claude', 'codex', 'omp', 'opencode')),
    native_id TEXT NOT NULL,
    parent_native_id TEXT,
    device TEXT NOT NULL,
    cwd TEXT NOT NULL,
    repo TEXT,
    started_at TEXT NOT NULL,
    turn_count INTEGER NOT NULL,
    extracted_turns INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (harness, native_id)
) STRICT;
CREATE INDEX sessions_updated ON sessions (updated_at);

CREATE TABLE session_turns (
    session_seq INTEGER NOT NULL REFERENCES sessions (seq),
    seq INTEGER NOT NULL,
    author TEXT NOT NULL CHECK (author IN ('user', 'assistant', 'tool')),
    at TEXT,
    text TEXT NOT NULL,
    uploaded_at TEXT NOT NULL,
    PRIMARY KEY (session_seq, seq)
) STRICT;

CREATE TABLE collect_runs (
    device TEXT PRIMARY KEY,
    report TEXT NOT NULL,
    received_at TEXT NOT NULL
) STRICT;
```

`src/store/sessions.rs` (new), `impl Store`. Every write is one `Immediate` transaction; timestamps are RFC 3339 strings (core-server D19).
- `pub struct SessionMeta { pub harness: Harness, pub native_id: String, pub parent: Option<String>, pub cwd: String, pub repo: Option<String>, pub started_at: Timestamp }`.
- `append_turns(&mut self, device: &str, meta: &SessionMeta, first_turn: i64, turns: &[Turn], now: Timestamp) -> Result<UploadResponse, StoreError>`. Read `(seq, turn_count)` for `(harness, native_id)`.
  - No row: when `turns` is empty or `first_turn > 0`, return `{turn_count: 0, accepted: 0}` and write nothing. Otherwise insert the row (`turn_count 0`, metadata from `meta`).
  - `first_turn > turn_count`: return `{turn_count, accepted: 0}` and write nothing (gap).
  - Otherwise, for each turn `i`, `seq = first_turn + i`. Skip a seq below `turn_count`; insert the rest with `uploaded_at = now`. Then `turn_count = max(turn_count, first_turn + len)`; `updated_at = now` only when something was inserted.
  - Metadata of an existing row is never changed.
- `list_sessions(&self, pending: bool, limit: usize) -> Result<Vec<SessionSummary>, StoreError>`: `pending` keeps rows with `turn_count > extracted_turns`; ordered by `updated_at`, then `seq`.
- `session_turns(&self, harness: Harness, native_id: &str, from: i64) -> Result<Option<Vec<StoredTurn>>, StoreError>`: `None` when the session is unknown; turns with `seq >= from` in seq order. `pub struct StoredTurn { pub seq: i64, pub turn: Turn }`.
- `session_counts(&self) -> Result<SessionCounts, StoreError>`: every harness key present, zeros included.
- `record_collect_run(&mut self, device: &str, report: &CollectRunReport, now: Timestamp) -> Result<CollectRunView, StoreError>`: `INSERT … ON CONFLICT (device) DO UPDATE` with the report as JSON.
- `collect_runs(&self) -> Result<Vec<CollectRunView>, StoreError>`: ordered by device.

### C4 — HTTP API and wire types
Every route sits behind the existing `require_device` middleware (401 without a valid token, before any handler).

| Method and path | Input | Success |
|---|---|---|
| `POST /api/v1/sessions` | `SessionUpload` (body limit 8 MiB, D13) | `200 UploadResponse` |
| `GET /api/v1/sessions` | query `pending`? (bool, default false), `limit`? (1..=500, default 100) | `200 SessionListResponse` |
| `POST /api/v1/collect/runs` | `CollectRunReport` | `200 CollectRunView` |
| `GET /api/v1/status` (changed) | — | `StatusResponse` with `collection` |

Wire types (`src/api.rs`; Serialize, Deserialize, Clone, Debug, PartialEq; `Option` fields serialize as `null`; `Default` on the count and status types):
- `SessionUpload { harness: Harness, session: String, parent: Option<String>, cwd: String, repo: Option<String>, started_at: Timestamp, first_turn: i64, turns: Vec<Turn> }`.
- `UploadResponse { turn_count: i64, accepted: i64 }`.
- `SessionSummary { harness, session, parent, device, cwd, repo, started_at, turn_count, extracted_turns, updated_at }`; `SessionListQuery { #[serde(default)] pending: bool, limit: Option<usize> }`; `SessionListResponse { sessions: Vec<SessionSummary> }`.
- `RunResult { Ok, Partial, Failed }` (snake_case).
- `HarnessRunReport { harness: Harness, installed: bool, sessions: i64, turns: i64, malformed: i64, unknown_format: i64, error: Option<String> }`. `unknown_format` is the full count; the sample list below is capped.
- `SkipCounts { own_job: i64, excluded: i64, outside_include: i64, before_setup: i64, unresolved_parent: i64 }`.
- `UnknownFormatSession { harness: Harness, session: String, version: Option<String> }`. `session` is the native ID, or the file name when no ID could be read.
- `CollectRunReport { started_at: Timestamp, finished_at: Timestamp, history: bool, result: RunResult, harnesses: Vec<HarnessRunReport>, skipped: SkipCounts, unknown_format_sessions: Vec<UnknownFormatSession>, errors: Vec<String>, next_run_at: Option<Timestamp> }`.
- `CollectRunView { device: String, received_at: Timestamp, #[serde(flatten)] report: CollectRunReport }`.
- `SessionCounts { total, claude, codex, omp, opencode }` (i64); `CollectionStatus { sessions: SessionCounts, runs: Vec<CollectRunView> }`.

Handler rules (`src/server/routes.rs`; errors use the existing `ApiError`):
- upload: `session` and `parent` must be 1..=300 chars with no control chars; `cwd` 1..=4096 bytes with no control chars; `repo` is replaced by `repo::canonical_identity(repo)` (`None` → `400 "repo <r> is not a repo identity"`); `first_turn >= 0`; at most 1 000 turns; each `text` at most 70 000 bytes. Any breach → `400 invalid` naming the field, nothing written. An unknown `harness` or `author` is axum's JSON rejection (422), as core-server C5 says. Then `run_store(|s| s.append_turns(device, meta, first_turn, turns, now))`.
- list: `limit` outside 1..=500 → `400`.
- run report: `harnesses` at most 4, `unknown_format_sessions` at most 20, `errors` at most 10 with each at most 500 chars (else `400`); `record_collect_run(device, …)`.
- status: `collection = CollectionStatus { sessions: session_counts(), runs: collect_runs() }`.
- Router: one `.route` per method on the same path, as core-server already does for `/api/v1/records/{id}`. These are `.route("/api/v1/sessions", post(routes::upload_session).layer(axum::extract::DefaultBodyLimit::max(SESSION_BODY_LIMIT)))`, `.route("/api/v1/sessions", get(routes::list_sessions))` and `.route("/api/v1/collect/runs", post(routes::report_collect_run))`, with `pub const SESSION_BODY_LIMIT: usize = 8 * 1024 * 1024`. All go before the existing `.layer(require_device)`.
- Client (`src/client.rs`): `upload_session(&SessionUpload) -> Result<UploadResponse, ClientError>`, `list_sessions(pending: bool, limit: Option<usize>)`, `report_collect_run(&CollectRunReport) -> Result<CollectRunView, ClientError>`, all through the existing `post`/`get`/`read_json`.

### C5 — Normalized form and readers
`src/model.rs`:
- `pub enum Harness { Claude, Codex, Omp, Opencode }`: Copy, Eq, Hash, Ord, serde `snake_case` (`"claude"`, `"codex"`, `"omp"`, `"opencode"`, the names `docs/json.md` already uses); `as_str`, `parse`, `ALL` in that order.
- `pub struct Turn { pub author: Author, pub at: Option<Timestamp>, pub text: String }`; `Author::as_str`/`Author::parse` (`user`, `assistant`, `tool`).

`src/collect/mod.rs`:
- `pub struct SessionHeader { harness, native_id: String, parent: Option<String> /* parent's native_id */, cwd: String, started_at: Timestamp, version: Option<String>, repo_hint: Option<String>, child: bool }`. It is Serialize and Deserialize, because it is cached (C8).
- `pub enum SourceRef { File(PathBuf), OpenCode { db: PathBuf, session: String } }`.
- `pub struct Found { header: SessionHeader, source: SourceRef, end: i64 }`. `end` is the file length, or the session's max message seq (`-1` when it has none).
- `pub struct Discovery { installed: bool, found: Vec<Found>, unknown: Vec<UnknownFormatSession>, unknown_headers: Vec<SessionHeader>, error: Option<String> }`. `unknown_headers` holds the headers of unknown-format sessions that had a readable one; they are never read for turns, only used for ancestry (D7).
- `pub struct SourceRecord { end: i64, message: String, turns: Vec<Turn> }`: one source record (a JSONL line, or an OpenCode message with its parts) in order. `end` is the byte offset after the line, or the message `seq`. `message` is the source-message key the `<private>` depth carries within (D12): Claude `message.id` on assistant lines and `uuid` on user lines; Codex the line's end offset; OMP the `message.id`; OpenCode the message `id`. A conversation record that yields no turn is still returned, with empty `turns`, so the checkpoint can move past it.
- `pub struct TurnsRead { records: Vec<SourceRecord>, end: i64, malformed: i64, unknown_version: Option<String>, more: bool }`. `end` is the position after the last record consumed, including skipped lines. `unknown_version` is set when the read stopped before a record above the known version (D8); `end` is then that record's start.
- Each reader exposes `discover(root, state: &mut CollectState) -> Discovery` and `read_turns(source, from: i64, child: bool) -> Result<TurnsRead, String>`. OpenCode's `discover` takes the database path and needs no state.

Common rules:
- Timestamps are rounded to the second. An absent or unparsable turn time gives `at: None`.
- Content text: a string is itself. An array joins the `text` of every item whose `type` is `text`, `input_text` or `output_text`, with `\n`; other items (images) are dropped.
- Tool call text is `<name> <input>`. A string input is itself. Any other input is written by `fn tool_input_text(value: &serde_json::Value) -> String` (in `src/collect/mod.rs`): the compact JSON layout (`{`, `"key":`, `,`, `[`, `]`, `}`, no spaces), but every string, key or value, is written as its decoded text between plain `"` with no escaping; object keys come in `serde_json::Map` order (sorted, since `preserve_order` is off); numbers, booleans and `null` are written as `serde_json` writes them. So a decoded tab, newline or quote stays the real character, and the C6 patterns see the same text they would see in prose. The result is not meant to parse as JSON; it is turn text. A Codex `function_call.arguments` string is parsed with `serde_json::from_str`; when that gives an object or array it is written by `tool_input_text`, else the string is used as stored. Example: input `{"cmd":"say \"hi\"\tnow"}` (JSON as stored) gives turn text `Bash {"cmd":"say "hi"<TAB>now"}` with a real tab.
- Text whose trim is empty gives no turn.
- `malformed` counts complete records that are not valid JSON, or whose conversation record lacks the content the rules below read. Unknown record types are ignored and not counted.
- Lines are parsed into typed `#[derive(Deserialize)]` structs per harness that declare only the fields these rules read, never into `serde_json::Value` whole. A content block is one flat struct with optional fields (`type`, `text`, `name`, `input`, `arguments`, `content`, `output`); no internally tagged or untagged enum, because serde buffers those whole. A tool result's string-or-array `content`/`output` uses a small hand-written `Deserialize` (visitor over a string or a sequence of blocks). So image data (`source`, `data`), thinking text, `base_instructions` and every other undeclared field is skipped by serde without being kept in memory. Tool `input`/`arguments` objects are `serde_json::Value`, because `tool_input_text` writes them as the turn text.

`src/collect/jsonl.rs`:
- `JsonlReader::open(path, from: u64, in_memory: u64) -> io::Result<JsonlReader>` reads one line at a time: `next_line(&mut self) -> io::Result<Option<Line>>`, with `enum Line { Bytes { bytes: Vec<u8>, end: u64 }, Large { start: u64, end: u64 } }`, and `end(&self) -> u64` (the offset after the last complete line returned). It scans a `BufReader` for `\n` with `fill_buf`/`consume`. A line up to `in_memory` bytes is returned as `Bytes`; a longer one is only measured and returned as `Large`, with nothing buffered. A chunk without `\n` at EOF is partial: not returned, and `end` stays at its start. Blank lines are skipped. The readers pass `IN_MEMORY_LINE = 8 * 1024 * 1024`.
- `JsonlReader::parse<T: DeserializeOwned>(&self, line: &Line) -> serde_json::Result<T>`: `serde_json::from_slice` for `Bytes`; for `Large`, `serde_json::from_reader(BufReader::new(second.take(len)))` on a second `File` handle seeked to `start`. With the typed structs above, a line of any size is parsed without holding its image data. No record is skipped for size.
- Readers parse each line as soon as it is returned and drop its bytes before reading the next, so only the turns kept stay in memory. Every reader's `read_turns` stops at the first record boundary after `READ_CHUNK_TURNS = 2_000` turns, and sets `TurnsRead.more`; OpenCode reads at most 500 messages per call the same way. A session larger than one chunk is read and uploaded chunk by chunk (C9).

| Harness | Files and header | Turns |
|---|---|---|
| Claude (`CLAUDE_KNOWN_MAJOR = 2`) | Roots `<projects>/*/*.jsonl`; children `<projects>/*/<sid>/subagents/*.jsonl` (`child: true`, `native_id = "<sid>/<file stem>"`, `parent = <sid>`). Header: the first complete `user`/`assistant` line with string `sessionId`, `cwd`, `timestamp`; `version` from that line. No such line yet → not a session this run (not cached, not counted). Version major > 2 → unknown format. Every later `user`/`assistant` line's `version` is checked too (D8). | Only `user`/`assistant` lines. Skip a line with `isMeta: true` or `isCompactSummary: true`. A string `message.content` is one turn. An array gives a turn per block: `text` → see author; `tool_use` → tool `<name> <input>`; `tool_result` → tool, its `content` text; `thinking`, `image` and others → none. Author of text: on an assistant line, `assistant`. On a user line, `tool` when the text starts with `<task-notification>`, `<local-command-stdout>`, `<local-command-stderr>`, `<local-command-caveat>`, `<bash-stdout>`, `<bash-stderr>`, `<system-reminder>` or `<artifact-content-authored-by-others>`; otherwise `user` (`assistant` in a child). `at` is the line's `timestamp`. |
| Codex (`CODEX_KNOWN_MAJOR = 0`) | `<sessions>/**/*.jsonl`, recursive. Header: the first complete line must be `type: session_meta` with string `payload.id`, `payload.cwd`, `payload.timestamp`; otherwise unknown format (`session` = file name). `parent = payload.parent_thread_id`; `child = parent.is_some()`, or `payload.source` is an object with key `subagent`; `version = cli_version` (major > 0 → unknown format; a later `session_meta` line in the file is checked the same way, D8); `repo_hint = payload.git.repository_url` through `repo::normalize_remote`. | Only `response_item` lines. Payload `message`: role `developer` → none; role `user` → joined text, skipped when it starts with `# AGENTS.md instructions for `, `<environment_context>` or `<user_instructions>`, else `user` (`assistant` in a child); role `assistant` → `assistant`. `function_call` → tool `<name> <arguments>`; `custom_tool_call` → tool `<name> <input>`; `function_call_output` and `custom_tool_call_output` → tool, `output` text. `reasoning` and other payload types → none. `at` is the line's `timestamp`. |
| OMP (`OMP_KNOWN_FORMAT = 3`) | Roots `<sessions>/*/*.jsonl`; children `<sessions>/*/<root stem>/*.jsonl` (`child: true`, `parent` = the root file's header `id`, or `None` while the root file is missing or has no readable header, which leaves the child unresolved, D7). Header: a `session` record within the first 5 complete records, with integer `version`, `id`, `cwd`, `timestamp`. A root file with ≥ 5 complete records and none of them a `session` record → unknown format; with fewer → not a session yet (not counted). A child-directory file without one (e.g. `changes.jsonl`) → not a session. `version` > 3 → unknown format. | Only `message` lines. Role `user` → joined text: `user` when `attribution` is absent or `"user"`, `assistant` when it is `"agent"`, and `assistant` in any child. Role `assistant` → per block: `text` → assistant, `toolCall` → tool `<name> <arguments>`, `thinking` → none. Role `toolResult` → tool, joined text. Other roles and `custom_message`, `custom` and `model_*` lines → none. `at` is `message.timestamp` (epoch ms), else the line's `timestamp`. |
| OpenCode (`OPENCODE_KNOWN_MAJOR = 2`) | `<data>/opencode/opencode.db`; missing → `installed: false`. Opened read-only (D5). `pragma_table_info` must show `session_v2(id, parent_id, directory, version, time_created)`, `session_message(id, session_id, type, seq, time_created, data)` and `session_part(message_id, session_id, ordinal, type, time_created, data)`; otherwise the harness reports one unknown-format entry with `session` `*` and nothing else. One query: `SELECT s.id, s.parent_id, s.directory, s.version, s.time_created, (SELECT MAX(m.seq) FROM session_message m WHERE m.session_id = s.id) FROM session_v2 s ORDER BY s.time_created, s.id`. `child = parent_id.is_some()`; `started_at` is `time_created` in ms; `version` major > 2 → unknown format; `end` = max seq or `-1`. | One read transaction: messages with `seq > from` by `seq`, then their parts by `message_id, ordinal`. Stop before an assistant message that is incomplete (D4). `user` → `data.text`: `user` (`assistant` in a child). `assistant` → items from `data.content` when it is a non-empty array, else its parts: `text` → assistant; `tool` → tool `<name> <state.input>`, then, when `state.content` has text, tool `<that text>`; `reasoning` → none. `synthetic`, `system`, `idle` and other types → none. `at` is the message or part `time_created` (ms). Each message is one `SourceRecord` whose `end` is its `seq`; the read's `end` is the last consumed seq. |

### C6 — Privacy filter (`src/collect/privacy.rs`)
- `pub struct PrivateScan { pub depth: u32, pub in_key: bool }` with `strip(&mut self, text: &str) -> String`. It walks the matches of one regex, `(?i:</?private>)|-----(?:BEGIN|END) [A-Z0-9 ]*PRIVATE KEY-----`, starting from the carried state, and leaves the state reached at the end of the text.
  - `<private>` raises the depth; `</private>` lowers it (never below 0). Every tag is dropped, including a stray closing tag.
  - At depth 0 and not in a key, a BEGIN marker writes `[redacted private-key]` and sets `in_key`; an END marker clears `in_key` and writes nothing. Inside a key, only an END marker is acted on; everything else, `<private>` tags included, is dropped text. A stray END outside a key is kept as text.
  - Text is kept only at depth 0 and outside a key. So an unclosed block or key removes everything after it for as long as the scan is carried.
- `redact_secrets(text: &str) -> String` applies these patterns in this order, through a `std::sync::LazyLock<Vec<(Regex, &str /* replacement */)>>`. The `regex` crate has no look-around or backreferences, and none is used. Each line below is `<kind> ⇒ <Rust raw-string pattern> ⇒ <replacement>`; copy the pattern exactly, with every `|` an alternation:

```text
AWS key           ⇒ r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"                                       ⇒ [redacted aws-access-key]
GitHub token      ⇒ r"\b(?:gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{22,255})\b" ⇒ [redacted github-token]
sk- key           ⇒ r"\bsk-[A-Za-z0-9_-]{20,}"                                              ⇒ [redacted api-key]
Slack             ⇒ r"\bxox[abposr]-[A-Za-z0-9-]{10,}"                                      ⇒ [redacted slack-token]
Google            ⇒ r"\bAIza[0-9A-Za-z_-]{35}"                                              ⇒ [redacted google-api-key]
Stripe            ⇒ r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}"                               ⇒ [redacted stripe-key]
ck device token   ⇒ r"\bck_[0-9a-z]{52}\b"                                                  ⇒ [redacted ck-token]
JWT               ⇒ r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"     ⇒ [redacted jwt]
authorization     ⇒ r#"(?i)\b(authorization(?:\\?")?\s*[:=]\s*(?:\\?")?\s*(?:bearer|basic|token)\s+)[A-Za-z0-9._~+/=-]{8,}"# ⇒ ${1}[redacted token]
URL password      ⇒ r"\b([a-zA-Z][a-zA-Z0-9+.-]*://[^\s:/@]+:)[^\s@/]+@"                    ⇒ ${1}[redacted password]@
connection string ⇒ r#"(?i)\b(password|passwd|pwd)(\s*=\s*)(\\"(?:[^\\]|\\[^"]|\\"\\")*\\"|"(?:[^"]|"")*"|'(?:[^']|'')*'|\{(?:[^}]|\}\})*\}|[^;\s"'\[{][^;\s"']*)"# ⇒ ${1}${2}[redacted password]
assigned secret   ⇒ r#"(?i)\b([A-Za-z0-9_.-]*(?:secret|token|api[_-]?key|access[_-]?key|private[_-]?key|password)[A-Za-z0-9_.-]*)((?:\\?")?\s*[:=]\s*)(\\"|["']?)([^\s"',;\[\\](?:[^\s"',;\\]|\\[^\s"',;]){7,})"# ⇒ ${1}${2}${3}[redacted secret]
```

  Private keys are not in this table; `PrivateScan` removes them, because a key can span turns. A marker never matches a pattern again (the connection-string and assigned-secret values may not start with `[`), so redaction is idempotent. A compile probe of exactly these patterns (scratch crate, `regex` 1.13.2) gave the S3 table outputs, including the escaped rows of `escaped_quotes_are_redacted`, and a second pass changed nothing.

  The connection-string value may be double-quoted (`""` escapes a quote), single-quoted (`''`), or braced as in ODBC (`}}` escapes a brace), so `Password={abc;DEF}` is replaced whole.
- JSON-escaped quotes. Tool inputs arrive unescaped (C5 `tool_input_text`), but tool outputs often print escaped JSON, so `Password="a;b"` can arrive as `Password=\"a;b\"`. The authorization, connection-string and assigned-secret rows therefore accept `\"` wherever they accept `"`. The connection-string value may be `\"…\"` (tried first; `\"\"` is an escaped doubled quote), and the assigned-secret quote may be `\"`. An assigned-secret value never starts with `\` and ends before a `\"`, while `\\` and other escapes inside it are kept as part of the value. JSON escaped twice (`\\\"`) is matched as written (Risks).
- `clean_turn(scan: &mut PrivateScan, turn: Turn) -> Vec<Turn>` runs `scan.strip`, then `redact_secrets`. Text that is empty after trim gives no turn. Text over `MAX_TURN_BYTES = 65_536` is split into consecutive turns of at most that many bytes, cut on char boundaries, each with the turn's author and `at`. The pieces concatenate to the cleaned text.

### C7 — Scope rules (`src/collect/scope.rs`)
- `is_under(path: &Path, root: &Path) -> bool`: `path.starts_with(root)` (`std::path::Path` compares whole components and ignores a trailing `/`).
- `pub struct PathForms { written: PathBuf, resolved: PathBuf }`, `PathForms::of(path)` (`resolved` is the canonicalized nearest ancestor `fs::canonicalize` accepts, joined with the remaining components; D9), and `forms_under(path: &PathForms, root: &PathForms) -> bool`: true when any of the up to four pairs is under (D9).
- `ScopeRules { job_dir: PathForms, exclude_paths: Vec<PathForms> /* ~/.cache, /tmp, then config */, exclude_repos: Vec<String>, include: Vec<PathForms> }`, built once per run from `CollectConfig` and `LocalPaths`. Session cwds get their `PathForms` through a per-run cache.
- `pub enum SkipReason { OwnJob, Excluded, OutsideInclude, BeforeSetup, UnresolvedParent }`.
- `decide(session, chain: &[&SessionHeader] /* the session's ancestors, nearest first, ending at the root */, identity_of, repos_under_includes, tracked: bool, history: bool, setup_at: Option<Timestamp>) -> Result<(), SkipReason>`. The root is the last element of `chain`, or the session itself when `chain` is empty.
  1. The session's or any ancestor's cwd is under `job_dir` → `OwnJob` (R4).
  2. The session's or any ancestor's cwd is under an exclude path, or its identity is in `exclude_repos` → `Excluded`.
  3. `include` is non-empty, and the root's cwd is under no include root and its identity is not in `repos_under_includes` → `OutsideInclude`.
  4. Not `history`, not `tracked`, and the root's `started_at < setup_at` → `BeforeSetup`. The caller sets `tracked` when the session or its root has a local position. A missing `setup_at` is decided earlier (D11).
- `ancestors(session, map) -> Result<Vec<&SessionHeader>, SkipReason>` resolves the chain through a map `(harness, native_id) → &SessionHeader` built from every discovered header, found and unknown-format alike (D7). It follows `parent` until a header has none, keeping a visited set. A parent missing from the map, a header met twice, or a header with `child: true` and `parent: None` (the session itself or any ancestor; D7) → `Err(UnresolvedParent)`, decided before rule 1.
- `Identities` caches `cwd → Option<String>` for one run (D10). If `Path::new(cwd).is_dir()`, use `repo::detect(cwd).identity`. Otherwise, take the nearest existing ancestor `a`. When `a` is strictly under an include root `r` and `git -C a rev-parse --show-toplevel` (run like `repo::detect`, with the same environment) prints a path whose forms are under `r`, use `repo::detect(a).identity`; else none. If either gives `None`, use the header's `repo_hint`.
- `repos_under(roots: &[PathBuf]) -> (BTreeSet<String>, Option<String> /* walk error */)` walks as D10 says: an explicit stack, `fs::symlink_metadata` so symlinks are never followed, no entry into `.git`, `node_modules`, `vendor` or `target`, descent continuing below repos. Each directory with a `.git` entry (directory or file) adds `repo::detect(dir).identity`. Unreadable directories are skipped. After `MAX_WALK_DIRS = 200_000` directories it stops and returns the error text. It is computed on first need; the error goes into the run's `errors`.

### C8 — Client configuration, paths and local state
- Client config (core-server C8) gains an optional table; other keys are still ignored:

```toml
[collect]
include = ["~/code"]                                  # optional include roots (paths only)
exclude = ["~/scratch", "github.com/acme/secret"]     # paths or repo identities, added to the defaults
```

  `load_collect_config(path: &Path, home: &Path) -> Result<CollectConfig, String>`. A missing file or table gives the defaults. `#[serde(deny_unknown_fields)]` applies inside `[collect]`.
  - An entry starting with `~/` (or equal to `~`) is expanded with `home`.
  - An entry starting with `/` is a path; trailing `/` is trimmed. A path with a `.` or `..` component is an error (D9).
  - Any other `exclude` entry must pass `repo::canonical_identity`, and is stored canonical.
  - A relative path, a repo identity inside `include`, or an invalid identity → `Err` naming the entry and the file (exit 2).
  - `CollectConfig { include: Vec<PathBuf>, exclude_paths: Vec<PathBuf>, exclude_repos: Vec<String> }`.
- `LocalPaths::resolve(LocalPathsInput { home, xdg_config_home, xdg_data_home, xdg_state_home, ck_config, cwd }) -> Result<LocalPaths, String>` (all `Option<&str>` except `cwd: &Path`; HOME is required). It never calls `std::env`. HOME and the XDG values must be absolute (else `Err` naming the variable). A relative `ck_config` is joined to `cwd`, so `client_config` is always absolute; the unit stores it (D16):

| Field | Path |
|---|---|
| `home` | `$HOME` |
| `client_config` | `config::client_config_path(ck_config, xdg_config_home, home)` |
| `state_dir` | `$XDG_STATE_HOME/ck`, else `$HOME/.local/state/ck` |
| `job_dir` | `$XDG_DATA_HOME/ck/jobs`, else `$HOME/.local/share/ck/jobs` |
| `claude_projects`, `claude_instructions` | `$HOME/.claude/projects`, `$HOME/.claude/CLAUDE.md` |
| `codex_sessions`, `codex_instructions` | `$HOME/.codex/sessions`, `$HOME/.codex/AGENTS.md` |
| `omp_sessions`, `omp_instructions` | `$HOME/.omp/agent/sessions`, `$HOME/.omp/agent/AGENTS.md` |
| `opencode_db` | `($XDG_DATA_HOME or $HOME/.local/share)/opencode/opencode.db` |
| `opencode_instructions` | `($XDG_CONFIG_HOME or $HOME/.config)/opencode/AGENTS.md` |
| `unit_dir` | `($XDG_CONFIG_HOME or $HOME/.config)/systemd/user` |

- `src/collect/state.rs`: `CollectState { conn }` opened through `store::open_file` / `store::open_memory` and `store::run_migrations(conn, STATE_MIGRATIONS)`, with `STATE_MIGRATIONS = &[STATE_MIGRATION_1]`:

```sql
CREATE TABLE setup (id INTEGER PRIMARY KEY CHECK (id = 1), setup_at TEXT NOT NULL) STRICT;
CREATE TABLE headers (source TEXT PRIMARY KEY, header TEXT NOT NULL) STRICT;
CREATE TABLE last_run (id INTEGER PRIMARY KEY CHECK (id = 1), report TEXT NOT NULL, delivered INTEGER NOT NULL, delivery_error TEXT) STRICT;
CREATE TABLE positions (
    harness TEXT NOT NULL,
    native_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    turns INTEGER NOT NULL,
    carry_message TEXT,
    carry_depth INTEGER NOT NULL DEFAULT 0,
    carry_in_key INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (harness, native_id)
) STRICT;
```

  - `open(&Path)`, `open_in_memory()`.
  - `setup_at() -> Option<Timestamp>`; `record_setup(at) -> Timestamp` (`INSERT OR IGNORE`, returns the stored value).
  - `position(harness, native_id) -> Option<Position>`; `save_position(harness, native_id, &Position)`, where `Position { offset: i64, turns: i64, carry: Option<Carry> }` with `Carry { message: String, depth: u32, in_key: bool }` (the source-message key and the `PrivateScan` state; stored only when the depth is above 0 or `in_key` is set). A new session starts at `Position::start(harness)`: `{0, 0, None}` for files, `{-1, 0, None}` for OpenCode.
  - `save_last_run(&CollectRunReport)` (replaces the row, `delivered = 0`, no `delivery_error`); `mark_delivered()`; `mark_undelivered(error: &str)`; `undelivered_run() -> Option<(CollectRunReport, Option<String>)>` (the report and its delivery error). `CollectState::open_existing(&Path) -> Option<CollectState>` opens without creating, for `ck status`.
  - `cached_header(source: &Path) -> Option<SessionHeader>`; `cache_header(source, &SessionHeader)`, stored as JSON. Only recognized headers are cached.
  - `RunLock::acquire(state_dir) -> Result<RunLock, String>` creates the dir, opens `collect.lock`, and calls `File::try_lock`. `WouldBlock` → `"another ck collect is running (lock <path>)"`. The lock is released on drop.

### C9 — The collect run (`collect::run`)
`pub struct RunOptions { pub history: bool, pub dry_run: bool }`.

`pub fn run(options: &RunOptions, paths: &LocalPaths, config: &CollectConfig, client: Option<&Client>, now: Timestamp) -> Result<RunSummary, String>`. `Err` is fatal before any upload: state, lock, or setup missing.

1. Unless `dry_run`, take `RunLock`. Open `CollectState`. Without `history` and with no `setup_at` → `Err("ck setup has not run on this machine; run ck setup, or ck collect --history to collect older sessions")`.
2. `discover` each harness in `Harness::ALL` order. A missing store root gives `installed: false` and no error. An I/O error lists its message in that harness's `error` and the run continues.
3. Build the parent map and decide every found session (C7), counting `SkipCounts`. Identity is computed for every session that is collected, and for any decision that needs it.
4. Keep sessions with new data: no position, or `end != position.offset`. A file with `end < offset` is shrunken: its start is `Position::start` again (D4). Sort by `(harness, started_at, native_id)`.
5. Dry run: group these sessions by `(harness, identity)`, fill `would_collect`, and return without uploads or position writes (D11).
6. For each session:
   - `read_turns(source, start.offset, child)` from the start position `start`. Clean each record's turns in order with one `PrivateScan` (`clean_turn`, C6). The scan starts from `start.carry`'s state when the first record's `message` equals the carried key, else from the empty state, and resets whenever `message` changes. Each cleaned record keeps `end`, `message`, its cleaned turns and the depth after it. Turns are numbered from `start.turns`; dropped turns get no number.
   - `known` is the number of this session's turns the server is known to hold. It starts at the saved `start.turns` (confirmed by an earlier run), becomes each answer's `turn_count`, and carries over from one chunk of the session to the next in this run (it is not reset to a chunk's `start.turns`). Only turns numbered `>= known` are sent, in batches of at most 500 turns and 1 MiB of text (D13), each a `SessionUpload` with `repo` = identity. So when an answer shows the server already has later turns, the next batch skips to them.
   - After each answer, and after every chunk read, also one with nothing left to send, save `checkpoint(start, records, known - start.turns)`. That is the longest prefix of cleaned records whose turns total at most that many, zero-turn records included: its last record's `end`, `start.turns` plus that total, and that record's message and state as `carry` (or `start` itself for an empty prefix). When every turn of the read is covered, the offset is the read's `end`.
   - When the read has `unknown_version`, the turns before it are uploaded as usual; the session then counts in its harness's `unknown_format` and is added to the samples (D8).
   - When the read has `more`, and every turn of it is covered by `known`, the next chunk is read from the saved checkpoint as the new `start`, and so on until a read without `more`.
   - Gap (`turn_count < first_turn`, the server lost turns, e.g. restored from a backup): checked first on every answer, before the checkpoint rule above; a gap answer saves no checkpoint of its own (its count is below `start.turns`). Then `known = turn_count`, `start = Position::start(harness)`, the records of the current read are dropped, and the session is read again from there, chunk by chunk. Chunks whose turns are all below `known` need no request; their checkpoint still moves (rule above), so recovery reaches the chunk that holds turn `known` however far back the server is. This happens once per session per run; a second gap records an error for that session.
   - `ClientError::Rejected { status: 400, .. }` → push `<harness> <native_id>: <message>` to `refused` and continue with the next session.
   - Any other `ClientError` → `aborted = Some(<client_failure message>)` and stop (D14).
7. Build the `CollectRunReport` with `run_report(summary, started_at, finished_at, history, setup_at)`, also when aborted or when an `Err` happens after step 1. Step 1's errors (lock held, state unreadable, setup missing) are not runs and produce no report. `save_last_run` it, then post it once; on success `mark_delivered`. A failed post calls `mark_undelivered(<client_failure message>)`, is not retried in this run, and makes the run exit 2 with `ck: cannot report the run to the server: <message>` (after any earlier abort message). `result` is `failed` when aborted or on such an `Err` (its message first in `errors`); else `partial` when `refused`, any harness `error` or a walk error is non-empty; else `ok`. `errors` holds those messages, the first 10, each cut to 500 bytes on a char boundary. `unknown_format_sessions` holds the first 20, while each harness's `unknown_format` keeps the full count. `next_run_at = setup_at.map(|_| next_quarter_hour(finished_at))`.

- `next_quarter_hour(t) = Timestamp::from_second((t.as_second().div_euclid(900) + 1) * 900)`.
- `RunSummary { harnesses: Vec<HarnessRunReport>, skipped: SkipCounts, unknown_format_sessions, would_collect: Vec<(Harness, Option<String>, i64)>, uploaded_sessions: i64, uploaded_turns: i64, refused: Vec<String>, aborted: Option<String> }`. `uploaded_*` count sessions with at least one accepted turn, and accepted turns.

### C10 — CLI
```
ck collect [--history] [--dry-run]
ck setup [--server <url>]
```
- `collect` (`collect_commands::collect`) reads `HOME`, `XDG_*`, `CK_CONFIG` and `std::env::current_dir()` once into `LocalPathsInput`. It loads `CollectConfig` from `paths.client_config`. Unless `--dry-run`, it builds the client with `cli::client_from_env()`. Then it runs C9 and prints to stdout:
  - Per harness, in `Harness::ALL` order: `<harness>: not installed`, or `<harness>: <s> sessions, <t> turns`. Append `; <m> malformed records skipped` when m > 0, `; <u> sessions in unknown format` when u > 0, and `; error: <e>` when there is an error.
  - `skipped: <a> excluded, <b> own jobs, <c> outside include roots, <d> before setup, <e> with unknown parent`.
  - `uploaded <S> sessions, <T> turns`.
  - Dry run: the per-harness lines are replaced by one `would collect <harness> <identity or (no repo)>: <n> sessions` per group, sorted. The skipped line stays. The last line is `would collect <N> sessions; nothing uploaded`.
- `collect` exit codes (core-server R9 / C7): `0` when the run finished with `result ok` (including nothing new) and for a dry run. `2` on a fatal `Err`, on `aborted` (the summary lines so far, then `ck: <message>` on stderr; an unreachable server reads `cannot reach ck server at <url>: …`), on `partial` (`ck: <n> sessions were refused or a harness failed; see ck status`), when the run report cannot be posted (`ck: cannot report the run to the server: <message>`, C9 step 7, also after an `ok` run), and on an invalid config.
- `setup`: C11. Exit `0` when done, `2` on any failure.
- `ck status` text (`output::collection_text(&CollectionStatus, now) -> String`) is printed after the existing lines:
  - `sessions: <total> total; claude <n>, codex <n>, omp <n>, opencode <n>`.
  - Per run: `collect <device>: last run <finished_at> <ok|partial|failed>, <sessions> sessions, <turns> turns; next run <next_run_at>`. Add ` (overdue)` when `now > next_run_at + 5 min`; print `next run not scheduled` when it is null. Sessions and turns are summed over `harnesses`.
  - Under it: `  unknown format: <harness> <n> sessions` for each harness with n > 0, and `  error: <message>` for the first 3 errors.
  - `collect: no runs yet` when there is none.
- `ck status` also resolves `LocalPaths` and opens the state with `open_existing`. When it holds an undelivered run, the text adds `collect (this machine): last run <finished_at> <result>`, then `: <first error>` when `errors` is non-empty, then `; not reported to the server: <delivery error>`, or `; not reported to the server` alone when none was recorded (the run was stopped before its post). `--json` adds `collection.local_run` (the report plus a `delivery_error` key, else `null`). Missing HOME or state is no error; it prints nothing extra.
- `ck status --json` adds `"collection": <CollectionStatus>`.

### C11 — Setup (`src/setup.rs`, `collect_commands::setup`)
`INSTRUCTION_BLOCK` is exactly these lines, ending in `\n`:

```
<!-- ck:begin -->
## Context Knowledge (`ck`)

Use `ck` only when you lack context: your own memory, this repo and its docs come first.

- `ck search <words>` lists the 5 best records for this repo and global ones.
- `ck get <id>` prints one record with its sources; `ck related <id>` follows its links.
- Exit code 1 means nothing was found. Exit code 2 means `ck` failed (for example, the server is unreachable): report its error message instead of guessing.
<!-- ck:end -->
```

- `upsert_block(original: &str) -> Result<Option<String>, String>`:
  - No markers → `Some(original + sep + INSTRUCTION_BLOCK)`. `sep` is empty for an empty file, `\n` when the file ends in `\n`, and `\n\n` otherwise. The original bytes stay a prefix.
  - One begin marker followed by one end marker → when the text from the begin through the end line (and its `\n`) equals `INSTRUCTION_BLOCK`, `None`; otherwise that range is replaced.
  - Both markers are counted first (a marker is a line equal to it after trimming the line end). Any count other than `(0, 0)` or `(1, 1)` with the begin line before the end line → `Err("<b> begin and <e> end ck markers; fix them by hand")`. This covers duplicate blocks, an orphan end marker and an end before the begin.
- `write_file(path: &Path, text: &str, mode: Option<u32>) -> io::Result<()>`:
  - Resolve an existing path with `fs::canonicalize`, so a symlink stays a symlink. `create_dir_all` the parent.
  - Create `<dir>/.<name>.ck-<6 random base32>` with `OpenOptions::new().write(true).create_new(true).mode(0o600)` (`std::os::unix::fs::OpenOptionsExt`, as `src/cli/edit.rs:118` already does), so the bytes are never readable by others. Write, then set the final permissions: `mode`, else the existing file's mode, else `0o644`. `fsync`, then `rename` over the target. A failure removes the temp file.
- `unit_files(ck: &Path, environment: &[(&str, String)]) -> Result<[(&'static str, String); 2], String>`. `environment` is `CK_CONFIG` (the absolute `paths.client_config`), then `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME` with their effective values (`LocalPaths` gains `config_home`, `data_home`, `state_home`: the variable, else `$HOME/.config`, `$HOME/.local/share`, `$HOME/.local/state`), in that order (D16). The exe path or any value containing whitespace, `"`, `\`, `%` or `$` → `Err` naming it (systemd would expand or split it). Otherwise:
  - `ck-collect.service`: `[Unit]\nDescription=Context Knowledge: collect agent sessions\n\n[Service]\nType=oneshot\nUnsetEnvironment=CK_SERVER CK_TOKEN\n`, one `Environment="<name>=<value>"\n` line per entry, then `ExecStart="<ck>" collect\n`.
  - `ck-collect.timer`: `[Unit]\nDescription=Context Knowledge: collect agent sessions every 15 minutes\n\n[Timer]\nOnCalendar=*:0/15\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n`.
- `ck setup` order. Stop at the first failure with exit 2; earlier steps stay done, and a rerun is idempotent.
  1. Credentials (D15). With `--server`: the URL must start with `http://` (core-server C8 message), and the trailing `/` is stripped. The token is one line from stdin when `!stdin.is_terminal()`, else `rpassword::prompt_password("device token: ")`; empty → `no device token given; pipe it on stdin`. Without `--server`: `config::load_client_config` (its errors exit 2).
  2. `Client::status()`. An error → exit 2 with the client message; nothing is written. Print `server: <url> (device <name>)`.
  3. Parse `paths.client_config` with `toml_edit::DocumentMut` (missing → empty). When `server` or `token` differs, set both and `write_file(.., Some(0o600))`, printing `config: saved <path>`. Otherwise print `config: unchanged`, and when the file's mode allows group or other access (`mode & 0o077 != 0`), `set_permissions(0o600)` and print `config: permissions set to 0600`.
  4. `CollectState::record_setup(model::now())`. Print `setup time: <T>`, adding ` (kept)` when it already existed.
  5. For each harness in `Harness::ALL` order: installed when its home directory exists (`.claude`, `.codex`, `.omp/agent`, or the parent of `opencode_instructions` or of `opencode_db`). Not installed → `<harness>: not installed; skipped`. Otherwise read the instruction file (missing = empty) and `upsert_block`: `Some` → `write_file(.., None)` and `<harness>: block added|updated in <path>`; `None` → `<harness>: block unchanged in <path>`; `Err` → exit 2 `cannot update <path>: <error>`.
  6. Units: `unit_files(std::env::current_exe()?, environment)`, writing each file whose content differs. If any changed, run `systemctl --user daemon-reload`. Always run `systemctl --user enable --now ck-collect.timer`. A non-zero exit → `cannot enable the collection timer: systemctl --user <args> exited with <status>: <stderr>`. Print `timer: ck-collect.timer enabled (every 15 minutes)`.

### C12 — Test harness additions
- `tests/common/mod.rs`:
  - `pub mod sessions;`.
  - Split `TestServer::start_with_owner` so the spawn part is a function `spawn_server(root, db) -> (Child, String, u16)`. Add `TestServer::stop(&mut self)` (`kill_group` and reap; idempotent) and `TestServer::restart(&mut self)` (spawn on the same db, update `url` and `port`).
  - `ck_with` and `api` keep working after a restart.
- `tests/common/sessions.rs` (new):
  - `CollectHome { dir: tempfile::TempDir }`, created with `tempfile::Builder::new().prefix("ck-home-").tempdir_in(env!("CARGO_TARGET_TMPDIR"))`.
  - `bin/systemctl`, mode 755: `#!/bin/sh\nprintf '%s\n' "$*" >> "<home>/systemctl.log"\nexit "$(cat "<home>/systemctl.exit" 2>/dev/null || echo 0)"\n`.
  - `home()`. `command(&self) -> Command` is `ck_command(home)` (HOME, `XDG_CONFIG_HOME=home/config`, `XDG_DATA_HOME=home/data`, `TMPDIR`, `GIT_CONFIG_NOSYSTEM`) plus `PATH=<home>/bin:<test PATH>`, with current directory `home`. No `XDG_STATE_HOME`, so state is at `home/.local/state/ck`.
  - `ck(&self, server: &TestServer, args, stdin: Option<&str>) -> Output` adds `CK_SERVER`/`CK_TOKEN`; `ck_plain(&self, args, env: &[(&str, &str)], stdin) -> Output` adds neither. Both go through `run_with_timeout_stdin(.., 20, ..)` and panic on timeout.
  - `run_unit(&self, manager_env: &[(&str, &str)]) -> Output` reads `home/config/systemd/user/ck-collect.service` and runs `<exe> collect` from current directory `/` the way the user manager would: `env_clear()`, then `HOME`, `PATH=<home>/bin:<test PATH>` and the simulated manager variables `manager_env`, then the unit's `Environment="K=V"` lines, then removal of every name in its `UnsetEnvironment=` line (20 s timeout).
  - `write_config(text)` writes `home/config/ck/config.toml`. `mark_setup(at)` goes through `ck::collect::state::CollectState::open(home/.local/state/ck/collect.db)`. `systemctl_calls() -> Vec<String>`; `set_systemctl_exit(code)`.
  - `work_dir(name) -> PathBuf` makes `home/<name>`. `repo(name, remote) -> PathBuf` is `git_repo(home, name, Some(remote))` plus `git -c user.name=ck -c user.email=ck@example.com commit -q --allow-empty -m init`. `worktree(repo, path)` runs `git -C repo worktree add -q <path>`.
- Fixture writers, shapes per the scout. `FixtureTurn::{User(&str), Assistant(&str), Thinking, ToolCall(&str name, serde_json::Value input), ToolResult(&str), Injected(&str)}`, where `Injected` is the harness-specific injected text form. Each writer takes `home`, `cwd`, `id`, `start: Timestamp` and turns, gives each turn the timestamp `start + i seconds`, and returns the file path:
  - `claude_session(..)` writes `home/.claude/projects/<dir>/<id>.jsonl`, where `<dir>` is the cwd with `/` and `.` as `-`, cut to its first 200 bytes (a directory name cannot exceed 255 bytes; the reader takes the cwd from the records, never from the name). It starts with `{"type":"permission-mode","permissionMode":"default","sessionId":id}` and an `api-request-route` line with `"credential":"fixture-credential-zq9"`. Then one line per turn: `user` with string content, `assistant` with `[{"type":"text"}]` / `[{"type":"thinking","thinking":"","signature":"s"}]` / `[{"type":"tool_use","id","name","input"}]`, `user` with `[{"type":"tool_result","tool_use_id","content"}]`, and `Injected` → `user` with `"isMeta":true`. Every user/assistant line has `sessionId`, `cwd`, `timestamp`, `"version":"2.1.337"`, `uuid`, `isSidechain`.
  - `claude_subagent(parent_file, agent, cwd, ..)` writes `<parent dir>/<id>/subagents/agent-<agent>.jsonl` with `isSidechain: true`.
  - `codex_session(.., parent: Option<&str>, repository_url: Option<&str>)` writes `home/.codex/sessions/YYYY/MM/DD/rollout-<start>-<id>.jsonl`. Its first line is `session_meta` (with `cli_version` `"0.174.0"`, `source` `{"subagent":{"other":"guardian"}}` when `parent` is `Some` and `"exec"` otherwise, `parent_thread_id`, `git`). It then has an injected `# AGENTS.md instructions for …` user message, a `developer` message, and `response_item` lines per turn (`reasoning` for `Thinking`, `custom_tool_call` and `custom_tool_call_output` for tools).
  - `omp_session(..)` writes `home/.omp/agent/sessions/<enc>/<start>_<id>.jsonl`: a `title` line, `session {version: 3}`, then `message` lines. `Injected` becomes a user message with `attribution: "agent"`; a tool call is an assistant `toolCall` block; a tool result is a `toolResult` with `content [{text}, {image}]`. `omp_child(root_file, name, ..)` writes `<root stem>/<name>.jsonl` plus a `changes.jsonl` of `{"type":"change"}` lines.
  - `opencode_db(home) -> rusqlite::Connection` creates `home/data/opencode/opencode.db` in WAL mode, with `CREATE TABLE session_v2 (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, parent_id TEXT, directory TEXT NOT NULL, title TEXT, version TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL)` and the scout's verbatim `session_message`/`session_part` DDL.
  - `opencode_session(conn, id, parent, cwd, start, turns)` inserts the session and messages (`seq` from 0). `User` gives a `user` row with `{"text","time":{"created"}}`. `Assistant` and tools give an `assistant` row with `time.completed` set and parts (`text`, `tool` with `state {status: "completed", input, content: [{type: text, text}]}`). `Thinking` gives a `reasoning` part. `Injected` gives a `synthetic` row.
  - In `opencode_session`, consecutive non-`User` turns form one assistant message, and a `ToolCall` followed by a `ToolResult` forms one `tool` part (input and content).
  - `append_*` variants add turns to an existing fixture with the next timestamps: append lines, or insert rows with the next `seq`. `append_raw(path, line: serde_json::Value)` appends one hand-shaped JSONL line (creating the file and its parent directories when missing), for tests that need exact `message.id`s, block lists or headers no writer produces.

## Tests
- Suite (all must pass for every Step's Verify), run from the worktree: `timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'`. At most 2 test threads; integration tests start their own `ck serve` on `127.0.0.1:0`; no containers.
- A single Step's tests: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 <filter> -- --test-threads=2`.
- Never shell out to `kill` with a negative pid (procps-ng 4.0.4 turns `kill -KILL -12345` into `kill(-1, SIGKILL)`). Stop process groups only through the harness's `kill_group` (`libc::killpg`, group ≤ 1 refused).
- Side effects of integration tests, all sandboxed:
  - Server: temp-dir SQLite on loopback.
  - Client state, config, instruction files and units: inside the `CollectHome` temp dir.
  - systemd: stub `systemctl`, with no bus environment.
  - git: temp repos with `GIT_CONFIG_NOSYSTEM=1` and HOME at the temp dir.
  - Harness stores: fixtures only.
  - Network: none beyond loopback.
  - Config probe, before any upload test: S8 `collect_sees_only_the_test_home` shows that a fresh `CollectHome` reports all four harnesses `not installed` even though the developer's real stores exist.

## Steps

### S1 — Server schema and session store [AC2, AC3, R7, support]
- Tests first:
  - `src/model.rs` — `harness_serializes_snake_case` (`Opencode` ↔ `"opencode"`, `ALL` order); `author_as_str_and_parse_round_trip`.
  - `src/store/sessions.rs` (in-memory store unless noted):
    - `append_creates_session_and_numbers_turns`: 3 turns from 0 → `{3, 3}`; `session_turns(.., 0)` gives seq 0..2 with author, `at` and text in order. The row has device, cwd, repo, `started_at` and parent.
    - `resent_turns_are_stored_once` [AC2, AC3]: the same upload twice → `{3, 0}` the second time; 3 `session_turns` rows.
    - `overlapping_upload_stores_only_new_turns`: then `first_turn 2` with 3 turns → `{5, 2}`; seq 2 keeps the first text.
    - `gap_writes_nothing`: count 3, `first_turn 5` → `{3, 0}`. A new session with `first_turn 4` → `{0, 0}` and no row. A new session with no turns → no row.
    - `turn_count_survives_deleted_turns`: delete every `session_turns` row by SQL; an upload with `first_turn 3` → `{4, 1}`.
    - `first_upload_metadata_is_kept`: a second upload with another cwd and repo leaves the row unchanged.
    - `list_sessions_pending_and_all`: with `extracted_turns` set to `turn_count` on one of two sessions, pending lists 1 and all lists 2, by `updated_at`.
    - `session_counts_by_harness`: all four keys and the total, zeros included.
    - `collect_run_is_replaced_per_device`: two reports from `laptop` and one from `pc` → 2 views; laptop's is the second, and the JSON round-trips.
    - `version_1_database_upgrades_in_place` (temp file): a raw connection runs `MIGRATIONS[0]`, sets `user_version = 1` and inserts a `devices` row for token `tok`. `Store::open` then gives `user_version == MIGRATIONS.len()`, `device_for_token("tok") == Some(..)`, and `append_turns` works.
  - `src/store/records.rs`: `open_file_applies_migrations_once` and `concurrent_open_migrates_once` assert `schema::MIGRATIONS.len() as i64` instead of `1` (the schema grows by design; C3 of core-server).
- Change: `src/model.rs` (`Harness`, `Turn`, `Author::as_str`/`parse`); `src/store/schema.rs` (`MIGRATION_2`); `src/store/sessions.rs` (new, C3); `src/api.rs` (C4 types the store returns: `UploadResponse`, `SessionSummary`, `SessionCounts`, `RunResult`, `HarnessRunReport`, `SkipCounts`, `UnknownFormatSession`, `CollectRunReport`, `CollectRunView`).
- Data: forward only. Migration 2 adds three empty tables, so there is nothing to backfill. Rollback: no down-migration. An older `ck serve` refuses the v2 file as "newer than this ck" (core-server C3), so a downgrade means restoring the database file from before the upgrade. Deploy order: server first; a new client against an old server gets `404` on the new routes, so `ck collect` exits 2 and loses nothing.
- Verify: `cargo test -j 2 --lib -- --test-threads=2 store model` → green; then the suite.

### S2 — Session routes, client methods and status [R7, AC8, Must not change]
- Tests first:
  - `tests/session_api.rs` (new; bodies built with `serde_json::json!`):
    - `session_routes_require_a_device_token`: each new route without a token and with `Bearer wrong` → 401; `list_sessions(false, 100)` and `collect_runs()` stay empty.
    - `upload_twice_stores_turns_once` [AC2]: `{"turn_count":2,"accepted":2}` then `{"turn_count":2,"accepted":0}`.
    - `upload_with_gap_returns_the_server_count`.
    - `upload_rejects_invalid_fields_and_stores_nothing`: empty `session` → 400; `session` with `\u0007` → 400; empty `cwd` → 400; `repo` `https://github.com/a/b` → 400; 1 001 turns → 400; a 70 001-byte text → 400; `harness` `"vim"` → 422. The store stays empty after each.
    - `upload_canonicalizes_repo`: `github.com/Acme/Widgets.git` is stored as `github.com/acme/widgets`.
    - `three_mebibyte_upload_is_accepted`: 50 turns of 60 000 bytes → 200, `accepted 50`.
    - `pending_sessions_are_listed`: `GET /api/v1/sessions?pending=true` lists the uploaded session with `turn_count` and `extracted_turns 0`; `limit=0` and `limit=501` → 400.
    - `run_report_is_stored_and_shown_in_status`: a POSTed report → 200 with `device` `test-device`. Then `GET /api/v1/status` has `collection.runs[0].result` `ok` and `collection.sessions` with all five keys; `server_version`, `device` and `records` are unchanged.
  - `src/cli/output.rs` — `collection_text_lists_sessions_and_runs` (exact lines for one run with an unknown-format count and one error); `collection_text_marks_overdue_and_unscheduled` (now = next + 6 min → ` (overdue)`; next + 4 min → none; `null` → `next run not scheduled`); `collection_text_without_runs` → `collect: no runs yet`. `status_text_lists_server_and_counts` builds its literal with `collection: CollectionStatus::default()`.
  - `tests/cli_read.rs` — `status_shows_collection_section`: text has `sessions: 0 total; claude 0, codex 0, omp 0, opencode 0` and `collect: no runs yet`; `--json` has `collection.sessions.total == 0`. The existing `status_text_and_json` and `documented_json_fields_appear_in_docs` pass unchanged (docs updated in this Step).
- Change: `src/api.rs` (`SessionUpload`, `SessionListQuery`, `SessionListResponse`, `CollectionStatus`, `StatusResponse.collection` with `#[serde(default)]`); `src/server/routes.rs` (`upload_session`, `list_sessions`, `report_collect_run`, `status`; C4); `src/server/mod.rs` (routes and `SESSION_BODY_LIMIT`); `src/client.rs` (three methods); `src/cli/output.rs` (`collection_text`); `src/cli/read_commands.rs` (`status`); `docs/json.md` (the `collection` keys under `ck status --json` with an example, and a section "Session upload API (HTTP only)" describing C4's routes, `SessionUpload`, `UploadResponse` and the `turn_count` rule of D2).
- Verify: `cargo test -j 2 --test session_api --test cli_read -- --test-threads=2` and `cargo test -j 2 --lib cli::output -- --test-threads=2` → green; then the suite.

### S3 — Privacy filter [AC4, R3]
- Tests first (`src/collect/privacy.rs`):
  - `private_block_is_removed`: `PrivateScan { depth: 0 }.strip("a <private>b</private> c")` → `a  c`, depth 0.
  - `nested_private_blocks_are_removed_whole`: `x<private>a<private>b</private>c</private>y` → `xy`.
  - `unclosed_private_removes_to_end`; `private_tags_ignore_ascii_case` (`<PRIVATE>…</Private>`); `stray_closing_tag_is_dropped`.
  - `private_key_is_redacted_within_one_turn`: a 3-line PEM block between two words → `before [redacted private-key] after`; an `OPENSSH PRIVATE KEY` block likewise.
  - `private_key_carries_between_calls`: one scan, `strip("x -----BEGIN PRIVATE KEY-----")` → `x [redacted private-key]` (`in_key`), `strip("MIIEvQIBADANBg")` → empty, `strip("abc\n-----END PRIVATE KEY----- y")` → ` y` (not `in_key`).
  - `private_depth_carries_between_calls`: one scan, `strip("a<private>b")` → `a` (depth 1), then `strip("tool output")` → empty, then `strip("c</private>d")` → `d` (depth 0).
  - `secret_table`: one input per C6 row → the exact expected output, e.g. `key AKIAIOSFODNN7EXAMPLE end` → `key [redacted aws-access-key] end`; `postgres://app:hunter2@db:5432/x` → `postgres://app:[redacted password]@db:5432/x`; `Server=x;Password=p@ss;` → `Server=x;Password=[redacted password];`; `Driver={ODBC};Password={abc;DEFghi};Db=x` → `Driver={ODBC};Password=[redacted password];Db=x`; `Password={a}}b;c};x` → `Password=[redacted password];x`; `pwd="a""b;c";next` → `pwd=[redacted password];next`; `PWD = 'x;y'` → `PWD = [redacted password]`; `"api_key": "abcd1234efgh"` → `"api_key": "[redacted secret]"`; `Authorization: Bearer abcdefgh12345678` → `Authorization: Bearer [redacted token]`; `{"Authorization":"Bearer abcdefgh12345678"}` → `{"Authorization":"Bearer [redacted token]"}`; `Authorization: Basic dXNlcjpwYXNzd29yZA==` → `Authorization: Basic [redacted token]`; `the authorization header carries a bearer token` unchanged; a `ck_` + 52-char token → `[redacted ck-token]`.
  - `non_secrets_are_kept`: `task-1234567890123456789012345`, a 40-hex commit SHA, `max_tokens = 4096`, `sk-short`, `https://github.com/acme/widgets` and `password_policy: strict` come back unchanged. `export OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx` → `export OPENAI_API_KEY=[redacted api-key]`.
  - `redaction_is_idempotent`: `redact_secrets(redact_secrets(x)) == redact_secrets(x)` over the table inputs.
  - `escaped_quotes_are_redacted`: `{"connection":"Server=db;Password=\"quokka7;wombat9\"","command":"export DB_PASSWORD=\"numbat42x\""}` (escaped as a tool output prints JSON) → `{"connection":"Server=db;Password=[redacted password]","command":"export DB_PASSWORD=\"[redacted secret]\""}`; `{\"api_key\":\"abcd1234efgh\"}` → `{\"api_key\":\"[redacted secret]\"}`; `{\"Authorization\":\"Bearer abcdefgh12345678\"}` → `{\"Authorization\":\"Bearer [redacted token]\"}`; `Password=\"a\"\"b;c\";x` → `Password=[redacted password];x`; `token=abc\def12345 x` → `token=[redacted secret] x`. These inputs are also in `redaction_is_idempotent`.
  - `private_tag_and_escaped_password_in_one_string`: one `PrivateScan`, `clean_turn` on a tool turn `Bash ` + the JSON-escaped text (as a tool output prints it) of `{"connection":"Server=db;Password=\"quokka7;wombat9\";Note=<private>hidden</private>"}` → `Bash {"connection":"Server=db;Password=[redacted password];Note="}`: no `quokka7`, `wombat9` or `hidden`, and `Server=db` kept.
  - `unescaped_tool_input_is_redacted`: one `PrivateScan`, `clean_turn` on a tool turn whose text is `Bash {"header":"Authorization:<TAB>Bearer<TAB>abcdefgh12345678","connection":"Server=db;Password="quokka7;wombat9";Note=<private>hidden</private>","note":"keep me"}` (real tabs; the shape `tool_input_text` writes) → no `abcdefgh12345678`, `quokka7`, `wombat9` or `hidden`; `[redacted token]`, `[redacted password]`, `Server=db` and `keep me` are kept.
  - `long_turn_is_split_losslessly`: a tool turn of 70 000 bytes of `é` → 2 turns, each valid UTF-8 and at most 65 536 bytes, both `tool` with the same `at`; their concatenation equals the input.
  - `redaction_runs_before_the_split`: an AWS key starting at byte 65 530 → no piece contains `AKIA`, and the concatenation contains `[redacted aws-access-key]`.
  - `all_private_text_gives_no_turn`: `clean_turn` returns an empty list.
- Change: `Cargo.toml` adds `regex` (C2); `src/lib.rs` `pub mod collect;`; `src/collect/mod.rs` (new; for now only `pub mod privacy;`); `src/collect/privacy.rs` (new, C6).
- Verify: `cargo test -j 2 --lib collect::privacy -- --test-threads=2` → green; then the suite.

### S4 — Local paths, collect config and local state [R3a, R5, support]
- Tests first:
  - `src/config.rs` — `local_paths_follow_xdg_then_home` (every C8 row, with and without the XDG values); `local_paths_need_home`; `local_paths_make_ck_config_absolute` (`custom/ck.toml` with cwd `/w` → `/w/custom/ck.toml`); `local_paths_refuse_relative_xdg_or_home`; `collect_config_parses_include_and_exclude` (`~/code` expanded, `/srv/x/` trimmed, `github.com/Acme/Secret.git` stored as `github.com/acme/secret`, other top-level keys ignored); `collect_config_defaults_when_missing` (no file, no table); `collect_config_rejects_bad_entries` (relative path, `~/code/../secret`, `/srv/./x`, a repo identity in `include`, `https://x/y`, an unknown key `exlude`), each message naming the entry or key and the file.
  - `src/collect/state.rs` — `setup_at_is_recorded_once` (second `record_setup` returns the first time); `positions_round_trip` (without a carry, with a `<private>` depth, and with `in_key`); `header_cache_round_trips`; `second_lock_is_refused` (two `RunLock::acquire` on one dir → the second errors with `another ck collect is running`; after dropping the first, a new acquire succeeds); `state_file_migrates_once` (temp file; reopen keeps rows; `user_version == STATE_MIGRATIONS.len()`).
  - The extraction of `open_file`/`open_memory`/`run_migrations` is pinned by the existing `open_file_applies_migrations_once`, `concurrent_open_migrates_once`, `newer_schema_is_refused`, `garbage_file_fails_to_open` and `locked_database_write_is_busy_and_writes_nothing`. They pass before and after.
- Change: `src/store/mod.rs` (extract the three `pub(crate)` functions; `Store::open`/`open_in_memory` call them); `src/config.rs` (`LocalPaths`, `LocalPathsInput`, `CollectConfig`, `load_collect_config`); `src/collect/mod.rs` gains `SessionHeader` (C5), which the header cache stores; `src/collect/state.rs` (new, C8).
- Verify: `cargo test -j 2 --lib -- --test-threads=2 config collect::state store` → green; then the suite.

### S5 — JSONL readers: Claude Code, Codex, OMP [AC1, edge: partial line, malformed record, unknown format]
- Tests first (unit tests write small fixture files into a `tempfile` dir with the C12 shapes, as inline `serde_json::json!` lines; discovery uses `CollectState::open_in_memory()`):
  - `src/collect/jsonl.rs` — `reads_only_complete_lines` (`next_line` until `None`: a partial tail is not returned, `end` is its start offset); `resumes_from_an_offset`; `blank_lines_are_skipped`; `long_line_is_returned_as_a_range` (`in_memory` 16: a 100-byte line comes back as `Large` with its offsets, the next line as `Bytes`); `large_line_parses_from_the_file` (`parse_line::<serde_json::Value>` on a `Large` line equals parsing its bytes).
  - `src/collect/claude.rs`:
    - `root_session_turns_in_order_with_authors` [AC1]. Lines: permission-mode, `api-request-route` with a credential, user string, assistant thinking, assistant text, tool_use, tool_result, user `<task-notification>…`, `isMeta` user, `isCompactSummary` user → exactly `[(user, "hi"), (assistant, "hello"), (tool, "Bash {\"command\":\"ls\"}"), (tool, "a.txt"), (tool, "<task-notification>…")]`. No turn contains the credential.
    - `header_is_the_first_conversation_line`; `subagent_is_a_child_with_assistant_prompts` (native ID `<sid>/agent-x`, parent `<sid>`, first prompt author `assistant`).
    - `discovery_finds_roots_and_subagents_only` (`memory/MEMORY.md`, `*.meta.json` and `tool-results/` are ignored).
    - `file_without_conversation_lines_is_not_a_session_yet`; `major_version_3_is_unknown_format`.
    - `malformed_line_is_counted_and_skipped`; `turn_time_is_rounded_and_missing_time_is_unknown`.
    - `assistant_lines_of_one_message_share_its_key`: two assistant lines with `message.id` `m1` give records keyed `m1`; a user line is keyed by its `uuid`; a thinking-only line is a record with no turns whose `end` is past it.
    - `user_array_gives_a_turn_per_text_block` (text, image, text → two `user` turns in one record).
    - `read_stops_after_a_chunk`: 2 001 one-turn lines → the first read has 2 000 turns and `more`; a read from its `end` has 1 turn and no `more`.
    - `large_mixed_line_keeps_its_text`: a user line with a 2 MiB image `source.data` and a text block, read with `in_memory` 1 024 → one `user` turn with the text.
    - `newer_version_on_a_later_line_stops_the_read` [D8]: lines 1–3 with `version` `2.1.337`, line 4 with `3.0.0` → the records of lines 1–3, `unknown_version` `3.0.0`, `end` at line 4's start.
    - `reading_resumes_at_the_saved_offset` (append two lines; reading from the old `end` yields exactly two turns).
  - `src/collect/mod.rs` — `tool_input_text_writes_strings_unescaped`: `{"header":"Authorization:\tBearer\tabcdefgh12345678","cmd":"say \"hi\"\nnext","n":3,"ok":true,"list":["a\tb",null]}` (as stored) → `{"cmd":"say "hi"<LF>next","header":"Authorization:<TAB>Bearer<TAB>abcdefgh12345678","list":["a<TAB>b",null],"n":3,"ok":true}` with real tab and newline characters; keys come in `serde_json::Map` order, which is sorted because `preserve_order` is off (`Cargo.toml`), so the text is deterministic.
  - `src/collect/codex.rs` — `skips_developer_injected_and_reasoning` [AC1]; `function_call_arguments_are_parsed_and_written_unescaped` (`arguments` `"{\"cmd\":\"export P=\\\"x1\\\"\"}"` → tool turn `shell {"cmd":"export P="x1""}`; arguments that are not JSON are used as stored); `tool_calls_and_both_output_shapes_are_tool_turns` (`function_call`, `custom_tool_call`, string and array outputs); `repository_url_becomes_repo_hint`; `subagent_source_is_a_child_with_parent_and_assistant_prompts`; `subagent_source_without_parent_thread_id_is_a_child_without_parent` (`child: true`, `parent: None`); `first_line_not_session_meta_is_unknown_format`; `cli_major_1_is_unknown_format`; `later_session_meta_with_major_1_stops_the_read`; `discovery_recurses_dated_dirs`.
  - `src/collect/omp.rs` — `turns_in_order_with_tool_calls_and_results` [AC1] (thinking dropped, image dropped); `agent_attribution_is_assistant`; `custom_messages_and_other_roles_are_skipped`; `message_ms_timestamp_is_used`; `child_file_has_own_id_and_root_parent`; `changes_file_is_not_a_session`; `root_file_without_session_record_is_unknown_format`; `format_version_4_is_unknown_format`.
- Change: `src/collect/mod.rs` (the remaining C5 types), `src/collect/jsonl.rs`, `src/collect/claude.rs`, `src/collect/codex.rs`, `src/collect/omp.rs` (new, C5).
- Verify: `cargo test -j 2 --lib collect -- --test-threads=2` → green; then the suite.

### S6 — OpenCode reader [AC1, R1]
- Tests first (`src/collect/opencode.rs`; the fixture DB is built in a `tempfile` dir with the C12 DDL in WAL mode):
  - `reads_user_text_and_assistant_parts_in_order` [AC1]; `inline_content_is_used_when_there_are_no_parts`; `tool_part_gives_call_and_result_turns`; `reasoning_synthetic_system_and_idle_are_skipped`.
  - `incomplete_last_assistant_waits` (`time.completed` null and last → turns stop before it; `end` is the previous seq). Once `completed` is set, the next read takes it. `errored_or_superseded_assistant_counts_as_complete`.
  - `child_session_has_parent_and_assistant_prompts`.
  - `missing_tables_are_one_unknown_format_entry`; `major_version_3_is_unknown_format`; `missing_database_is_not_installed`.
  - `reads_while_a_writer_holds_a_transaction` [R1]: a second connection runs `BEGIN IMMEDIATE` and inserts a message without committing. `discover` and `read_turns` return within 1 s with only committed rows, and the writer's `COMMIT` then succeeds.
  - `reading_leaves_the_database_unchanged`: after `PRAGMA wal_checkpoint(TRUNCATE)` and closing the writer, the SHA-256 of `opencode.db` is equal before and after a read.
- Change: `src/collect/opencode.rs` (new, C5, D5).
- Verify: `cargo test -j 2 --lib collect::opencode -- --test-threads=2` → green; then the suite.

### S7 — Scope rules [AC4, AC4a, AC5, AC6, R3a, R4, R5]
- Tests first (`src/collect/scope.rs`; git through `std::process::Command` with `HOME` and `GIT_CONFIG_NOSYSTEM=1` set to the temp dir, as core-server's repo tests do):
  - `is_under_matches_whole_components` (`/tmpfoo` is not under `/tmp`; `~/code2` is not under `~/code`; equal paths and a trailing `/` are under).
  - `symlinked_roots_match_both_forms` [R4]: the job dir is reached through a symlink `home/jobs-link → home/data/ck/jobs`. A cwd written through the link and one written as the real path are both `OwnJob`; the same holds for an excluded path given through a symlink. A cwd under the link whose directory was deleted (`home/jobs-link/run9`, never created) is still `OwnJob`.
  - `decision_table` (pure, identities given as a map), covering:
    - cwd in the job dir → `OwnJob`; a child of a job-dir session with an ordinary cwd → `OwnJob` [AC5].
    - `~/.cache/x`, `/tmp/x` and a configured path → `Excluded`; an excluded repo identity, own or an ancestor's → `Excluded` [AC4].
    - With include roots: under a root → collect; identity found under a root → collect; neither → `OutsideInclude` [AC4a].
    - Before setup, untracked and not history → `BeforeSetup`; tracked → collect; history → collect; `started_at == setup_at` → collect; a child started after setup whose root started before → `BeforeSetup` [AC6].
  - `repos_under_finds_every_repo_and_skips_dependency_trees`: repos at depth 1 and 6, under `.hidden/`, and nested inside another repo are found; repos under `node_modules/`, `vendor/` and `target/`, and one reached only through a symlink, are not.
  - `walk_stops_at_the_limit_with_an_error`: `repos_under` takes the limit as a parameter (the run passes `MAX_WALK_DIRS`); with 3 it returns the error text.
  - `ancestry_has_no_depth_limit`: a 12-link chain whose root is in the job dir → `OwnJob` for the leaf.
  - `unknown_format_parent_still_excludes_its_child`: the parent is only in `unknown_headers`, with an excluded cwd → the child is `Excluded`.
  - `missing_parent_or_cycle_is_unresolved`: a child whose parent is absent → `UnresolvedParent`; two headers naming each other → `UnresolvedParent`; a header with `child: true` and `parent: None` and an ordinary cwd → `UnresolvedParent`, both as the session itself and as an intermediate ancestor of a grandchild.
  - `worktree_outside_include_root_has_the_repo_identity` [AC4a]: a real `git worktree add` outside the root gives the same identity as its repo under the root.
  - `deleted_worktree_uses_existing_ancestor_under_include_root`; `deleted_dir_outside_include_roots_gets_no_identity_even_inside_a_home_repo` (the temp home is itself a git repo); `deleted_dir_under_an_include_root_ignores_a_repo_above_it` (home is a git repo, include root `~/code`, existing `~/code/group` that is no repo, deleted cwd `~/code/group/removed-repo/src` → no identity, then the `repo_hint` if any).
  - `identity_falls_back_to_repo_hint`.
- Change: `src/collect/scope.rs` (new, C7; `repos_under(roots, max_dirs)`).
- Verify: `cargo test -j 2 --lib collect::scope -- --test-threads=2` → green; then the suite.

### S8 — `ck collect` [AC1, AC2, AC3, AC4, AC4a, AC5, AC6, R1, edge cases]
- Tests first:
  - `src/collect/mod.rs`:
    - `next_quarter_hour_steps_to_the_next_boundary` (`15:00:00Z` → `15:15:00Z`; `15:14:59Z` → `15:15:00Z`; a run from `10:01` that finishes at `10:21` reports `10:30`).
    - `checkpoint_moves_only_past_fully_acknowledged_records`: records with 2, 0 and 3 turns from `{0, 0, None}`. `acked` 1 → the start; 2 → after the zero-turn record (offset of record 2, turns 2); 4 → the same; 5 → the read's `end`, turns 5. The carry of the last included record is kept.
    - `run_report_caps_samples_and_error_lengths`: 25 unknown-format entries and 12 errors of 600 bytes of `é` → 20 samples, 10 errors of at most 500 bytes each on char boundaries, `unknown_format` still 25.
  - `tests/common/` additions (C12).
  - `tests/collect.rs` (new; one `TestServer` and one `CollectHome` per test; setup time seeded with `mark_setup` unless the test says `--history`; the store read through `server.store()`):
    - `collect_sees_only_the_test_home` (config probe): with no fixtures, `ck collect --history` → exit 0; stdout has `<h>: not installed` for all four; the state DB exists at `home/.local/state/ck/collect.db`.
    - `collects_each_harness_into_normalized_form` [AC1]. One fixture per harness in repo `widgets` (origin `git@github.com:acme/widgets.git`), each with turns User, Thinking, Assistant, ToolCall, ToolResult and Injected in that order, plus a Claude subagent child. Each session row has the right cwd, `repo == github.com/acme/widgets`, `started_at` and parent. Its turns, in order, are `user` (User text), `assistant` (Assistant text), `tool` (`<name> <input JSON>`) and `tool` (result text). Thinking and Injected give no turn, except in OMP, where Injected (`attribution: "agent"`) adds a final `assistant` turn (D6). The child's prompt is `assistant`.
    - `rerun_uploads_nothing_and_appended_turns_once` [AC2]: a second run → `uploaded 0 sessions, 0 turns`, and `turn_count` is unchanged. After appending two turns (User, Assistant) to each of the four fixtures, a run → `uploaded 4 sessions, 8 turns`; each `turn_count` grows by 2, and the last two turns are the appended texts. A fourth run uploads nothing.
    - `stopped_server_exits_2_and_loses_nothing` [AC3]: run through `ck_plain` with `CK_SERVER = free_port_url()` and the real token → exit 2, stderr has that URL, no positions in the state DB. A run against the live server delivers every session once. Then `server.stop()`, append two turns to each fixture, run → exit 2; `server.restart()`, run → exactly the 8 appended turns; no seq is duplicated.
    - `include_root_collects_repo_and_worktree_only` [AC4a]: config `include = ["~/code"]`. Sessions in `~/code/widgets` (Claude) and in its worktree `~/elsewhere/widgets-wt` (Codex) are collected with the repo identity. A session in `~/other` (OMP) is not, and the run prints `1 outside include roots`.
    - `private_text_excluded_repo_and_keys_never_reach_the_server` [AC4]. Config `exclude = ["github.com/acme/secret"]`. The `secret` repo has a Claude session containing `zebracorn`. The `widgets` session contains `<private>launch codes 4417</private>`, `AKIAIOSFODNN7EXAMPLE` and `sk-ant-api03-` followed by 40 `x`. No session row has the secret repo; a Claude `ToolCall` has input `{"url":"https://api.example.com","headers":{"Authorization":"Bearer abcdefgh12345678"},"raw":"Authorization:\tBearer\tqwertyui87654321"}` (a real tab after the decoding), and a second one has input `{"connection":"Server=db;Password=\"quokka7;wombat9\";Note=<private>okapi-note</private>","command":"export DB_PASSWORD=\"numbat42x\""}` (decoded values with plain `"`, which `tool_input_text` writes unescaped). No turn text contains `zebracorn`, `launch codes`, `AKIAIOSFODNN7EXAMPLE`, `sk-ant-api03`, `abcdefgh12345678`, `qwertyui87654321`, `quokka7`, `wombat9`, `okapi-note`, `numbat42x` or `fixture-credential-zq9`; that tool turn still contains `Server=db`; some turn contains `[redacted aws-access-key]`, `[redacted api-key]` and `[redacted token]`.
    - `job_directory_sessions_and_children_are_skipped` [AC5]. Sessions whose cwd is `home/data/ck/jobs/run1` (Claude with a subagent, Codex with a child via `parent_thread_id`, OpenCode with a child via `parent_id`); the children have an ordinary cwd. None reaches the server, and the run prints `6 own jobs`.
    - `scheduled_run_skips_sessions_before_setup_and_history_collects_them` [AC6, R5]. `mark_setup(now)`; one Claude fixture starts at `2026-01-01T00:00:00Z` and one at now + 2 s. `ck collect` uploads only the newer and prints `1 before setup`. `ck collect --history --dry-run` prints `would collect claude github.com/acme/widgets: 1 sessions` and `would collect 1 sessions; nothing uploaded`, and the server is unchanged. `ck collect --history` uploads the older one. After two lines are appended to the older one, plain `ck collect` uploads them (tracked).
    - `collect_without_setup_exits_2`: names `ck setup` and `--history`; nothing uploaded.
    - `partial_line_waits_for_the_next_run` [edge]: the Claude fixture ends in a line without `\n`. The run uploads every turn but that one; after the line is completed, the next run uploads exactly it.
    - `malformed_record_is_counted_and_the_rest_collected` [edge]: `{not json` mid-file → `1 malformed records skipped`; the turns before and after arrive.
    - `missing_harnesses_report_zero_sessions` [edge]: only a Codex fixture → exit 0; the three others print `not installed`.
    - `unknown_format_session_is_skipped_and_reported` [edge]: an OMP fixture with `version: 4` → not uploaded; `1 sessions in unknown format`; `collect_runs()` has it in `unknown_format_sessions`.
    - `opencode_is_read_while_a_writer_is_open` [R1]: the test holds `BEGIN IMMEDIATE` with an uncommitted message on the fixture DB. `ck collect` → exit 0 within the 20 s deadline with the committed turns. The test commits; the next run uploads the new turn.
    - `default_scope_skips_cache_and_tmp` [R3a]: sessions with cwd `~/.cache/job1` and `/tmp/ck-fixture-x` are skipped (`2 excluded`); a session in `~/other` is collected.
    - `concurrent_run_is_refused`: the test holds `File::try_lock` on `home/.local/state/ck/collect.lock` → exit 2, `another ck collect is running`.
    - `run_report_is_posted`: after a run, `collect_runs()` has `test-device` with `result ok`, per-harness counts and `next_run_at == next_quarter_hour(finished_at)`.
    - `refused_session_is_reported_and_others_continue`: a Claude fixture whose recorded cwd is 4 097 bytes (the server's 400; the fixture's directory name is cut, C12) → the other sessions arrive; exit 2; the report has `result partial` and the error.
    - `shrunken_file_is_renumbered_from_zero` [R2]: a Claude fixture with 10 turns is collected. The file is cut back to the lines of its first 8 turns; a run uploads nothing (`turn_count` stays 10). The original 10-turn file is restored and 2 turns appended; a run → `turn_count` 12, the last two turns are the appended texts, and no seq is duplicated.
    - `one_record_larger_than_a_batch_is_split` [R2]: an OpenCode assistant message with 300 tool parts (600 tool turns), and a Claude user line with 20 `tool_result` blocks of 60 000 bytes (over 1 MiB). Every turn arrives once and in order: for each session, `session_turns` has exactly `turn_count` rows, seq `0..turn_count`, with the fixture texts. The Claude line is written with `append_raw` (C12); the OpenCode message with `opencode_session` (300 `ToolCall`/`ToolResult` pairs form one assistant message with 300 `tool` parts).
    - `private_block_split_across_lines_and_runs_is_removed` [AC4]: with `append_raw`, a Claude assistant message `m1` is written as a text line `before <private>alpha` and a `tool_use` line; a run uploads `before ` only. Then a third `m1` text line `beta</private> after` is appended; the next run uploads ` after` only. No turn on the server contains `alpha`, `beta` or the tool input.
    - `run_report_with_many_unknown_sessions_is_stored`: 21 OMP fixtures with `version: 4` → exit 0; `collect_runs()` has 20 samples and `unknown_format: 21` for `omp`.
    - `claude_session_upgraded_mid_file_waits_at_the_new_version` [D8]: a Claude fixture with 3 turns at `2.1.337` is collected; 2 lines with `version` `3.0.0` are appended → the run uploads nothing new, prints `1 sessions in unknown format`, and the run report lists it. The positions row still has the old offset.
    - `private_key_split_across_lines_is_removed` [AC4]: with `append_raw`, Claude assistant message `m2` has a text line ending in `-----BEGIN PRIVATE KEY-----`, a text line with `MIIEvQIBADANBg…`, and a line with `-----END PRIVATE KEY----- done`; between runs the file is cut after the second line. No turn on the server contains `MIIEvQ`; one contains `[redacted private-key]`, and ` done` arrives.
    - `long_session_is_read_in_chunks` [R2]: a Claude fixture with 2 100 turns → all 2 100 arrive once, in order.
    - `failed_run_shows_in_status_until_the_next_run` [R7]: after one good run, `server.stop()`, append a turn, `ck collect` → exit 2; the state DB holds an undelivered `failed` report. `server.restart()`; `ck status` prints `collect (this machine): last run <T> failed: cannot reach ck server at <url>…; not reported to the server: cannot reach ck server at <url>…`, and `--json` has `collection.local_run.result == "failed"`. `ck collect` → exit 0; `ck status` has no such line, `local_run` is `null`, and the server's run for `test-device` is `ok`.
    - `report_post_failure_is_kept_locally` [R7]: after a good run, `server.stop()` and run `ck collect` with nothing new, so no upload is attempted and the report is `ok` → exit 2 with `cannot report the run to the server`. After `server.restart()`, `ck status` prints `collect (this machine): last run <T> ok; not reported to the server: cannot reach ck server at <url>…`, and `collection.local_run.delivery_error` is set.
    - `gap_beyond_the_first_chunk_recovers` [R2]: a Claude fixture with 4 500 turns is collected. The test simulates a restored server with a raw `rusqlite::Connection::open(server.db_path())`, as `tests/server_api.rs:294` does (`Store` has no SQL access): it deletes `session_turns` with `seq >= 3000` and sets `turn_count = 3000`. Two turns are appended; a run → `turn_count` 4 502; seqs `0..4502` are each present once, and seqs 3000–4501 hold the fixture texts.
    - `child_without_its_parent_waits` [R4]: a Claude subagent file whose parent `<sid>.jsonl` does not exist → not uploaded, `1 with unknown parent`. After the parent file is written, the next run uploads both.
    - `codex_subagent_without_a_parent_id_is_not_collected` [R4, AC5]: a Codex file written with `append_raw` under `home/.codex/sessions/2026/12/08/`: a `session_meta` line with `source` `{"subagent":{"other":"guardian"}}`, no `parent_thread_id` (absent in one file, `null` in a second), an ordinary cwd under `home/other`, then one `response_item` user message. A run uploads neither, prints `2 with unknown parent`, and saves no position for them.
    - `worktree_of_a_deep_repo_counts_for_include` [AC4a]: config `include = ["~/code"]`; repo `~/code/a/b/c/d/deep` (depth 5) with worktree `~/elsewhere/deep-wt`; a Codex session in the worktree is collected with the repo identity.
- Change: `src/collect/mod.rs` (`RunOptions`, `RunSummary`, `run`, `next_quarter_hour`, `checkpoint`, `run_report`; C9); `src/cli/read_commands.rs` and `src/cli/mod.rs` (`status` takes the local undelivered run, C10); `docs/json.md` (`collection.local_run` with `delivery_error`, the `failed` result) in the same commit, so `documented_json_fields_appear_in_docs` stays green; `src/cli/mod.rs` (`Command::Collect { #[arg(long)] history: bool, #[arg(long = "dry-run")] dry_run: bool }` dispatched to `collect_commands::collect`); `src/cli/collect_commands.rs` (new; `collect` per C10).
- Verify: `cargo test -j 2 --test collect -- --test-threads=2` → green; then the suite.

### S9 — `ck setup`, the timer, and status after collection [AC6, AC7, AC8, R6]
- Tests first:
  - `src/setup.rs` — `upsert_appends_after_the_original_bytes` (empty file, file ending in `\n`, file without a final `\n`: the result starts with the original bytes); `upsert_is_unchanged_when_the_block_matches`; `upsert_replaces_an_outdated_block_in_place` (text before and after unchanged); `upsert_refuses_bad_marker_counts` (two blocks, a begin without an end, an orphan end, two ends after one begin, an end before the begin: each `Err`); `unit_files_have_the_exact_text` (with `CK_CONFIG` and one XDG entry); `unit_values_systemd_would_expand_are_refused` (whitespace, `"`, `\`, `%` and `$` in the exe path or a value); `write_file_keeps_symlink_and_mode` (a symlinked target stays a symlink; mode 0o640 kept; `Some(0o600)` applied).
  - `tests/setup.rs` (new; `CollectHome` with `.claude/`, `.codex/`, `.omp/agent/` and `config/opencode/` created, each instruction file seeded with distinct content unless noted, plus `.claude/settings.json`, `.codex/config.toml` and `.omp/agent/config.yml`; the token piped on stdin):
    - `setup_twice_leaves_one_block_and_the_rest_identical` [AC7, Must not change]. `CLAUDE.md` ends in `\n`, `.codex/AGENTS.md` has no final `\n`, `.omp/agent/AGENTS.md` is absent, and the OpenCode file is present. After `ck setup --server <url>`, each file starts with its original bytes and contains exactly one begin and one end marker. A second run leaves every file byte-identical (content and mtime) and prints `block unchanged` four times. `settings.json`, `config.toml` and `config.yml` are byte-identical to their seeds.
    - `setup_registers_server_and_token_and_keeps_other_config` [R6]. A seeded `config.toml` holds `[collect]` with a comment. Afterwards the file has `server` and `token` equal to the inputs, keeps the comment and table, and has mode 0600. `ck status` run through `ck_plain`, with no `CK_*` set, exits 0.
    - `setup_narrows_an_existing_config_to_0600` [R6]: the config already holds the same server and token at mode 0644 → `config: unchanged`, `config: permissions set to 0600`, mode 0600, content byte-identical.
    - `timer_uses_the_config_path_setup_used` [R6]: setup runs from `home` with the relative `CK_CONFIG=custom/ck.toml`. The service has `UnsetEnvironment=CK_SERVER CK_TOKEN`, `Environment="CK_CONFIG=<home>/custom/ck.toml"`, `Environment="XDG_CONFIG_HOME=<home>/config"`, `Environment="XDG_DATA_HOME=<home>/data"` and `Environment="XDG_STATE_HOME=<home>/.local/state"`. `run_unit` with conflicting manager variables `CK_SERVER=<free_port_url>`, `CK_TOKEN=wrong`, `XDG_STATE_HOME=<home>/other-state` and `XDG_DATA_HOME=<home>/other-data` exits 0; the server gets a run report from `test-device`, and the state DB used is `home/.local/state/ck/collect.db` (its positions grew), while `home/other-state` was never created.
    - `setup_installs_the_timer_through_systemctl` [R6]: `config/systemd/user/ck-collect.service` and `.timer` have the C11 text with `ExecStart="<CARGO_BIN_EXE_ck>" collect`. The stub log is `--user daemon-reload` then `--user enable --now ck-collect.timer`. On a second run the log gains only `--user enable --now ck-collect.timer`.
    - `setup_keeps_the_setup_time_on_rerun` [R5]: the second run prints the same `setup time:` value with ` (kept)`.
    - `setup_with_unreachable_server_writes_nothing`: `--server <free_port_url>` → exit 2 naming the URL; no config file, no block, no unit and no stub call.
    - `setup_without_a_token_exits_2`: no stdin → `no device token given`; nothing is written.
    - `setup_skips_missing_harnesses`: without `.omp/agent`, it prints `omp: not installed; skipped` and creates no `.omp`.
    - `setup_with_failing_systemctl_exits_2`: `set_systemctl_exit(1)` → exit 2 with `cannot enable the collection timer`.
    - `timer_run_after_setup_skips_an_older_session` [AC6]: `ck setup` first; one Claude fixture starts on 2026-01-01 and one at now + 2 s. Running the unit through `run_unit(&[])` (C12) uploads only the newer session. `ck collect --history --dry-run` lists the older one and uploads nothing; `ck collect --history` uploads it.
    - `status_shows_per_harness_counts_and_last_and_next_run` [AC8]: after setup and a run with one fixture per harness (each starting at now + 2 s, so after `setup_at`), `ck status` has `sessions: 4 total; claude 1, codex 1, omp 1, opencode 1` and a line `collect test-device: last run <T> ok, 4 sessions, <n> turns; next run <N>`. `<N>` is `next_quarter_hour(finished_at)` of that run, read from `--json`, and `--json` has `collection.runs[0].next_run_at == N`. An unknown-format OMP fixture added to a second run shows `  unknown format: omp 1 sessions`.
    - `status_with_a_run_documents_every_key`: every object key of `ck status --json` after a run, including those under `collection.runs[0]` and `collection.local_run`, appears in `docs/json.md` as `` `key` ``.
- Change: `Cargo.toml` adds `toml_edit` (C2); `src/lib.rs` `pub mod setup;`; `src/setup.rs` (new, C11); `src/cli/mod.rs` (`Command::Setup { #[arg(long)] server: Option<String> }`); `src/cli/collect_commands.rs` (`setup` per C11); `docs/json.md` (the run keys, if S2 left any undocumented).
- Verify: `cargo test -j 2 --test setup -- --test-threads=2` and `cargo test -j 2 --lib setup -- --test-threads=2` → green; then the suite.

### S10 — README and release check [support]
- Check (docs and build; no failing test possible): `README.md` gains:
  - `## Collect sessions`: `ck setup --server <url>` with the token piped from `ck device add`; what setup changes (config, instruction blocks, `ck-collect.timer`); `ck collect`, `--history`, `--dry-run`.
  - The `[collect]` `include`/`exclude` keys with the built-in excludes.
  - The `<private>` tag and the secret markers.
  - The OMP instruction path, and that a harness major-version upgrade can pause its collection until ck is updated (`ck status` shows it).
  - Exit codes for collect and setup.
- `docs/json.md` documents every key of `ck status --json`.
- Verify:
  - `cargo build --release -j 2` → `target/release/ck --version` prints `ck 0.1.0`.
  - Release smoke inside `unshare -Urpf --mount-proc` with a temp HOME outside `/tmp` (under `target/`), a stub `systemctl` on PATH and an empty environment except PATH/HOME:
    - `ck device add smoke --db $D/ck.db`; `ck serve --db $D/ck.db --listen 127.0.0.1:0` in the background.
    - `printf '%s\n' "$TOKEN" | ck setup --server <url>` → exit 0.
    - A hand-written Claude fixture (two lines) under `$HOME/.claude/projects/x/`; `ck collect` → `uploaded 1 sessions, 2 turns`; `ck status` shows the run.
    - Stop the server with `kill -TERM <pid>`, using the positive pid only.
  - The suite → clean.

## Risks
- A harness changes its record shapes without a version bump. Its turns then show up as malformed counts or missing authors. Mitigation: readers whitelist record types (unknown types are ignored, never uploaded), and malformed counts are visible in `ck status`. A major version bump is skipped and reported (D8). That also pauses collection after a harmless major upgrade until the constant is raised; README says so.
- The OMP global instruction path `~/.omp/agent/AGENTS.md` comes from strings in the omp binary (scout, moderate confidence). If OMP does not load it, the block is inert there but harmless. Open item for the owner to confirm.
- Secret redaction is pattern-based. A secret with an unusual shape can pass, and harmless values can be redacted (e.g. `token_count: 12345678`). The patterns are one table (C6) with tests for both directions. Private text the assistant echoes outside `<private>` tags is not caught. Tool inputs are written unescaped (C5), so their quotes, tabs and newlines are real characters. Quotes escaped once (`\"`, as in escaped JSON in tool output) count as quotes (C6); other escapes in tool output (`\t`, `\n`, `\u0009`) are matched as written, so a secret separated from its name only by such an escape can pass; JSON escaped twice (`\\\"`) is matched as written, so a quoted password inside it can pass.
- A turn over 64 KiB is split into several turns (D12). Nothing is lost, but `extraction-worker` sees one huge tool output as consecutive `tool` turns.
- A JSONL line over 8 MiB is parsed straight from the file (C5), so a large line costs only the text it keeps. A text field itself many megabytes long is still held whole, because it is collected.
- The include-root walk (D10) reads every directory under the include roots except dependency and build trees, at most once per run and only when a session outside the roots needs it. On a very large tree it stops at 200 000 directories with a visible error.
- The first `--history` run on the owner's machine uploads thousands of sessions. Positions are saved after every acknowledged batch, so an interrupted run resumes; the lock prevents a timer run from overlapping it.
- Sessions in deleted worktrees outside include roots, and Claude or OMP sessions whose cwd is gone, get no repo identity (D10). They are stored with `repo: null` and are still collected when their path is under an include root.
- Server disk use grows with transcripts until `extraction-worker` adds the 30-day retention. `turn_count` is a counter, so that deletion never reopens turn numbers (D2).
- A checkout under `/tmp` would put the test homes under `/tmp`, which is excluded by default. Tests use `CARGO_TARGET_TMPDIR`, so only a target dir under `/tmp` is affected.
- Tests start real `ck serve` processes and run `git`; the side effects and their sandboxing are listed under Tests, with the S8 config probe.
- First build downloads `regex` and `toml_edit`, so the worker needs crates.io access once.
- A DeepSeek worker may stub or weaken a test to pass. Every Step names its tests; the check reruns the suite and reads the diff.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S5 (`root_session_turns_in_order_with_authors`, Codex and OMP order tests), S6 (`reads_user_text_and_assistant_parts_in_order`), S8 (`collects_each_harness_into_normalized_form`) |
| AC2 | S1 (`resent_turns_are_stored_once`, `overlapping_upload_stores_only_new_turns`), S2 (`upload_twice_stores_turns_once`), S8 (`rerun_uploads_nothing_and_appended_turns_once`, `checkpoint_moves_only_past_fully_acknowledged_records`, `shrunken_file_is_renumbered_from_zero`, `one_record_larger_than_a_batch_is_split`) |
| AC3 | S1 (`resent_turns_are_stored_once`), S8 (`stopped_server_exits_2_and_loses_nothing`, `gap_beyond_the_first_chunk_recovers`) |
| AC4a | S7 (`decision_table`, `worktree_outside_include_root_has_the_repo_identity`, `repos_under_finds_every_repo_and_skips_dependency_trees`), S8 (`include_root_collects_repo_and_worktree_only`, `worktree_of_a_deep_repo_counts_for_include`) |
| AC4 | S3 (privacy unit tests, `escaped_quotes_are_redacted`, `private_tag_and_escaped_password_in_one_string`, `unescaped_tool_input_is_redacted`), S5 (`tool_input_text_writes_strings_unescaped`, `function_call_arguments_are_parsed_and_written_unescaped`), S7 (`decision_table` excluded repo, `symlinked_roots_match_both_forms`, `unknown_format_parent_still_excludes_its_child`), S8 (`private_text_excluded_repo_and_keys_never_reach_the_server`, `private_block_split_across_lines_and_runs_is_removed`, `private_key_split_across_lines_is_removed`) |
| AC5 | S7 (`decision_table` job dir and child, `ancestry_has_no_depth_limit`, `missing_parent_or_cycle_is_unresolved`), S8 (`job_directory_sessions_and_children_are_skipped`, `child_without_its_parent_waits`, `codex_subagent_without_a_parent_id_is_not_collected`) |
| AC6 | S4 (`setup_at_is_recorded_once`), S7 (`decision_table` time rows), S8 (`scheduled_run_skips_sessions_before_setup_and_history_collects_them`), S9 (`timer_run_after_setup_skips_an_older_session`) |
| AC7 | S9 (`setup_twice_leaves_one_block_and_the_rest_identical`, `upsert_*` unit tests) |
| AC8 | S2 (`run_report_is_stored_and_shown_in_status`, `collection_text_*`), S8 (`failed_run_shows_in_status_until_the_next_run`, `report_post_failure_is_kept_locally`), S9 (`status_shows_per_harness_counts_and_last_and_next_run`) |
| R1 reads OpenCode without blocking it | S6 (`reads_while_a_writer_holds_a_transaction`, `reading_leaves_the_database_unchanged`), S8 (`opencode_is_read_while_a_writer_is_open`) |
| R6 registers server URL and token, installs the timer | S9 (`setup_registers_server_and_token_and_keeps_other_config`, `setup_narrows_an_existing_config_to_0600`, `setup_installs_the_timer_through_systemctl`, `timer_uses_the_config_path_setup_used`) |
| R7 server stores turns as pending extraction and lists them | S1 (`list_sessions_pending_and_all`), S2 (`pending_sessions_are_listed`) |
| Edge: file still being written | S5 (`reads_only_complete_lines`, `read_stops_after_a_chunk`), S6 (`incomplete_last_assistant_waits`), S8 (`partial_line_waits_for_the_next_run`) |
| Edge: malformed line or record | S5 (`malformed_line_is_counted_and_skipped`, `large_mixed_line_keeps_its_text`), S8 (`malformed_record_is_counted_and_the_rest_collected`) |
| Edge: server unreachable → exit 2, nothing lost | S8 (`stopped_server_exits_2_and_loses_nothing`), S9 (`setup_with_unreachable_server_writes_nothing`) |
| Edge: harness not installed → zero sessions | S6 (`missing_database_is_not_installed`), S8 (`missing_harnesses_report_zero_sessions`, `collect_sees_only_the_test_home`) |
| Edge: unknown future format → skipped, shown in `ck status` | S5, S6, S8 (`unknown_format_session_is_skipped_and_reported`, `claude_session_upgraded_mid_file_waits_at_the_new_version`, `run_report_with_many_unknown_sessions_is_stored`, `run_report_caps_samples_and_error_lengths`), S9 (`status_shows_per_harness_counts_and_last_and_next_run`) |
| Must not change: harness instruction files and configs outside the block | S9 (`setup_twice_leaves_one_block_and_the_rest_identical`) |
| Must not change: core-server contracts (record IDs, exit codes, device-token auth) | every Step runs the full core suite; S1 (`version_1_database_upgrades_in_place`), S2 (`session_routes_require_a_device_token`, existing `status_text_and_json`, `documented_json_fields_appear_in_docs`), S8 and S9 exit-code tests |

## Changes after build
Made in `check` (2026-12-08), each a `check:` commit; the contract above stands except where a line says so.
- C9 `checkpoint`: when every turn of a read is covered, the offset is the read's end also for a read with no records (only malformed or ignored records). Before, such a read never advanced: an OpenCode chunk of 500 malformed messages stalled the session for good, and ignored trailing lines were re-read every run.
- C9 step 7: a failed position write no longer returns before the report. It ends the run like a client failure (`aborted`, result `failed`, the message first in `errors`), and the session in progress is counted before the run stops.
- C9 step 7 / C10: a failed report post no longer makes `run` return `Err`. `run` returns the summary with `aborted` set to `cannot report the run to the server: <message>` (after any earlier abort message), so `ck collect` prints the summary lines and then that error, exit 2. Replaces build-report deviation 2.
- C7 `Identities`: the per-run cache holds only the file-system detection for a cwd; each header's `repo_hint` is applied per session. A cached hint (or a cached `None`) could otherwise give another session at the same cwd the wrong identity and slip past an excluded repo.
- D8 / C5: a record that does not parse is first read for its version alone (Claude `version`, Codex `session_meta` `payload.cli_version`, OMP `session` `version`). Above the known version it stops the read as unknown format instead of being skipped as malformed, so a newer format that also changed its shape is never consumed.
- D6 / C5 Codex: only `user` and `assistant` messages give turns; `developer`, `system` and any other role give none.
- D6 / C5 OMP: a user message is `user` only when `attribution` is absent or `"user"`; any other attribution, like `"agent"`, is `assistant`.
- D7 / C5 OMP: a child directory is matched to its root by its full name (a root stem can contain dots), and a root with a readable header in an unknown format is still its children's parent.
- C9 step 2: Claude and OMP discovery keep an I/O error below the store root (other than a directory removed meanwhile) as the harness error, so the run is `partial` instead of silently missing those sessions.
- C5 malformed counts: also an OMP `user`/`assistant`/`toolResult` message without `content`, a Codex tool output without `output`, and an OpenCode part whose data is not JSON (the message's other parts are still read).
- C5 OpenCode: a part's turns take the part's `time_created`; message-level content keeps the message's.
- D17 / C11 `write_file`: a symlink whose target is missing is refused (`… is a symlink to a missing file; fix the link by hand`, exit 2) instead of being replaced by a regular file; other `canonicalize` errors are returned.
- C8 `record_setup(at) -> Result<Timestamp, String>`: a failed insert or read-back is an error, and `ck setup` exits 2 instead of installing the timer without a setup time.
- R3 / C6 `PrivateScan`: the marker pattern is `-----(?:BEGIN|END) [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----`, so an armored PGP private key is redacted like the others.
- D20 test isolation: the eight `collect::scope` unit tests that reach production `git` (through `Identities` or `repos_under`) rerun themselves as a child test process with a cleared environment (PATH, a temporary HOME, `GIT_CONFIG_NOSYSTEM=1`), so the developer's git configuration is never read; the parent fails unless the child reports `1 passed`.
- Cleanup: `collect/mod.rs` imports moved to the top and its two unused `#[allow(dead_code)]` helpers removed; `output::collection_text` lost a needless `mut` and two `shrink_to_fit` calls.
- Tests added: `checkpoint_moves_only_past_fully_acknowledged_records` (empty read), `repo_hint_is_never_shared_between_sessions_of_one_cwd`, `newer_version_with_a_changed_shape_stops_the_read` (Claude), `later_session_meta_with_a_changed_shape_stops_the_read`, `system_and_other_roles_are_not_user_turns` (Codex), `unknown_attribution_is_not_user`, `child_of_a_dotted_root_name_finds_its_parent`, `unknown_format_root_is_still_the_parent_of_its_child` (OMP), `malformed_part_is_counted_and_the_rest_read` and part times in `reads_user_text_and_assistant_parts_in_order` (OpenCode), `token_rows_are_redacted` (the GitHub, Slack, Google, Stripe and JWT rows S3 promised), `pgp_private_key_block_is_redacted`, `write_file_refuses_a_dangling_symlink`, `failed_setup_write_is_an_error`. Strengthened: `one_record_larger_than_a_batch_is_split` checks the Claude record's 20 texts in order; `report_post_failure_is_kept_locally` checks the summary is printed; `status_with_a_run_documents_every_key` runs with a populated `collection.local_run`.

## Review round 1 — 2026-12-07
Codex `sol` (high, read-only). 11 Major, 4 Minor. Accepted 14, accepted 1 in part, pushed back on 0.
- Privacy state reset at block and record boundaries (Major) → accepted. The `<private>` depth now carries across the turns and records of one source message and is saved with the checkpoint (D12, C5 `SourceRecord.message`, C6 `PrivateScan`, C8 `carry_*`). Tests: S3 `private_depth_carries_between_calls`, S8 `private_block_split_across_lines_and_runs_is_removed`.
- Braced and doubled-quote connection-string passwords leaked (Major) → accepted. The pattern now handles `{…}` with `}}`, `"…"` with `""` and `'…'` with `''`; re-probed against `regex` 1.13.2, still idempotent (C6, S3).
- Lexical paths missed symlinks and `..` (Major) → accepted. Roots and cwds are compared as written and canonicalized; config rejects `.`/`..` (D9, C7 `PathForms`, C8). Test: S7 `symlinked_roots_match_both_forms`.
- Ancestry failed open (10-link cap, missing parent = root) (Major) → accepted. No depth cap, a cycle check, unknown-format headers kept for ancestry, unresolved parent → skipped and retried (D7, C5 `unknown_headers`, C7 `ancestors`, `SkipCounts.unresolved_parent`).
- A shrunken file was renumbered from the old count (Major) → accepted. It restarts at `Position::start` (D4, C9). Test: S8 `shrunken_file_is_renumbered_from_zero`.
- Record-boundary batching could exceed the upload limits (Major) → accepted. Batches may split records; the checkpoint moves past a record only when all its turns are acknowledged (D4, D13, C9 `checkpoint`).
- The run report could exceed its own server limits (Major) → accepted. The client sends the first 20 samples and the first 10 errors of at most 500 bytes, with full counts (C9 step 7).
- The timer could read a different config, state and job directory than setup (Major) → accepted. The service carries `CK_CONFIG` and the XDG variables set during setup (D16, C11); `run_unit` runs it with the unit's environment only (C12, S9 `timer_uses_the_config_path_setup_used`).
- The include walk narrowed R3a (depth 4, hidden, nested) (Major) → accepted. No depth limit; hidden and nested repos are found; only dependency and build trees and symlinks are skipped; a visible 200 000-directory stop (D10, C7, S7, S8 `worktree_of_a_deep_repo_counts_for_include`).
- The token was written before chmod (Major) → accepted. The temp file is created `0600`, and an existing config is narrowed to `0600` (D15, C11, S9).
- Lossy limits need owner approval (Major, escalation) → accepted in part. The 64 KiB turn cap became a lossless split into consecutive turns (D12), so no text is dropped and no product call remains there. Pushed back on the 64 MiB line guard: it is a client memory safeguard against lines that in practice only inline base64 images reach, and images are dropped by the normalized form anyway (scout: Claude `image {source}` blocks). It is now counted as `oversize`, not mislabeled `malformed`, and shown in `ck status`; listed as an open item, not a brief question.
- Next run computed from the run start (Minor) → accepted; computed from `finished_at` (D16, C9).
- Marker validation incomplete (Minor) → accepted; both markers counted first (C11, S9 `upsert_refuses_bad_marker_counts`).
- A 4 097-byte cwd cannot be a directory name (Minor) → accepted; the fixture cuts the directory name to 200 bytes (C12).
- The block misstated exit code 2 (Minor) → accepted; it now says `ck` failed and to report the message (C11).
- Also fixed while editing: `$` is refused in unit values, because systemd expands it in `ExecStart`.

## Review round 2 — 2026-12-08
Codex `sol` (high, read-only). 4 Major (1 new on private keys, 2 repeats, 1 new on versions), 1 Minor. All accepted; the round 1 push-back on the line guard is conceded.
- Private-key bodies split across turns escaped redaction (Major, NEW) → accepted. PEM begin/end moved from the regex table into `PrivateScan` (`in_key`), carried per message and saved with the checkpoint (D12, C6, C8 `carry_in_key`). Tests: S3 `private_key_carries_between_calls`, S8 `private_key_split_across_lines_is_removed`. Scanner regex probed (`regex` 1.13.2).
- A deleted cwd reached through a symlink missed the resolved form (Major, REPEAT) → accepted. The resolved form canonicalizes the nearest existing ancestor and appends the rest (D9, C7). Test: S7 `symlinked_roots_match_both_forms` (deleted child).
- Skipping lines over 64 MiB loses text in mixed image and text messages (Major, REPEAT; push-back conceded) → accepted. Readers parse into typed structs that declare only the fields they use, so serde skips image data without keeping it. Lines over 8 MiB are parsed straight from the file. No record is skipped for size, and the `oversize` count is gone (C5, C4, C10, Risks). Tests: S5 `long_line_is_returned_as_a_range`, `large_line_parses_from_the_file`, `large_mixed_line_keeps_its_text`.
- The Claude version was checked only on the header (Major, NEW) → accepted. Every Claude line and any later Codex `session_meta` is checked, and the read stops before a newer record with a retryable checkpoint (D8, C5, C9). Tests: S5 `newer_version_on_a_later_line_stops_the_read`, S8 `claude_session_upgraded_mid_file_waits_at_the_new_version`.
- A relative `CK_CONFIG` was stored in the unit as is (Minor) → accepted. `LocalPaths::resolve` makes it absolute against the current directory and refuses a relative HOME or XDG value (C8, C10). Tests: S4 `local_paths_make_ck_config_absolute`, S9 `timer_uses_the_config_path_setup_used` (relative path; unit run from `/`).
- Also added: when the server answers with a `turn_count` past the next batch, the client skips ahead (C9).

## Review round 3 — 2026-12-08
Codex `sol` (high, read-only). 5 Major (4 new, 1 repeat). All accepted.
- JSON authorization headers in tool inputs escaped redaction (Major, NEW) → accepted. The header pattern now allows a quoted name and value and covers `Bearer`, `Basic` and `Token` (C6); probed with `regex` 1.13.2, idempotent, and prose like "bearer token" kept. Tests: S3 `secret_table`, S8 `private_text_excluded_repo_and_keys_never_reach_the_server` (JSON header in a tool input).
- The timer still inherited `CK_SERVER`/`CK_TOKEN` and unset XDG values from the user manager (Major, REPEAT) → accepted. The service has `UnsetEnvironment=CK_SERVER CK_TOKEN` and pins all three XDG directories to their effective values (D16, C11). `run_unit` now applies simulated manager variables before the unit's (C12). Test: S9 `timer_uses_the_config_path_setup_used`.
- Git's upward search let a repo above the include root claim a deleted cwd (Major, NEW) → accepted. The fallback identity counts only when `rev-parse --show-toplevel` is under the same include root (D10, C7). Test: S7 `deleted_dir_under_an_include_root_ignores_a_repo_above_it`.
- The JSONL helper held every ordinary line of a session (Major, NEW) → accepted. `JsonlReader` returns one line at a time and readers drop each line after parsing. Reads stop after 2 000 turns (or 500 OpenCode messages) and continue from the checkpoint (C5, C9). Tests: S5 `read_stops_after_a_chunk`, S8 `long_session_is_read_in_chunks`.
- An aborted run vanished from status (Major, NEW) → accepted. `failed` result; every run stores its report locally first, posts it once, and `ck status` shows an undelivered local run on that machine. With the server unreachable, status keeps the core exit-2 message (D14, C4, C8 `last_run`, C9 step 7, C10). Test: S8 `failed_run_shows_in_status_until_the_next_run`.

## Review round 4 — 2026-12-08
Codex `sol` (high, read-only). 1 Major, 2 Minor, all new. All accepted. That is the default cap of 4 rounds, and a Major buys no extra round, so these fixes are unconfirmed.
- Gap recovery could stall when the server's count lies beyond the first read chunk (Major, NEW) → accepted. C9 now tracks `known` (the server's confirmed count: the saved turns, then each answer's `turn_count`), sends only turns at or past it, and moves the checkpoint after every chunk, including chunks with nothing to send. A gap sets `known` to the server's count and rereads from the start chunk by chunk. Test: S8 `gap_beyond_the_first_chunk_recovers`.
- A failed report post left no local diagnostic (Minor) → accepted. `last_run.delivery_error` and `mark_undelivered`; the status line and `collection.local_run.delivery_error` show it; the exit-2 message is defined (C8, C9 step 7, C10). Test: S8 `report_post_failure_is_kept_locally`.
- The large-record test named the wrong fixture writer for OpenCode (Minor) → accepted; Claude uses `append_raw`, OpenCode uses `opencode_session` (S8).

## Review round 5 — 2026-12-08
Codex `sol` (high, read-only), the confirming round run as a gate-target. The round 4 fixes held: `known` survives chunk boundaries, gap answers bypass checkpointing, delivery failures stay visible locally, and the S8 fixture writers are right. 2 Major (1 new, 1 repeat). Both accepted.
- Before the round (own review): C1 `status` takes `(report, delivery error)`; C10 defines the local line when no delivery error was recorded and lists the report-post failure among collect's exit-2 causes; C9 says `known` carries across chunks, and that a gap answer is checked first, saves no checkpoint and drops the current read's records; S8 `gap_beyond_the_first_chunk_recovers` edits the server DB through a raw `rusqlite::Connection` on `server.db_path()` (as `tests/server_api.rs:294` does), because `Store` has no SQL access.
- JSON escaping let quoted passwords in tool inputs escape redaction (Major, NEW) → accepted. Readers now redact each string value of an object tool input before serializing it (`privacy::redact_json_strings`), and parse a Codex `function_call.arguments` JSON string the same way. A string holding a `<private>` tag or a key marker is left to the turn-level scan, so this early pass never consumes a tag. The turn text is still cleaned whole (key-named secrets). (D12, C5, C6, C1.) Tests: S3 `json_string_values_are_redacted_before_escaping`, `json_string_with_a_private_tag_is_left_for_the_scan`; S5 `function_call_arguments_are_redacted_per_string` and `tool_input_strings_are_redacted_before_serializing` (Claude, OMP); S6 likewise (OpenCode); S8 privacy test gains an object input with `Password=\"quokka7;wombat9\"` and `DB_PASSWORD=\"numbat42x\"`. Risks names the residual: text a tool already stored JSON-escaped is matched as written.
- A known child without a parent ID was walked as a root (Major, REPEAT) → accepted. A header with `child: true` and no `parent` (a Codex `source.subagent` without `parent_thread_id`, an OMP child whose root has no readable header) is `UnresolvedParent` wherever it appears in the chain (D7, C5 OMP row, C7 `ancestors`). The Codex fixture writer uses the subagent source only with a parent; `append_raw` creates missing files. Tests: S5 `subagent_source_without_parent_thread_id_is_a_child_without_parent`; S7 `missing_parent_or_cycle_is_unresolved` (self and intermediate ancestor); S8 `codex_subagent_without_a_parent_id_is_not_collected`.

status: in-progress

## Review round 6 — 2026-12-08
Codex `sol` (high, read-only). 1 Major (REPEAT), accepted. Codex confirmed the parentless-child fix (D7/C5/C7, intermediate ancestors included) and found the migration and routes fit the checkout.
- The round 5 per-string pass skipped any string that held a `<private>` tag, so a quoted password in that same string was still serialized as `\"…\"` and leaked (Major, REPEAT) → accepted, with a different fix from Codex's (keeping tool inputs structured until the message-aware pass). Round 5 had offered escape-aware patterns as an equal alternative, and they are simpler and wider. `redact_json_strings` and the reader-side pass are removed. The authorization, connection-string and assigned-secret rows of C6 now accept the JSON-escaped quote `\"` wherever they accept `"`. The one turn-level order (scan, then redact) holds for tool inputs and for escaped JSON in tool output alike. Probed in a scratch crate (`regex` 1.13.2): every existing S3 table row gives the same output, the escaped forms are redacted, a second pass changes nothing, and Codex's combined example (`Password=\"quokka7;wombat9\";Note=<private>hidden</private>`) keeps neither password fragment nor `hidden`. (D12, C1, C5, C6, Risks.) Tests: S3 `escaped_quotes_are_redacted`, `private_tag_and_escaped_password_in_one_string`; the S8 privacy test's object input now also holds a private note next to the escaped password and asserts `Server=db` survives. The S5/S6 reader redaction tests from round 5 are removed, because readers no longer redact.
- Not confirmed by another Codex round: the caller capped this gate at rounds 5 and 6.

## Review round 7 — 2026-12-08
Codex `sol` (high, read-only). Round 6's fix confirmed: the combined password and private-tag example is redacted, and Codex conceded that keeping inputs structured is not needed for it. 1 Major (NEW), accepted.
- Removing round 5's reader pass let JSON-escaped whitespace through: a decoded tab after `Authorization:` became the two characters `\t` in compact JSON, which the patterns do not read as whitespace (Major, NEW) → accepted, fixed at the cause. Tool inputs are no longer written as compact JSON. `tool_input_text` (C5) writes the JSON layout with every string as its decoded text, unescaped, so tool inputs reach the privacy filter as real characters and need no escape-aware matching; a Codex `function_call.arguments` string is parsed first. The escape-aware quote handling of C6 stays for tool output. (D12, C5, C6, Risks.) Tests: S5 `tool_input_text_writes_strings_unescaped`, `function_call_arguments_are_parsed_and_written_unescaped`; S3 `unescaped_tool_input_is_redacted`; the S8 privacy test gains a tool input with real tabs around `Bearer`.

## Review round 8 — 2026-12-08
Codex `sol` (high, read-only).
- Round 8 confirmed the fix and found one Major (NEW): the S5 test expected the input's key order, but `serde_json::Value` without `preserve_order` sorts keys → accepted; the expected text now has sorted keys, and C5 states the order is `serde_json::Map`'s.

## Review round 9 — 2026-12-08
Codex `sol` (high, read-only). Round 8's fix confirmed; no new Blocker or Major. "Verdict: Safe to implement".
