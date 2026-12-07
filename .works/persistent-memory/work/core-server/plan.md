# Core server, store and agent CLI — plan

Status: ready
Contract: brief.md
Scout: .works/persistent-memory/scout-context-knowledge.md, .works/persistent-memory/work/core-server/scout-context-knowledge.md
Review: converged — first run 3 rounds; after the brief Q2/Q3 amendment, second run 3 rounds (4–6), sol high

## Approach
Create one Rust package `ck` (edition 2024, `rust-version = "1.100"`) with a library and the `ck` binary. The library holds every layer: a SQLite store (`rusqlite`, bundled SQLite with FTS5) that keeps full version snapshots plus a head row per record, an axum JSON API behind per-device bearer tokens, a blocking `ureq` client, and the clap CLI that formats agent-friendly text or `--json`. The client never starts tokio, so a client call is one process start, one optional `git remote -v`, and one HTTP request; only `ck serve` builds a runtime. Build bottom-up so each layer is tested before the next uses it: model, repo identity, store, search, devices, server, owner password, read commands, write commands, `ck edit`, release check (Step order S1–S6, S11, S7–S10; S11 was added after the first review and keeps its number). Integration tests drive the real binary (`env!("CARGO_BIN_EXE_ck")`) against a server on `127.0.0.1:0` with a temp database, and seed states the CLI cannot create yet (`conflict`, `archived`, session sources) through the library's `Store`.

Seams for later children, built here but only used by them: `Store::write_version` is the single write primitive with the base-version check (extraction merge, consolidation, web edits, import); migrations are an append-only list (C3); `Source` and `Action` are enums that gain variants; every JSON shape only gains fields (C6); routes live under `/api/v1` so the web view can own `/`; the reserved link type `conflicts_with` carries conflicts (D6); `OwnerGate::verify` checks the owner password server-side so the web view's login (`web-view` R1) reuses it.

The implementer is a DeepSeek worker: everything a Step needs is in the Contracts section (C1–C8) and the Step itself. One commit per Step.

## Decisions
- D1 — One package `ck` with `src/lib.rs` and `src/main.rs`; integration tests run the built binary and seed through `ck::store::Store` — one deliverable, no second consumer for a workspace split; rejected: a workspace with server/client/store crates.
- D2 — Client HTTP is synchronous `ureq` 3 with `default-features = false, features = ["json"]` (plain HTTP); tokio only runs inside `ck serve` — fast start, small binary, no C crypto build; rejected: `reqwest` (needs a runtime per call) and ureq's default `rustls` with aws-lc (C build, size). Consequence: server URLs are `http://` only; transport privacy comes from Tailscale (Risks).
- D3 — Server is axum 0.8 on a tokio multi-thread runtime with 2 workers; one `rusqlite::Connection` behind `std::sync::Mutex`, every store call inside `tokio::task::spawn_blocking` — one owner, tiny writes, simplest correct locking; rejected: a connection pool (no measured need; `hybrid-search` owns the latency target and can add a read pool behind the same `Store` API).
- D4 — Every version is a full snapshot (content, status, sources, outgoing links) in `record_versions`; `records` is the head used for filtering and ranking; restore copies an old snapshot as a new version — export/import history and consolidation revert need exact snapshots; rejected: storing diffs.
- D5 — Every mutation of an existing record carries `base_version`; `Store::write_version` re-reads the head inside a `BEGIN IMMEDIATE` transaction and returns `VersionConflict` unless it matches — check and write are one transaction, so a stale change is never applied (R3); rejected: check in the handler only.
- D6 — A `conflict` record's other side is its own record, linked by the reserved link type `conflicts_with` in either direction; `ck get` of a `conflict` record lists each linked side with body and sources (R8) — reuses records and links, each side keeps its own status and history; rejected: embedding the opposing claim inside one record.
- D7 — Sources are assigned by the server, never sent by clients: `ck add` and a changing `ck edit` add one `client` source per device (only if that device has none yet); `ck confirm` adds an `owner` source with the optional note. `Store` accepts any `Source` for later children and test seeding. The owner actions (`confirm`, `restore`) also need the owner password (R7, R10a; D23–D26), so a device token alone never adds owner evidence or restores a version; rejected: client-supplied sources.
- D8 — Client edit status rule (R7 "claims changed from a client are unverified"): a change to `kind`, `title`, `body`, `scope`, `valid_from` or `valid_until` sets `unverified`; an aliases-only change keeps the status — aliases are lookup keys, not claims; rejected: every change resets to `unverified`.
- D9 — Keyword search order (R5 after Q2, AC4a): exact ID, then exact title, then exact alias (each exact group ordered by scope rank — current repo 0, global 1, other repo 2 — then newest first); then keyword matches in two tiers, records matching all query terms (FTS5 AND) before records matching any term (FTS5 OR, only while fewer than `limit` results); inside a tier by boosted relevance `bm25(records_fts, 10.0, 8.0, 1.0) × (REPO_BOOST = 1.5 when the scope is the current repo, else 1.0)` ascending (FTS5 `bm25` is negative, so the boost moves a repo record up), ties by scope rank then newest. So a global record matching every term outranks a repo record sharing one term (tier), equally relevant records put the repo one first (boost), and a clearly stronger global match (e.g. a title hit against a single body hit) outranks a weaker repo match in the same tier. Rejected: scope-first ordering (superseded by Q2) and a single OR tier (`bm25` alone does not guarantee an all-terms match beats a one-term match). `hybrid-search` may retune `REPO_BOOST` with `ck eval`.
- D10 — The FTS index is a regular FTS5 table whose rowid is `records.seq` (an `INTEGER PRIMARY KEY`, stable across `VACUUM`), rewritten in the same transaction as each version — atomic and simple; rejected: external-content FTS with triggers (needs old values for deletes).
- D11 — Repo identity is computed on the client by running `git -C <cwd> remote -v` (applies `insteadOf`, works in subdirectories and worktrees); identity = `host/path` without scheme, user, port or trailing `.git`, with the host lowercased, and the path lowercased only on hosts known to treat paths case-insensitively (`github.com`, `gitlab.com`, `bitbucket.org`); other hosts keep path case, so two case-distinct repos on a case-sensitive server stay apart. The port is dropped because an SSH remote and an HTTPS remote of the same repo never share a port (R4 requires them equal). `origin` wins, else the only remote; several remotes without `origin`, a local path or a `file://` URL give no identity (global only, with a note) — one subprocess, no git library; rejected: `gix` (large), hand-parsing `.git/config` (worktrees, includes, `insteadOf`), and keeping ports (breaks SSH/HTTPS equality on self-hosted servers).
- D12 — Record IDs are 10 lowercase Crockford base32 characters (50 random bits from `getrandom`), unique index, regenerated on collision — short for agents to type and quote; rejected: ULID or UUID (26/36 characters).
- D13 — Device tokens are `ck_` + 52 base32 characters (260 bits), printed once; only the SHA-256 hex is stored; every request looks the hash up with no cache, so a revoke applies to the next request. `ck device add|revoke` open the server's database file directly on the server host — no bootstrap token; rejected: an HTTP admin endpoint.
- D14 — `ck serve` refuses to start with no configured listen address and refuses unspecified addresses (`0.0.0.0`, `::`, and IPv4-mapped `::ffff:0.0.0.0`, which a dual-stack socket would open on every IPv4 interface), naming the offending entry — R10 "never all interfaces"; rejected: falling back to loopback.
- D15 — "Not found" exits `1` for every command (unknown record ID or version in get, related, edit, confirm, restore, link; unknown device in revoke) — one rule for agents; rejected: exit `2` for write commands.
- D16 — `ck add` scopes to the current repo identity when one is found, else global (stderr names why); `--global` forces global; the printed line always shows the scope — repo-specific knowledge stays out of other repos by default; rejected: global by default.
- D17 — `ck get <id> --version <n>` (read-only) shows an earlier version so the owner can choose what to `ck restore` (R3); `--json` views carry `current_version`.
- D18 — `ck edit` writes the record as Markdown with TOML front matter between `+++` lines (the `toml` crate is already needed for config) and rejects unknown keys; rejected: YAML front matter (extra crate) and a hand parser.
- D19 — Timestamps are RFC 3339 UTC strings at second precision (`jiff` 1.1) in storage and JSON; validity input accepts RFC 3339 or `YYYY-MM-DD` (meaning `00:00:00Z`); a window bound displays as a date when its time is midnight UTC.
- D20 — Schema migrations are an ordered list of SQL strings applied by `PRAGMA user_version`, one transaction each, at every `Store::open`; a database newer than the binary is refused — later children append; rejected: a migration crate.
- D21 — The client checks record IDs against the ID format before any request; a malformed ID exits `1` "no record <id>" — no URL path encoding needed; rejected: percent-encoding path segments.
- D22 — Errors print one line on stderr: `ck: <message>`; errors from or about the server end with ` (server <url>)`; an unreachable server prints `ck: cannot reach ck server at <url>: <cause>` (R9). `--json` output is compact single-line JSON on stdout and is printed even when the exit code is `1` (search with no hits, related with no links).
- D23 — The owner password is hashed with Argon2id (`argon2` 0.6, default parameters m = 19 MiB, t = 2, p = 1, random salt, PHC string) and kept in a one-row `owner` table; `ck owner set-password` sets it on the server host by opening the database directly (like `ck device`, D13), typed twice at a terminal, 12 to 1024 characters; it replaces any earlier password and takes effect on the next request (no cache). Verification is server-side in `OwnerGate` (C5) so the web view's login reuses it; rejected: bcrypt or scrypt (Argon2id is the current first choice), and verifying on the client.
- D24 — Owner password entry uses `rpassword` 7.5, which opens `/dev/tty` for both prompt and input and never reads stdin, so no flag, environment variable or file can supply it (R7). Without a controlling terminal, opening `/dev/tty` fails (`ENXIO`) and the command exits 2 before any write request. The password travels in the JSON body of the confirm or restore request.
- D25 — Repeated wrong passwords are slowed by one in-memory counter in `OwnerGate` (one owner, so one counter across devices): the first 3 consecutive failures cost nothing extra; after failure f ≥ 4 every attempt is refused with `429` for min(2 s × 2^(f−4), 300 s) without being checked; a right password resets the counter. Checks are serialized: one `std::sync::Mutex<Throttle>` is taken with `try_lock` and held from the throttle check through the Argon2 verification to the counter update, all inside one `spawn_blocking` closure (which runs to completion even if the request is cancelled, so a failure is always counted); an attempt arriving while another check runs is refused with `429` without verification. So at most one Argon2 (19 MiB) runs at a time and concurrent guesses cannot slip past the counter. Rejected: sleeping inside the handler (holds connections and the client's timeout), per-device counters (an agent could rotate devices), and an async mutex released on cancellation.
- D26 — Tests type the password through a pseudo-terminal (`portable-pty`, dev-dependency), which makes the pty the child's controlling terminal; every other test child starts in a new session (`pre_exec` calling `libc::setsid()`, `libc` dev-dependency) so it has no terminal even when `cargo test` runs in one. The shipped binary has no test bypass.
- D27 — Debug builds compile `argon2` and `blake2` with `opt-level = 3`: measured on this machine, one verification takes 0.36 s unoptimized and 0.02 s optimized, which keeps the owner-action tests fast.

## Contracts

### C1 — Module layout
All paths are new.

| Path | Holds |
|---|---|
| `Cargo.toml`, `Cargo.lock`, `.gitignore` (`/target`) | package `ck` 0.1.0 (C2) |
| `src/main.rs` | `fn main() -> std::process::ExitCode { ck::cli::run() }` |
| `src/lib.rs` | `pub mod` for each module below (added in the Step that creates it) |
| `src/ids.rs` | `new_id`, `is_valid_id`, `new_token`, `token_hash` |
| `src/model.rs` | domain types and rules (C4) |
| `src/repo.rs` | `canonical_identity`, `is_repo_identity`, `normalize_remote`, `RepoContext`, `detect` |
| `src/store/mod.rs` | `Store`, `StoredRecord`, `WriteResult`, `StoreError`, `open`, `open_in_memory`, migration runner |
| `src/store/schema.rs` | `pub const MIGRATIONS: &[&str]` (C3) |
| `src/store/records.rs` | `impl Store`: create, get, get_version, write_version, record_view, view_of, related, counts |
| `src/store/search.rs` | `SearchParams`, `impl Store { search }` |
| `src/store/devices.rs` | `impl Store`: add_device, revoke_device, device_for_token |
| `src/store/owner.rs` | `impl Store`: set_owner_password_hash, owner_password_hash (S11) |
| `src/owner.rs` | `hash_password`, `verify_password`, `check_new_password` (Argon2id; S11) |
| `src/api.rs` | wire types shared by server and client (C5, C6) |
| `src/config.rs` | `ServerConfig`, `ClientConfig`, path resolution (C8) |
| `src/server/mod.rs` | `serve`, `router`, `AppState`, `Device`, `run_store`, `require_device`, `ApiError` |
| `src/server/routes.rs` | one handler per route (C5) |
| `src/server/owner.rs` | `OwnerGate`, `Throttle` (S11) |
| `src/client.rs` | `Client`, `ClientError` |
| `src/cli/mod.rs` | clap `Cli`, `Command`, `DeviceCommand`, `Failure`, `run` |
| `src/cli/server_commands.rs` | `serve`, `device add`, `device revoke`, `owner set-password` |
| `src/cli/password.rs` | `prompt_password` (terminal only; S11) |
| `src/cli/read_commands.rs` | `status`, `search`, `get`, `related` |
| `src/cli/write_commands.rs` | `add`, `confirm`, `restore`, `link` |
| `src/cli/edit.rs` | `edit`, `render_document`, `parse_document` |
| `src/cli/output.rs` | text formatting (C7) |
| `tests/common/mod.rs` | `#![allow(dead_code)]`; `TestServer`, `ck` runners, git and HTTP helpers |
| `tests/cli_basics.rs`, `tests/server_api.rs`, `tests/owner.rs`, `tests/cli_read.rs`, `tests/cli_write.rs`, `tests/cli_edit.rs` | integration tests per Step |
| `docs/json.md` | documented `--json` shapes, error body, exit codes |
| `README.md` | build, server setup, client config, commands |

### C2 — Dependencies
Versions verified 2026-12-07 (scout). Add each crate in the Step named, with exactly these specs.

| Crate | Spec | Step |
|---|---|---|
| clap | `{ version = "4.6.10", features = ["derive"] }` | S1 |
| serde | `{ version = "1.0.229", features = ["derive"] }` | S1 |
| serde_json | `"1.0.157"` | S1 |
| jiff | `{ version = "1.1.0", features = ["serde"] }` | S1 |
| getrandom | `"0.4.4"` | S1 |
| sha2 | `"0.11.3"` | S1 |
| tempfile (dev) | `"3.27.0"` | S2 |
| rusqlite | `{ version = "0.43.0", features = ["bundled"] }` | S3 |
| axum | `{ version = "0.8.9", default-features = false, features = ["http1", "json", "query", "tokio"] }` | S6 |
| tokio | `{ version = "1.54.1", features = ["rt-multi-thread", "net", "signal", "sync", "macros"] }` | S6 |
| toml | `"1.2.3"` | S6 |
| ureq | `{ version = "3.6.0", default-features = false, features = ["json"] }` | S6 (tests), used by `src/client.rs` from S7 |
| libc (dev) | `"0.2.191"` | S6 |
| argon2 | `"0.6.0"` (default features: `alloc`, `getrandom`, `password-hash`) | S11 |
| rpassword | `"7.5.5"` | S11 |
| portable-pty (dev) | `"0.9.0"` | S11 |

`[package]`: `name = "ck"`, `version = "0.1.0"`, `edition = "2024"`, `rust-version = "1.100"`, `publish = false`. `[profile.release]`: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"` (S1). `[profile.dev.package.argon2]` and `[profile.dev.package.blake2]`: `opt-level = 3` (S11, D27).

### C3 — Schema (migration 1)
`src/store/schema.rs`: `pub const MIGRATIONS: &[&str] = &[MIGRATION_1];` where `MIGRATION_1` is:

```sql
CREATE TABLE records (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    title_norm TEXT NOT NULL,
    scope TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('unverified', 'confirmed', 'outdated', 'conflict', 'archived')),
    valid_from TEXT,
    valid_until TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX records_title_norm ON records (title_norm);
CREATE INDEX records_scope ON records (scope);

CREATE TABLE record_versions (
    record_id TEXT NOT NULL REFERENCES records (id),
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    aliases TEXT NOT NULL,
    scope TEXT NOT NULL,
    status TEXT NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    sources TEXT NOT NULL,
    links TEXT NOT NULL,
    created_at TEXT NOT NULL,
    device TEXT,
    action TEXT NOT NULL,
    restored_from INTEGER,
    PRIMARY KEY (record_id, version)
) STRICT;

CREATE TABLE record_aliases (
    record_id TEXT NOT NULL REFERENCES records (id),
    alias_norm TEXT NOT NULL,
    PRIMARY KEY (record_id, alias_norm)
) STRICT;
CREATE INDEX record_aliases_norm ON record_aliases (alias_norm);

CREATE TABLE links (
    from_id TEXT NOT NULL REFERENCES records (id),
    link_type TEXT NOT NULL,
    to_id TEXT NOT NULL REFERENCES records (id),
    PRIMARY KEY (from_id, link_type, to_id)
) STRICT;
CREATE INDEX links_to ON links (to_id);

CREATE TABLE devices (
    seq INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    revoked_at TEXT
) STRICT;
CREATE UNIQUE INDEX devices_active_name ON devices (name) WHERE revoked_at IS NULL;

CREATE TABLE owner (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE VIRTUAL TABLE records_fts USING fts5 (
    title, aliases, body,
    tokenize = 'porter unicode61 remove_diacritics 2'
);
```

- `record_versions.aliases`, `.sources`, `.links` are JSON arrays (`serde_json`) of `String`, `Source`, `Link`. Timestamps are RFC 3339 strings (D19). `scope` is `global` or a repo identity.
- `records` mirrors the head version's searchable columns; `title_norm = normalize_key(title)`; `record_aliases` holds `normalize_key(alias)` for the head; `links` holds the head's outgoing links; `records_fts` holds the head's `title`, aliases joined with `\n`, and `body`, with `rowid = records.seq`.
- `Store::open(path)`: `create_dir_all(parent)`, `Connection::open`, `busy_timeout(2 s)` (const `BUSY_TIMEOUT`), `pragma_update_and_check(None, "journal_mode", "WAL", ..)`, `pragma_update(None, "foreign_keys", true)`, then migrate in a loop: open an `Immediate` transaction, read `user_version` inside it; greater than `MIGRATIONS.len()` → `StoreError::Invalid("database schema <n> is newer than this ck (<len>)")`; equal → commit and stop; else run `MIGRATIONS[n]` with `execute_batch`, `pragma_update(None, "user_version", n + 1)`, commit, repeat. Reading the version inside the write transaction means two processes opening a new file at once (server and `ck device add`) never run the same migration twice. `open_in_memory()` does the same minus the directory and WAL.

### C4 — Domain types and rules (`src/model.rs`)
All derive `Clone, Debug, PartialEq` (and `Eq` where possible); serde types use `rename_all = "snake_case"`.

```rust
pub const CONFLICTS_WITH: &str = "conflicts_with";

pub enum Status { Unverified, Confirmed, Outdated, Conflict, Archived }   // Copy; as_str(); parse(&str) -> Option<Status>; ALL: [Status; 5]
pub enum Author { User, Assistant, Tool }
pub struct Quote { pub author: Author, pub at: Option<Timestamp>, pub text: String }

#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Session { harness: String, session: String, quotes: Vec<Quote>, added_at: Timestamp },
    Owner { note: Option<String>, added_at: Timestamp },
    Client { device: String, added_at: Timestamp },
    RepoCheck { repo: String, commit: String, paths: Vec<String>, result: String, added_at: Timestamp },
}

pub struct Link { #[serde(rename = "type")] pub link_type: String, pub target: String }

pub struct RecordContent {               // Serialize + Deserialize; aliases, valid_from, valid_until have #[serde(default)]
    pub kind: String, pub title: String, pub body: String, pub aliases: Vec<String>,
    pub scope: String, pub valid_from: Option<Timestamp>, pub valid_until: Option<Timestamp>,
}

pub struct RecordState { pub content: RecordContent, pub status: Status, pub sources: Vec<Source>, pub links: Vec<Link> }

pub enum Action { Add, Edit, Confirm, Restore, Link }                        // as_str(); parse(&str)
pub struct Change { pub action: Action, pub device: Option<String>, pub restored_from: Option<i64> }
```

Functions (`jiff::Timestamp` is `Timestamp`):
- `now() -> Timestamp` — `Timestamp::now().round(jiff::Unit::Second)` (unwrap is safe for seconds).
- `normalize_key(text) -> String` — split on whitespace, join with one space, lowercase.
- `parse_time_input(text) -> Result<Timestamp, String>` — RFC 3339 (`text.parse::<Timestamp>()`), else `YYYY-MM-DD` (`civil::Date` → `to_zoned_datetime(TimeZone::UTC)?.timestamp()`); result rounded to the second; error names the input.
- `validate_link_type(text) -> Result<String, String>` — trimmed, 1..=64 chars, no whitespace.
- `RecordContent::normalize(self) -> Result<RecordContent, String>`: `kind` trimmed, 1..=64 chars, no control chars; `title` trimmed, 1..=300 chars, no `\n`/`\r`; `body` `trim_end()`, at most 100 000 bytes (may be empty); `aliases` each trimmed, empties dropped, each at most 200 chars without newline, de-duplicated by `normalize_key` keeping the first, at most 50; `scope` is `global` or is replaced by `repo::canonical_identity(scope)` (`None` → error), so a stored scope always equals what detection produces for the same repo; `valid_from`/`valid_until` rounded to the second and `valid_from <= valid_until` when both are set. Each error message names the field.
- `RecordContent::same_claim(&self, other) -> bool` — equal `kind`, `title`, `body`, `scope`, `valid_from`, `valid_until` (D8).
- `RecordState::new_from_client(content, device: &str, now) -> RecordState` — status `Unverified`, sources `[Client { device, added_at: now }]`, no links.
- `RecordState::client_edit(&self, content, device, now) -> RecordState` — new content; status `Unverified` unless `same_claim`, else unchanged; appends `Client { device, now }` only when no `Client` source with that device exists (D7).
- `RecordState::owner_confirm(&self, note: Option<String>, now) -> RecordState` — status `Confirmed`; appends `Owner { note, added_at: now }`.
- `RecordState::with_link(&self, link) -> RecordState` — appends the link unless an equal one exists.

### C5 — HTTP API
Every route is under `/api/v1`, needs `Authorization: Bearer <token>`, and speaks JSON. The `require_device` middleware hashes the token, looks up an active device, and inserts `Device { name }` into request extensions; a missing, unknown or revoked token returns `401` before any handler runs.

| Method and path | Input | Success |
|---|---|---|
| `GET /api/v1/status` | — | `200` `StatusResponse` |
| `GET /api/v1/search` | query `q`, `repo`?, `all_repos`? (bool), `history`? (bool), `limit`? (1..=50, default 5) | `200` `SearchResponse` |
| `POST /api/v1/records` | `RecordContent` | `201` `WriteResponse` |
| `GET /api/v1/records/{id}` | query `version`? | `200` `RecordView` |
| `PUT /api/v1/records/{id}` | `EditRequest` | `200` `WriteResponse` |
| `POST /api/v1/records/{id}/confirm` | `ConfirmRequest` (with `owner_password`) | `200` `WriteResponse` |
| `POST /api/v1/records/{id}/restore` | `RestoreRequest` (with `owner_password`) | `200` `WriteResponse` |
| `POST /api/v1/records/{id}/links` | `LinkRequest` | `200` `WriteResponse` |
| `GET /api/v1/records/{id}/related` | — | `200` `RelatedResponse` |

Wire types in `src/api.rs` (Serialize + Deserialize, Debug, Clone, PartialEq; `Option` fields always serialize, as `null`):
- `EditRequest { base_version: i64, #[serde(flatten)] content: RecordContent }`; `ConfirmRequest { base_version: i64, note: Option<String>, owner_password: Option<String> }`; `RestoreRequest { base_version: i64, version: i64, owner_password: Option<String> }` (no `Debug` derive on these two, so the password cannot reach a log through `{:?}`); `LinkRequest { base_version: i64, #[serde(rename = "type")] link_type: String, target: String }`.
- `ErrorBody { error: String, message: String, #[serde(default, skip_serializing_if = "Option::is_none")] current_version: Option<i64> }`.
- Error statuses: `400 invalid`, `401 unauthorized`, `403 owner_password_required` / `owner_password_invalid` / `owner_password_not_set`, `404 not_found`, `409 version_conflict` (with `current_version`), `429 owner_throttled`, `503 store_busy` (SQLite busy/locked), `500 store_error` (anything else, message is the SQLite error text, e.g. "database disk image is malformed"). axum's own extractor rejections (bad JSON or query) keep axum's status and plain-text body; the client prints that text.

Owner gate (`src/server/owner.rs`; `AppState` gains `owner_gate: Arc<OwnerGate>` in S11; the web view's login reuses it):
- `pub enum OwnerCheck { Accepted, Busy, Throttled(Duration), NotSet, Wrong }`; `pub struct OwnerGate { throttle: Mutex<Throttle> }` (std mutex).
- `OwnerGate::check_blocking(&self, store: &Mutex<Store>, password: &str) -> Result<OwnerCheck, StoreError>` (sync, D25): `self.throttle.try_lock()` — `WouldBlock` → `Busy` (nothing read or verified), poisoned → `into_inner`; `throttle.check(Instant::now())` → `Throttled(remaining)`; lock the store only to read `owner_password_hash()`, then release it; `None` → `NotSet`; `owner::verify_password` → right: `record_success`, `Accepted`; wrong: `record_failure(Instant::now())`, `Wrong`; the throttle guard is held until it returns.
- `OwnerGate::verify(self: &Arc<Self>, state: &AppState, password: Option<String>) -> Result<(), ApiError>`: `None` or empty → `403 owner_password_required` (not counted); else clone the gate and store `Arc`s into one `spawn_blocking(move || gate.check_blocking(&store, &password))` and map: `Accepted` → `Ok`; `Busy` → `429 owner_throttled` `another owner password check is in progress; retry in 1 s`; `Throttled(d)` → `429 owner_throttled` `too many wrong owner passwords; retry in <d rounded up> s`; `NotSet` → `403 owner_password_not_set` `no owner password is set; run ck owner set-password on the server host`; `Wrong` → `403 owner_password_invalid` `wrong owner password`. The password is never logged or echoed.

Handler rules (`src/server/routes.rs`; `now = model::now()`, device from the extension):
- add: `content.normalize()` → `400`; `create_record(RecordState::new_from_client(..), Change { Add, Some(device), None })`; `201 { changed: true, record }`.
- edit: normalize → `400`; head `get_record(id)` → `404 "no record <id>"`; `head.version != base_version` → `409`; normalized content equals head content → `200 { changed: false, record: head view }`; else `write_version(id, base, head.state.client_edit(..), Change { Edit, .. })`.
- confirm (S11): `owner_gate.verify(owner_password)` first, so a missing, wrong or throttled password changes nothing; note trimmed, empty → `None`, longer than 2000 chars → `400`; head → `404`; base check → `409`; `write_version(.., head.state.owner_confirm(note, now), Change { Confirm, .. })`.
- restore (S11): `owner_gate.verify(owner_password)` first; head → `404`; base check → `409`; `get_version(id, version)` → `404 "record <id> has no version <n>"`; `version == head.version` → `400 "version <n> is the current version of <id>"`; `write_version(.., old.state, Change { Restore, device, Some(version) })` — always a new version (R3), even when the old state equals the head.
- link: `validate_link_type` → `400`; `target == id` → `400 "cannot link a record to itself"`; head → `404`; base check → `409`; target missing → `404 "no record <target>"`; `write_version(.., head.state.with_link(..), Change { Link, .. })` (unchanged when the link exists).
- get: `record_view(id, version)` → `404` naming the ID or the version.
- related: `related(id)` → `None` → `404`.
- search: `q` trimmed, 1..=1000 chars, else `400`; `repo` is replaced by `canonical_identity(repo)` (`None` → `400`); `limit` 1..=50 → else `400`.
- status: `StatusResponse { server_version: env!("CARGO_PKG_VERSION"), device, records: counts() }`.

### C6 — JSON shapes (`--json`, documented in `docs/json.md`)
Shapes only gain fields in later children; none is removed or renamed.

- `RecordView` (`ck get --json`; `record` inside `WriteResponse`):
  `{"id","version","current_version","kind","title","body","aliases":[..],"scope","status","valid_from","valid_until","sources":[Source..],"links":[LinkView..],"conflict_with":[ConflictSide..],"created_at","updated_at","updated_by":{"device","action","restored_from"}}`
  - `LinkView {"type","target","title","status"}` — the snapshot's outgoing links with the target's current title and status.
  - `ConflictSide {"id","version","title","body","status","scope","valid_from","valid_until","sources"}` — filled only when the viewed version's status is `conflict`: every record linked by `conflicts_with` from this snapshot's links or to this record in the current `links` table, at its current version; otherwise `[]`.
  - `Source` objects: `{"type":"session","harness","session","quotes":[{"author","at","text"}],"added_at"}`, `{"type":"owner","note","added_at"}`, `{"type":"client","device","added_at"}`, `{"type":"repo_check","repo","commit","paths":[..],"result","added_at"}`.
- `WriteResponse {"changed": bool, "record": RecordView}` (HTTP only; write commands print text).
- `SearchResponse` (server) `{"query","repo","all_repos","history","results":[SearchHit..]}`; `ck search --json` prints it with `"repo_note"` added after `"repo"` (`null`, or the reason from `RepoContext.note`).
  - `SearchHit {"id","version","status","scope","kind","title","snippet","match","valid_from","valid_until"}`; `match` is `id`, `title`, `alias` or `keyword`; `snippet` is one line, at most 160 chars.
- `RelatedResponse {"id","related":[{"direction","type","id","title","status","scope","valid_from","valid_until"}]}`; `direction` is `out` or `in`; order: `out` then `in`, each by type then ID.
- `StatusResponse` (server) `{"server_version","device","records":{"total","unverified","confirmed","outdated","conflict","archived"}}`; `ck status --json` prints `{"server","reachable":true,"server_version","client_version","device","records":{..}}`.

### C7 — CLI
```
ck serve [--config <path>] [--listen <ip:port>]... [--db <path>]
ck device add <name> [--config <path>] [--db <path>]
ck device revoke <name> [--config <path>] [--db <path>]
ck owner set-password [--config <path>] [--db <path>]
ck status [--json]
ck search <query>... [--limit <n>] [--all-repos] [--history] [--json]
ck get <id> [--version <n>] [--json]
ck related <id> [--json]
ck add --kind <kind> --title <title> --body <text|-> [--alias <alias>]... [--global] [--valid-from <time>] [--valid-until <time>]
ck edit <id>
ck confirm <id> [--note <text>]
ck restore <id> <version>
ck link <id> <type> <target-id>
```
- `search` joins its words with one space. `--body -` reads the body from stdin. `<time>` is RFC 3339 or `YYYY-MM-DD`.
- `confirm` and `restore` prompt `owner password: ` on the terminal (D24) after their read requests succeed and before the write; `owner set-password` prompts `new owner password: ` and `repeat owner password: ` and prints `owner password set`.
- `serve` prints `listening on http://<bound addr>` per listener to stdout (tests read the port from it). `device add` prints only the token on stdout and `device <name> added; the token is shown once; set it as token in ~/.config/ck/config.toml or CK_TOKEN on that device` on stderr. `device revoke` prints `device <name> revoked`.

Text formats (`src/cli/output.rs`; `T` is a timestamp as RFC 3339, `W` a window bound shown as `YYYY-MM-DD` when its UTC time is `00:00:00`, else RFC 3339):
- `window_text(from, until)`: `None` when both are unset, else `<W from or empty>..<W until or empty>` (`2026-12-01..2026-12-20`, `2026-12-01..`, `..2026-12-20`).
- `status_label(status, from, until)`: `[<status>]`, or `[<status> valid <window>]`.
- `search_line(hit)`: `<id> <label> <scope> <title>`, plus ` — <snippet>` when the snippet is not empty.
- `record_line(view, changed)`: `<id> v<version> <label> <scope> <title>`, plus ` (unchanged)` when `changed` is false.
- `related_line(item)`: `-> <type> <id> <label> <scope> <title>` for `out`, `<- <type> <id> <label> <scope> <title>` for `in`.
- `record_text(view)`, lines in order: `<id> v<version> <label>` (plus ` (current: v<current_version>)` when older); `title: <title>`; `kind: <kind>`; `scope: <scope>`; `aliases: <a, b>` (omitted when none); `valid: <window>` (omitted when none); `updated: <T> by <device or server> (<action>)` with action `restore from v<n>` for restores; `created: <T>`; blank line, body, blank line (omitted when the body is empty); `sources:` then one `  - <source line>` each (`sources: none` when empty); `links:` then `  - <type> -> <target> [<status>] <title>` (omitted when none); when the status is `conflict`: `conflict with:` then per side `  - <id> v<version> <label> <scope> <title>`, its body lines indented 4 spaces, `    sources:` and `      - <source line>` each; `conflict with: no linked record` when there is none.
- Source lines: `client <device>, added <T>`; `owner, added <T>` plus `: <note>`; `session <harness>/<session>, added <T>` followed by one line per quote, indented two more spaces: `> [<author> <T or unknown time>] <text, whitespace collapsed>`; `repo check <repo> at <commit>: <result> (paths: <p1, p2>), added <T>`.
- `status_text`: `server: <url> (reachable)`, `server version: <v>`, `client version: <v>`, `device: <name>`, `records: <total> total; unverified <n>, confirmed <n>, outdated <n>, conflict <n>, archived <n>`.

Exit codes and messages (R9, D15, D22):
| Code | When |
|---|---|
| `0` | results printed or action done (including `(unchanged)` and edit with no change) |
| `1` | `search` with no hits; `related` with no links; unknown or malformed record ID or unknown version (any command); `device revoke` of an unknown name |
| `2` | anything else: unreachable server, HTTP 400/401/403/409/429/5xx (including a missing, wrong or throttled owner password), an owner action or `owner set-password` without a terminal, password mismatch or too short in `set-password`, missing or invalid config, clap usage errors, editor failure, edit parse error, version conflict, `serve` startup failures, local database errors |

- Search with no hits prints `ck: no results for "<query>"` on stderr; `related` with no links prints `ck: no related records for <id>`. In text mode, when the repo context has a note and `--all-repos` is off, `search` prints `ck: <note>; showing global records only` on stderr, and `add` prints `ck: <note>; record scoped global`.
- An owner action without a terminal prints `ck: <command> needs the owner password typed at a terminal, and none is available (<cause>); nothing changed`.
- `ClientError` → exit and message: `Unreachable` → `2`, `cannot reach ck server at <url>: <cause>`; `NotFound(message)` → `1`, `<message>`; `Conflict { message, current_version }` → `2`, `<message> (server <url>)`; `Rejected { status, message }` → `2`, `<message> (server <url>, HTTP <status>)`.

### C8 — Configuration (`src/config.rs`)
- Client: file `$CK_CONFIG`, else `$XDG_CONFIG_HOME/ck/config.toml`, else `$HOME/.config/ck/config.toml`; keys `server` (`http://host:port`) and `token`; unknown keys ignored (later children add keys); a missing file is empty; `CK_SERVER` and `CK_TOKEN` override the file. The server URL must start with `http://` (else exit 2 `server URL must start with http:// (got <url>)`), trailing `/` removed. Missing server → exit 2 `no server configured; set server in <path> or CK_SERVER`; missing token → exit 2 `no device token configured; set token in <path> or CK_TOKEN`; unreadable or invalid TOML → exit 2 naming the file.
- Server: file `--config <path>` (must exist), else `$XDG_CONFIG_HOME/ck/server.toml`, else `$HOME/.config/ck/server.toml` (missing is empty); keys `listen` (array of `ip:port` strings) and `db` (path); `--listen` (when given at least once) replaces `listen`; `--db` replaces `db`; default `db` is `$XDG_DATA_HOME/ck/ck.db`, else `$HOME/.local/share/ck/ck.db`. Listen entries must parse as `std::net::SocketAddr`; none → error `no listen address configured; set listen in <path> or pass --listen`; an IP whose `IpAddr::to_canonical()` (maps `::ffff:a.b.c.d` to IPv4) `is_unspecified()` → error `refusing to listen on all interfaces (<addr>); configure a LAN or Tailscale address`, checked before any bind.
- Path functions take their environment values as arguments (`Option<&str>` for each variable) so unit tests never call `std::env::set_var` (unsafe in edition 2024).

## Tests
- Command: `cargo test -j 2 -- --test-threads=2` — at most 2 test threads; integration tests each start their own `ck serve` on `127.0.0.1:0`, no containers.
- Lint: `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check`.
- Integration tests spawn `ck` with `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `TMPDIR` set to the test's temp dir, `GIT_CONFIG_NOSYSTEM=1`, `CK_SERVER` and `CK_TOKEN` set explicitly by the helper (removed in the missing-config tests), and `CK_CONFIG`, `EDITOR`, `VISUAL`, `http_proxy`, `https_proxy`, `all_proxy`, `no_proxy` and their upper-case forms removed, so the developer's config, proxies and git `insteadOf` rules never leak in; git repos for tests are made with `git init -q` and `git remote add` under the temp dir (no network).
- Deadlines: every child process runs through `run_with_timeout(cmd, secs) -> Finished { output: Output, timed_out: bool }`: the command starts in a new session (`unsafe { cmd.pre_exec(|| { if libc::setsid() == -1 { return Err(std::io::Error::last_os_error()); } Ok(()) }) }`), so it has no controlling terminal (D26) and leads its own process group; one absolute deadline `start + secs` (20 for normal helpers) covers both the child's exit and the draining of its output: two reader threads send chunks and then a `done` message over one channel, and the main loop polls `try_wait` and `recv_timeout` until the child has exited and both readers are done; when the deadline passes first — including when `ck` already exited but a backgrounded descendant still holds the pipes — it kills the whole group (`kill -KILL -<pid>` through `std::process::Command`; the group outlives its leader, so leftover descendants die too), reaps the child if still unreaped, waits at most 2 s more for the readers, abandons them if they are still blocked, and returns `timed_out: true`; the `ck` helpers panic with the captured output when `timed_out`; `TestServer::start` reads the server's stdout on a thread and waits for the `listening on` line with `recv_timeout(10 s)` (kill and reap on timeout); the in-test HTTP agent has connect timeout 3 s, global timeout 10 s, `proxy(None)` and `http_status_as_error(false)`; `run_tty` (S11) has the same 20 s deadline per run and 10 s per prompt.

## Steps
### S1 — Package skeleton, domain model and IDs [AC9, support]
- Tests first:
  - `tests/cli_basics.rs` (new) — `version_prints_package_version`: `ck --version` → stdout `ck 0.1.0`, exit 0; `unknown_flag_exits_2`: `ck --bogus` → exit 2.
  - `src/ids.rs` unit tests — `new_id_is_10_chars_of_the_alphabet` (alphabet `0123456789abcdefghjkmnpqrstvwxyz`); `new_ids_differ` (1000 IDs, no duplicate); `is_valid_id_accepts_ids_and_rejects_others` (`""`, 9 or 11 chars, uppercase, `i`, `../x`); `new_token_has_prefix_and_length` (`ck_` + 52); `token_hash_is_sha256_hex` (hash of `"abc"` is `ba7816bf…15ad`).
  - `src/repo.rs` unit tests — `canonical_identity_table`: `github.com/Acme/Widgets`, `github.com/acme/widgets.git`, `GitHub.com//acme//widgets/` → `github.com/acme/widgets`; `Git.Example.com/Team/Repo.git` → `git.example.com/Team/Repo`; `global`, `github.com`, `github.com/`, `github.com:22/a/b`, `https://github.com/a/b`, a string with whitespace, 301+ chars → `None`. `is_repo_identity_means_already_canonical`: true for `github.com/acme/widgets` and `git.example.com/Team/Repo`; false for `github.com/Acme/Widgets` and `github.com/acme/widgets.git`.
  - `src/model.rs` unit tests — `normalize_canonicalizes_scope`: scope `GitHub.com/X.git` → `github.com/x`; `global` stays `global`; `status_round_trips_as_snake_case`; `source_variants_serialize_with_type_tag` (exact JSON string for each of the four variants); `normalize_trims_and_dedupes_aliases` (`[" A ", "a", "", "b"]` → `["A", "b"]`); `normalize_rejects_bad_fields` (empty title, title with newline, 301-char title, bad scope `https://github.com/x`, `valid_until` before `valid_from`), each error naming the field; `parse_time_input_accepts_date_and_rfc3339` (`2026-12-20` → `2026-12-20T00:00:00Z`; offset input normalized to UTC; `20-12-2026` rejected); `client_edit_of_claim_sets_unverified`; `client_edit_of_aliases_only_keeps_status`; `client_edit_adds_client_source_once_per_device`; `owner_confirm_sets_confirmed_and_appends_owner_source`; `with_link_is_idempotent`; `validate_link_type_rejects_whitespace_and_empty`.
- Change: `Cargo.toml`, `.gitignore`, `src/main.rs`, `src/lib.rs`, `src/ids.rs`, `src/model.rs` (C1, C2, C4). `src/cli/mod.rs` holds `#[derive(Parser)] #[command(name = "ck", version, about = "Context Knowledge")] pub struct Cli {}` and `pub fn run() -> ExitCode` that parses it and returns success (S6 adds subcommands). `src/repo.rs` starts with the one canonicalization both detection (S2) and validation use: `canonical_identity(host_path: &str) -> Option<String>` — trim; reject whitespace, `://`, more than 300 chars; split at the first `/` into host and path; host must be non-empty with no `:` or `@`, and is lowercased; path: collapse repeated `/`, strip leading and trailing `/`, strip one trailing `.git`, lowercase it only when the host is `github.com`, `gitlab.com` or `bitbucket.org`; empty path → `None`; result `host/path`. `is_repo_identity(s) -> bool` is `canonical_identity(s).as_deref() == Some(s)`. `ids`: `new_id() -> String`, `is_valid_id(&str) -> bool`, `new_token() -> String`, `token_hash(&str) -> String`; random bytes from `getrandom::fill`, each byte `& 31` indexes the alphabet.
- Verify: `cargo test -j 2 -- --test-threads=2` → green; `cargo build --release -j 2` → `target/release/ck` exists.

### S2 — Repo identity [AC3]
- Tests first (`src/repo.rs` unit tests; temp dirs from `tempfile`, git run with `HOME` pointed at the temp dir):
  - `normalize_remote_table`: `git@github.com:Acme/Widgets.git`, `git@GitHub.com:acme/widgets`, `https://github.com/acme/widgets`, `https://user:tok@github.com/acme/widgets.git/`, `ssh://git@github.com:22/acme/widgets.git`, `git://github.com/acme/widgets.git`, `ssh://git@github.com/acme/widgets` all → `github.com/acme/widgets`; `ssh://git@Git.Example.com:2222/Team/Repo.git` and `https://git.example.com/Team/Repo` → `git.example.com/Team/Repo`, while `https://git.example.com/team/repo` → `git.example.com/team/repo` (case kept off the known hosts); `/srv/git/x.git`, `file:///srv/git/x.git`, `""`, `https://github.com/` → `None`.
  - `detect_uses_origin` (origin plus `upstream`); `detect_uses_single_non_origin_remote`; `detect_from_subdirectory`; `detect_without_remote_notes_it` (note `no git remote`); `detect_several_remotes_without_origin` (note `several git remotes and none is origin`); `detect_outside_repo` (note `not a git repository`); `detect_local_path_remote` (note `git remote is a local path or unsupported URL`).
- Change: `src/repo.rs` — `normalize_remote(url: &str) -> Option<String>`: a URL whose scheme is `ssh`, `git`, `http`, `https`, `git+ssh` or `ssh+git` takes the authority after `://`, drops `user@` and `:port`, keeps the path; any other scheme (including `file`) → `None`; without `://`, a colon before any `/` means scp form `[user@]host:path`; anything else (a local path) → `None`; then return `canonical_identity(format!("{host}/{path}"))` (S1), so every `Some` result passes `is_repo_identity` (assert it in `normalize_remote_table`). `pub struct RepoContext { pub identity: Option<String>, pub note: Option<String> }`; `detect(dir: &Path) -> RepoContext` runs `git -C <dir> remote -v` (spawn failure → note `git not found`; non-zero exit → `not a git repository`), reads `(fetch)` lines, applies D11.
- Verify: `cargo test -j 2 --lib repo -- --test-threads=2` → green.

### S3 — Store: schema, versions, links, views [AC1, AC2, AC5, AC6]
- Tests first (`src/store/records.rs` unit tests on `Store::open_in_memory()` unless noted):
  - `create_then_get_round_trips`: version 1, same state, `updated_by` action `add`.
  - `write_version_creates_next_version_with_same_id`: v2 holds the new body; `get_version(id, 1)` still holds the old body.
  - `stale_base_version_is_conflict_and_writes_nothing` [AC2]: two writes from base 1; the second returns `VersionConflict { current_version: 2 }`; head and `record_versions` count unchanged; v2 body is the first write's.
  - `identical_state_creates_no_version`: `changed == false`, version stays.
  - `restore_of_state_equal_to_head_still_creates_version` (R3): after restoring v1 as v3, restoring v1 again → v4 with `restored_from == Some(1)`, `changed == true`.
  - `restore_copies_old_snapshot_as_new_version` [AC1]: v1 body "one", v2 "two", write v1's state with `Restore` → v3 body "one", sources equal v1's, `restored_from == Some(1)`.
  - `write_replaces_head_aliases_links_and_fts`: after an edit the old alias norm and old FTS words are gone and the new ones present.
  - `link_to_missing_record_is_not_found_and_writes_nothing`.
  - `related_lists_both_directions` [AC5]: A→B `consumes`; `related(A)` = one `out`, `related(B)` = one `in`; unknown ID → `None`.
  - `conflict_view_shows_both_sides` [AC6]: C1 (`conflict`, link `conflicts_with` → C2) and C2 (`conflict`, session source, validity window — carried into C1's `ConflictSide`); `record_view(C1)` lists C2 with body and sources; `record_view(C2)` lists C1 (incoming link).
  - `counts_by_status`: all five keys present, zeros included.
  - `open_file_applies_migrations_once` (temp file): `user_version == 1`; reopen succeeds and keeps rows.
  - `newer_schema_is_refused` (temp file, `user_version = 99`) → `StoreError::Invalid`.
  - `concurrent_open_migrates_once` (temp file): two threads call `Store::open` on the same new path at once (start released by a `std::sync::Barrier`); both succeed; `user_version == 1`.
  - `locked_database_write_is_busy_and_writes_nothing` (temp file): a second `rusqlite::Connection` runs `BEGIN EXCLUSIVE`; `create_record` returns `StoreError::Busy` after about 2 s; after `ROLLBACK`, counts are zero.
  - `garbage_file_fails_to_open` (temp file with text) → error whose message contains `file is not a database`.
- Change: `src/store/mod.rs`, `src/store/schema.rs`, `src/store/records.rs` (C3), and `src/api.rs` with the view types the store returns (`RecordView`, `LinkView`, `ConflictSide`, `UpdatedBy`, `RelatedItem`, `Direction`, `RecordCounts`; C6).
  - `pub enum StoreError { NotFound(String), VersionConflict { id: String, current_version: i64 }, Invalid(String), Busy(String), Sqlite(rusqlite::Error), Data(String) }` with `Display`; `From<rusqlite::Error>` maps `ErrorCode::DatabaseBusy` and `DatabaseLocked` to `Busy`.
  - `pub struct StoredRecord { pub id, pub version: i64, pub current_version: i64, pub state: RecordState, pub created_at: Timestamp, pub updated_at: Timestamp, pub change: Change }`; `pub struct WriteResult { pub changed: bool, pub record: StoredRecord }`.
  - `create_record(&mut self, state: RecordState, change: &Change) -> Result<StoredRecord, StoreError>`: normalize content (`Invalid` on error), validate link types and targets, then one `Immediate` transaction: new ID (retry up to 5 times on a unique violation of `records.id`), insert `records`, `record_versions` (version 1), aliases, links, FTS row.
  - `get_record(&self, id) -> Result<Option<StoredRecord>, _>`, `get_version(&self, id, version) -> Result<Option<StoredRecord>, _>`.
  - `write_version(&mut self, id, base_version, state, change) -> Result<WriteResult, StoreError>`: normalize; one `Immediate` transaction: head missing → `NotFound("no record <id>")`; head version ≠ base → `VersionConflict`; state equal to head state → `changed: false`, except for `Action::Restore`, which always writes a new version (R3); link targets must exist and differ from `id` (`NotFound` / `Invalid`); insert version `head + 1`, update the `records` head columns and `updated_at`, replace `record_aliases` and `links` for the ID, delete and reinsert the FTS row; commit.
  - `view_of(&self, &StoredRecord) -> Result<RecordView, _>`, `record_view(&self, id, version: Option<i64>) -> Result<Option<RecordView>, _>`, `related(&self, id) -> Result<Option<Vec<RelatedItem>>, _>`, `counts(&self) -> Result<RecordCounts, _>`.
- Verify: `cargo test -j 2 --lib store -- --test-threads=2` → green.

### S4 — Keyword search [AC3, AC4, AC4a]
- Tests first (`src/store/search.rs` unit tests, in-memory store, records created with `create_record`):
  - `exact_id_ranks_first` [AC4]: record B's body contains A's ID; query A's ID → A first with `match: id`.
  - `exact_alias_ranks_first` [AC4]: P has alias `blue-door`; Q has title "Blue door policy" and a body full of "blue door"; query `blue-door` → P first with `match: alias`.
  - `exact_title_ranks_before_keyword_matches`.
  - `equally_relevant_repo_record_ranks_first` [AC3, AC4a]: identical text in a repo record and a global record; `repo = Some(id)` → repo record first.
  - `other_repo_records_need_all_repos` [AC3]: excluded by default; included (without the boost) when `all_repos`.
  - `records_outside_a_repo_search_global_only`: `repo = None` → only global records.
  - `archived_needs_history`: excluded by default, included with `history`.
  - `global_all_terms_match_outranks_repo_one_term_match` [AC4a]: query `kafka retention policy`; a global record containing all three words ranks above a current-repo record containing only `policy`.
  - `strong_global_match_outranks_weak_repo_match` [AC4a, D9]: 20 filler records without the term; query `zeppelin`; a global record with `zeppelin` in its title ranks above a repo record with `zeppelin` once in a 300-word body (same tier, the boost does not close a title-vs-body gap).
  - `all_terms_rank_before_any_term`: two global records, one with every term and one with a single term → the all-terms record first.
  - `query_syntax_is_inert`: queries `"foo" AND (bar`, `*`, `-x:y`, `NEAR(` return without error.
  - `limit_caps_results`: 8 matching records, `limit 5` → 5.
  - `snippet_is_one_line`: a body with newlines yields a snippet without `\n`, at most 160 chars.
  - `stemming_and_diacritics_match`: "deploying" finds "deploys"; "cafe" finds "café".
- Change: `src/store/search.rs` (new) — `pub struct SearchParams { pub query: String, pub repo: Option<String>, pub all_repos: bool, pub history: bool, pub limit: usize }`; `Store::search(&self, &SearchParams) -> Result<Vec<SearchHit>, StoreError>` per D9. `SearchHit` and `MatchKind` go in `src/api.rs`.
  - Shared filter: `(r.scope = 'global' OR r.scope = :repo OR :all_repos) AND (:history OR r.status <> 'archived')`; scope rank: `CASE WHEN r.scope = :repo THEN 0 WHEN r.scope = 'global' THEN 1 ELSE 2 END`.
  - Exact groups use `normalize_key(query)`: ID lookup only when `is_valid_id(trimmed lowercase query)`; title via `records.title_norm`; alias via `record_aliases.alias_norm`; ordered by scope rank, then `updated_at DESC`; snippet = start of the body read from `records_fts` by rowid.
  - Keyword tiers: terms = the query split on non-alphanumeric chars, lowercased, first 16, each wrapped in double quotes; AND expression joins with a space, OR with ` OR `; no terms → no keyword tiers. Run the AND query (`LIMIT limit`); when fewer than `limit` results are collected and there are two or more terms, run the OR query (`LIMIT 2 * limit`, skipping IDs already listed). SQL for both: `SELECT .. , snippet(records_fts, 2, '', '', '…', 16) FROM records_fts JOIN records r ON r.seq = records_fts.rowid WHERE records_fts MATCH ?1 AND <filter> ORDER BY bm25(records_fts, 10.0, 8.0, 1.0) * (CASE WHEN r.scope = :repo THEN 1.5 ELSE 1.0 END), <scope rank>, r.updated_at DESC LIMIT ?` (`REPO_BOOST` is a named const; 1.5 bound as a parameter).
  - Append groups in order, drop IDs already listed, stop as soon as `limit` results are collected; collapse whitespace in snippets and cut to 160 chars.
- Verify: `cargo test -j 2 --lib store::search -- --test-threads=2` → green.

### S5 — Device tokens [AC8]
- Tests first (`src/store/devices.rs` unit tests): `add_device_returns_token_that_resolves_to_name`; `duplicate_active_name_is_invalid`; `revoked_token_resolves_to_none`; `name_can_be_added_again_after_revoke` (new token; old token still `None`); `unknown_token_resolves_to_none`; `revoke_unknown_name_returns_false`; `only_the_hash_is_stored` (no `devices` row contains the token text); `device_name_is_validated` (empty, space, 65 chars rejected).
- Change: `src/store/devices.rs` (new) — `add_device(&mut self, name) -> Result<String, StoreError>` (name 1..=64 chars of `[A-Za-z0-9._-]`; an active duplicate → `Invalid("device <name> already exists")`); `revoke_device(&mut self, name) -> Result<bool, StoreError>` (sets `revoked_at` on the active row); `device_for_token(&self, token) -> Result<Option<String>, StoreError>` (lookup by `token_hash`, active rows only).
- Verify: `cargo test -j 2 --lib store::devices -- --test-threads=2` → green.

### S6 — Server, auth and admin commands [AC2, AC8, AC9]
- Tests first:
  - `src/config.rs` unit tests — `listen_requires_an_address`; `listen_rejects_unspecified_addresses` (`0.0.0.0:7878`, `[::]:7878`, `[::ffff:0.0.0.0]:7878`); `listen_accepts_mapped_specific_address` (`[::ffff:127.0.0.1]:7878`); `listen_rejects_hostnames` (`localhost:7878`); `listen_flags_replace_config_file`; `db_flag_replaces_config_file`; `default_paths_follow_xdg_then_home`.
  - `tests/common/mod.rs` (new): `TestServer::start()` (temp dir; `ck device add test-device --db <db>` → token; spawn `ck serve --db <db> --listen 127.0.0.1:0`; read the first stdout line `listening on http://…`; kill on drop), `TestServer::add_device(name) -> String`, `TestServer::revoke_device(name)`, `TestServer::store() -> ck::store::Store`, `TestServer::url()`, `api(method, path, token: Option<&str>, body: Option<serde_json::Value>) -> (u16, String)` built on the test HTTP agent (Tests: deadlines, no proxy), `run_with_timeout(Command) -> Output` (Tests: deadlines).
  - `tests/server_api.rs` (new):
    - `request_without_token_is_refused_and_changes_nothing` [AC8]: `POST /api/v1/records` without a header and with `Bearer wrong` → 401; `store().counts().total == 0`; `GET` of a seeded record without token → 401 and the body does not contain its title.
    - `revoked_token_is_refused_and_changes_nothing` [AC8]: add device `laptop`, revoke it, `POST` with its token → 401, count unchanged; the next request with `test-device` still works.
    - `add_assigns_unverified_and_client_source` [R7]: `POST` → 201, status `unverified`, sources `[{type: client, device: test-device}]`.
    - `scope_is_canonicalized_on_write`: `POST` with scope `github.com/Acme//Widgets.git` → stored scope `github.com/acme/widgets`; `GET /api/v1/search?q=<title word>&repo=github.com/acme/widgets` finds it; scope `https://github.com/acme/widgets` → 400.
    - `client_cannot_send_sources_or_status`: a `POST` body with extra `status: confirmed` and `sources` → record is `unverified` with only the client source.
    - `second_edit_from_same_base_is_409_and_first_kept` [AC2]: two `PUT`s with `base_version: 1` → 200 then 409 with `current_version: 2`; `GET` shows the first body.
    - `get_unknown_record_is_404`.
    - `status_reports_device_and_counts` [R11].
    - `serve_binds_only_configured_address` [AC8]: TCP connect to `127.0.0.1:<port>` succeeds; to `127.0.0.2:<port>` fails with `ConnectionRefused`.
    - `serve_refuses_all_interfaces` [AC8]: `ck serve --listen 0.0.0.0:0` → exit 2, stderr contains `all interfaces`; same for `[::]:0` and `[::ffff:0.0.0.0]:0`.
    - `serve_refuses_without_listen_address`: no config, no flag → exit 2, stderr contains `no listen address`.
    - `locked_database_write_is_503_and_writes_nothing`: test connection holds `BEGIN EXCLUSIVE`; `POST` → 503 `store_busy`, message contains `locked`; after `ROLLBACK`, count 0.
    - `corrupt_database_stops_serve_with_cause`: db file of garbage text → `ck serve` exit 2, stderr contains `file is not a database`.
    - `device_add_twice_exits_2`; `device_revoke_unknown_exits_1`.
- Change: `Cargo.toml` adds `libc` (dev, C2); `src/config.rs` (server half of C8); `src/server/mod.rs` and `src/server/routes.rs` (C5, every route except confirm and restore, which S11 adds behind the owner gate); `src/api.rs` request types and `StatusResponse`, `SearchQuery { q: String, repo: Option<String>, #[serde(default)] all_repos: bool, #[serde(default)] history: bool, limit: Option<usize> }`, `SearchResponse`, `RelatedResponse`, `WriteResponse`, `ErrorBody`; `src/cli/mod.rs` gains `#[command(subcommand)] command: Command` with `Serve` and `Device { add | revoke }` and `pub struct Failure { pub code: u8, pub message: String }`; `src/cli/server_commands.rs`.
  - `#[derive(Clone)] pub struct AppState { pub store: Arc<Mutex<Store>> }`; `#[derive(Clone)] pub struct Device { pub name: String }`.
  - `async fn run_store<T, F>(state: &AppState, work: F) -> Result<T, ApiError>` where `F: FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static` — `spawn_blocking`, lock with `unwrap_or_else(PoisonError::into_inner)` (a panic mid-transaction drops and rolls back the transaction).
  - `ApiError { status: StatusCode, body: ErrorBody }` with `From<StoreError>` (mapping in C5) and `IntoResponse`; 500 and 503 also print `ck serve: <message>` on stderr.
  - `router(state) -> Router`: the C5 routes built so far with `.layer(middleware::from_fn_with_state(state.clone(), require_device))`.
  - `serve(config: ServerConfig) -> Result<(), String>`: validate listen; `Store::open` (error → `cannot open database <path>: <cause>`); build `tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all()`; bind every address (error → `cannot listen on <addr>: <cause>`) and print `listening on http://<local_addr>`; spawn `axum::serve(listener, router.clone()).with_graceful_shutdown(..).into_future()` per listener, all stopped through one `tokio::sync::watch` channel when `tokio::signal::ctrl_c()` or SIGTERM fires; await the tasks.
  - `ck device add|revoke` resolve the db path (C8) and call the store directly (D13).
- Verify: `cargo test -j 2 -- --test-threads=2` → green.

### S11 — Owner password and owner-gated confirm and restore on the server [AC8a, R10a] (built after S6, before S7)
- Tests first:
  - `src/owner.rs` unit tests — `hash_then_verify` (right → true, wrong → false); `hashes_are_salted` (two hashes of one password differ, both verify); `garbage_hash_never_verifies`; `hash_is_argon2id_phc` (starts with `$argon2id$`); `check_new_password_bounds` (11 chars rejected, 12 accepted, 1025 rejected).
  - `src/store/owner.rs` unit tests — `owner_password_hash_starts_unset`; `set_replaces_previous_hash` (one row, the new hash).
  - `src/server/owner.rs` unit tests on `Throttle` with synthetic `Instant`s (no sleeping) — `first_three_failures_are_free`; `fourth_failure_blocks_2s_then_doubles_up_to_300s`; `blocked_check_reports_remaining_time`; `success_resets_the_counter`. `OwnerGate::check_blocking` unit tests (in-memory store in a `Mutex`) — `busy_gate_refuses_without_reading_the_store` (the test holds `gate.throttle`; a store with no hash still yields `Busy`, not `NotSet`); `throttled_gate_refuses_even_the_right_password`; `right_and_wrong_passwords_update_the_counter`.
  - `tests/common/mod.rs` gains `OWNER_PASSWORD` (a 16+ char const), `TestServer::start()` storing `ck::owner::hash_password(OWNER_PASSWORD)` through `set_owner_password_hash` before spawning the server, `TestServer::start_without_owner_password()`, and `run_tty(program, args, env: &[(&str, &str)], cwd, typed: &[&str], secs) -> TtyRun { exit_code: Option<u32>, output: String, timed_out: bool }`: open a 24×80 pty with `portable_pty::native_pty_system()`, build a `CommandBuilder` with `env_clear()`, then `PATH` copied from the test process, `TERM=dumb` and the Tests environment, spawn it with `pair.slave.spawn_command` (the pty becomes the child's controlling terminal), drop the slave, read the master on a thread into a channel; for each typed answer wait (10 s) until the output holds one more `password: ` than before, then poll `libc::tcgetattr(pair.master.as_raw_fd())` every 10 ms (same deadline) until `c_lflag & libc::ECHO == 0` — `rpassword` prints the prompt before it switches echo off — and only then write the answer and `\r`; poll `try_wait` until `secs`, kill on timeout; drain the rest of the output.
  - `tests/owner.rs` (new):
    - `set_password_prompts_twice_and_stores_hash` [R10a]: `run_tty(ck owner set-password --db <db>, typed [pw, pw])` → exit 0, output has `owner password set` and never the password (echo off); the stored hash verifies `pw`.
    - `set_password_mismatch_changes_nothing`: typed `[pw, other]` → exit 2, output has `do not match`, hash unchanged.
    - `set_password_too_short_exits_2`: 11 chars twice → exit 2, hash unchanged.
    - `set_password_without_terminal_exits_2`: plain `run_with_timeout` (new session, password also piped on stdin) → exit 2, stderr has `terminal`, hash still unset.
    - `confirm_api_requires_owner_password` [AC8a]: with a valid device token, `POST …/confirm` without `owner_password` → 403 `owner_password_required`; with a wrong one → 403 `owner_password_invalid`; version and status unchanged after both; with `OWNER_PASSWORD` → 200, status `confirmed`.
    - `restore_api_requires_owner_password` [AC8a]: the same three cases for `POST …/restore` on a record with two versions.
    - `owner_password_not_set_is_403`: `start_without_owner_password()` → 403 `owner_password_not_set`, message names `ck owner set-password`; nothing changed.
    - `repeated_wrong_passwords_are_throttled` [R10a]: four wrong attempts → 403 each; a fifth attempt with the right password within 2 s → 429 `owner_throttled`, nothing changed; after sleeping 2.2 s the right password → 200.
    - `concurrent_wrong_passwords_never_exceed_the_free_attempts` [R10a]: 8 threads send a wrong password at once → every response is 403 `owner_password_invalid` or 429 `owner_throttled`, at most 4 are 403 `owner_password_invalid` (verification is serialized and the 4th failure blocks the rest).
    - `owner_password_change_applies_without_restart`: `ck owner set-password` (pty) to a new password while the server runs → the old password gets 403, the new one 200.
- Change:
  - `Cargo.toml`: `argon2`, `rpassword`, `portable-pty` (dev) and the dev-profile overrides (C2, D27).
  - `src/owner.rs` (new): `hash_password(&str) -> Result<String, String>` (`Argon2::default().hash_password(password.as_bytes())` with `argon2::PasswordHasher` in scope, then `to_string()`); `verify_password(password: &str, phc: &str) -> bool` (`Argon2::default().verify_password(password.as_bytes(), phc).is_ok()` with `argon2::PasswordVerifier`); `check_new_password(&str) -> Result<(), String>` (12..=1024 chars).
  - `src/store/owner.rs` (new): `set_owner_password_hash(&mut self, phc: &str) -> Result<(), StoreError>` (`INSERT INTO owner (id, password_hash, updated_at) VALUES (1, ?, ?) ON CONFLICT (id) DO UPDATE SET password_hash = excluded.password_hash, updated_at = excluded.updated_at`); `owner_password_hash(&self) -> Result<Option<String>, StoreError>`.
  - `src/server/owner.rs` (new): `struct Throttle { failures: u32, blocked_until: Option<Instant> }` with `check(&self, now: Instant) -> Result<(), Duration>` (remaining wait), `record_failure(&mut self, now: Instant)`, `record_success(&mut self)`; consts `FREE_FAILURES: u32 = 3`, `BASE_DELAY = Duration::from_secs(2)`, `MAX_DELAY = Duration::from_secs(300)` (D25); `OwnerCheck`, `OwnerGate`, `OwnerGate::new()`, `check_blocking` and `verify` per C5.
  - `src/server/mod.rs`: `AppState` gains `owner_gate: Arc<OwnerGate>`; `src/server/routes.rs`: confirm and restore routes per C5.
  - `src/cli/password.rs` (new): `prompt_password(prompt: &str) -> Result<String, String>` wrapping `rpassword::prompt_password` (terminal only, D24); error text `no terminal is available (<cause>)`.
  - `src/cli/mod.rs`: `Command::Owner { SetPassword { config, db } }`; `src/cli/server_commands.rs`: `owner set-password` resolves the db path (C8), prompts twice, compares (`passwords do not match; nothing changed`), runs `check_new_password`, hashes, stores, prints `owner password set`; any failure exits 2 with nothing stored.
- Verify: `cargo test -j 2 -- --test-threads=2` → green.

### S7 — Client and read commands: status, search, get, related [AC3, AC4, AC4a, AC5, AC6, AC7]
- Tests first:
  - `src/config.rs` unit tests — `client_env_overrides_file`; `client_requires_http_url`; `client_missing_server_names_config_path`; `client_strips_trailing_slash`.
  - `src/cli/output.rs` unit tests — `window_text_forms` (both, from only, until only, non-midnight time); `status_label_with_and_without_window`; `search_line_format` (exact string); `related_line_format` (both arrows); `record_text_lists_sections_in_order` (a view with every source variant, a link, a window, aliases); `record_text_shows_conflict_sides`.
  - `tests/common/mod.rs` gains `TestServer::ck(cwd, args) -> Output`, `TestServer::ck_with(cwd, args, env, stdin: Option<&str>) -> Output` (environment per Tests), `TestServer::ck_tty(cwd, args, typed) -> TtyRun` (`run_tty` with the same environment), `git_repo(parent, name, remote: Option<&str>) -> PathBuf`, `free_port_url() -> String` (bind `127.0.0.1:0`, drop, format).
  - `tests/cli_read.rs` (new; records seeded through `TestServer::store()`):
    - `search_finds_repo_record_from_renamed_clone` [AC3]: seed scope `github.com/acme/widgets`; repo dir `widgets` with origin `git@github.com:acme/widgets.git`, renamed to `widgets-renamed` → `ck search frobnicator` lists the record, exit 0.
    - `search_treats_ssh_and_https_clones_alike` [AC3]: dir with origin `https://github.com/acme/widgets` finds it.
    - `search_excludes_same_named_repo_with_other_remote` [AC3]: dir `elsewhere/widgets` with origin `git@github.com:someone/widgets.git` → exit 1; with `--all-repos` → found.
    - `search_exact_id_and_alias_rank_first` [AC4].
    - `search_ranks_by_relevance_with_repo_boost` [AC4a]: from a repo dir with origin `git@github.com:acme/widgets.git`: a global record containing `kafka retention policy` is listed above a `github.com/acme/widgets` record containing only `policy`; for two records with identical text, the repo one is listed first.
    - `search_prints_at_most_five_lines` [AC4]: 8 matching records → stdout has exactly 5 lines.
    - `search_json_has_documented_shape` [AC4]: top-level keys exactly `query, repo, repo_note, all_repos, history, results`; each result's keys exactly those of `SearchHit` (C6).
    - `search_outside_repo_says_so_in_json`: `repo` null, `repo_note` `not a git repository`.
    - `search_with_no_hit_exits_1` [AC7].
    - `archived_record_needs_history`.
    - `get_shows_validity_window` [AC6]: text has `[confirmed valid 2026-12-01..2026-12-20]` and `valid: 2026-12-01..2026-12-20`; JSON `valid_from` `2026-12-01T00:00:00Z`.
    - `get_shows_both_conflict_sides` [AC6]: the other side has a validity window `2026-11-01..2026-11-30`; text has `conflict with:`, the other side's ID, its label `[conflict valid 2026-11-01..2026-11-30]`, body and source line; JSON `conflict_with[0]` has `id`, `body`, `valid_from` `2026-11-01T00:00:00Z`, `valid_until`, non-empty `sources`.
    - `unverified_is_marked_everywhere` [AC6]: `[unverified]` in the `get` header, the `search` line and the `related` line; `status` `unverified` in JSON.
    - `related_lists_links_both_ways_with_type` [AC5]: seeded A `consumes` B → `ck related A` has `-> consumes <B>`, `ck related B` has `<- consumes <A>`; JSON `direction`/`type`; a record with no links → exit 1.
    - `get_and_related_unknown_id_exit_1_naming_it`: valid-format unknown ID and malformed ID.
    - `get_older_version`: `--version 1` after a second version shows the old body and `(current: v2)`.
    - `stopped_server_exits_2_naming_url` [AC7]: `CK_SERVER = free_port_url()`; `ck search x`, `ck get 0000000000`, `ck status` each exit 2 with the URL in stderr.
    - `status_text_and_json` [R11]: reachable, versions, device `test-device`, counts.
    - `bad_token_exits_2`; `missing_server_config_exits_2`.
    - `documented_json_fields_appear_in_docs`: collect every object key from `status --json`, `search --json`, `get --json` (a record with all four source variants, a link and a conflict side) and `related --json`; each appears in `docs/json.md` as `` `key` ``.
- Change: `src/config.rs` (client half of C8); `src/client.rs` — `Client::new(server: String, token: String)` (ureq agent: connect timeout 3 s, global timeout 30 s, `http_status_as_error(false)`, `max_redirects(0)`, `proxy(None)` — the server is on the LAN or Tailscale, so proxy variables never route a token elsewhere), `base_url()`, `status()`, `search(&SearchQuery)`, `get_record(id, version: Option<i64>)`, `related(id)`, `add(&RecordContent)`, `edit(id, &EditRequest)`, `confirm(id, &ConfirmRequest)`, `restore(id, &RestoreRequest)`, `link(id, &LinkRequest)`; transport errors → `ClientError::Unreachable(cause)`; non-2xx → `ErrorBody` (else the raw text) → `NotFound` (404), `Conflict` (409), `Rejected` (other). `src/cli/read_commands.rs`, `src/cli/output.rs` (C7), `Command` variants `Status`, `Search`, `Get`, `Related`; `docs/json.md` (new; C6 shapes with one example each, the error body, the exit-code table).
- Verify: `cargo test -j 2 -- --test-threads=2` → green.

### S8 — Write commands: add, link, confirm, restore [AC1, AC5, AC8a, R7]
- Tests first (`tests/cli_write.rs`, new):
  - `add_outside_repo_is_global_unverified_with_client_source` [R7]: stdout matches `^[0-9a-z]{10} v1 \[unverified\] global T$`; stderr has `not a git repository; record scoped global`; `get --json` sources are one `client` source for `test-device`.
  - `add_in_repo_scopes_to_repo`; `add_global_flag_overrides_repo`.
  - `add_reads_body_from_stdin` (`--body -`).
  - `add_with_aliases_and_window` → JSON fields set.
  - `add_with_window_end_before_start_exits_2_and_creates_nothing`.
  - `add_while_database_locked_exits_2_and_creates_nothing`: test connection holds `BEGIN EXCLUSIVE`; `ck add` → exit 2, stderr contains `locked` and the server URL; after `ROLLBACK`, count 0.
  - `link_then_related_both_ways` [AC5]: `ck link A consumes B` → exit 0, line `A v2 …`; `ck related A` has `-> consumes B`; `ck related B` has `<- consumes A`.
  - `link_again_is_unchanged`: second identical link prints `(unchanged)`, version stays 2.
  - `link_to_unknown_target_exits_1_naming_it`; `link_to_itself_exits_2`.
  - `confirm_with_owner_password_sets_confirmed_with_note` [R7, AC8a]: `ck_tty(confirm A --note checked, [OWNER_PASSWORD])` → exit 0, output has `owner password: ` and a line with `[confirmed]`, never the password; JSON sources include `{type: owner, note: checked}`; `updated_by.action` `confirm`.
  - `confirm_without_terminal_exits_2_and_changes_nothing` [AC8a]: plain run (new session) with `OWNER_PASSWORD` piped on stdin and set as `CK_OWNER_PASSWORD` → exit 2, stderr has `terminal`; version and status unchanged.
  - `confirm_with_wrong_password_exits_2_and_changes_nothing` [AC8a]: `ck_tty` typing a wrong password → exit 2, output has `wrong owner password`; version and status unchanged.
  - `restore_brings_back_old_version_as_new` [AC1, AC8a]: v2 made through `Store::write_version` with `client_edit`; `ck_tty(restore A 1, [OWNER_PASSWORD])` → line `A v3 …`; `get --json` body is v1's, `updated_by.restored_from` 1.
  - `restore_without_terminal_exits_2_and_changes_nothing` [AC8a]; `restore_with_wrong_password_exits_2_and_changes_nothing` [AC8a] (`ck_tty`).
  - `restore_unknown_version_exits_1`; `restore_current_version_exits_2`; `confirm_unknown_id_exits_1` — all decided before the prompt, so they run without a terminal.
- Change: `src/cli/write_commands.rs` (new), `Command` variants `Add`, `Confirm`, `Restore`, `Link` (C7). `add` builds `RecordContent` (scope from `repo::detect(cwd)` unless `--global`; times via `parse_time_input`, error exit 2), calls `Client::add`, prints `record_line`. `link` first `get_record(id, None)` for `base_version`, then sends. `confirm`: `get_record(id, None)` (unknown → exit 1), then `password::prompt_password("owner password: ")` (error → exit 2 with the C7 no-terminal message, nothing sent), then `Client::confirm` with `base_version`, `note`, `owner_password`. `restore`: `get_record(id, None)`; `version == head.version` → exit 2 `version <n> is the current version of <id>`; `get_record(id, Some(version))` (unknown → exit 1); prompt; `Client::restore`. All print `record_line(view, changed)`.
- Verify: `cargo test -j 2 -- --test-threads=2` → green.

### S9 — `ck edit` [AC1, AC2]
- Tests first:
  - `src/cli/edit.rs` unit tests — `render_then_parse_round_trips` (window at midnight and at 10:00, aliases, multi-line body); `parse_accepts_date_only_window`; `parse_rejects_unknown_key` (message names it); `parse_requires_front_matter_fences`; `render_lists_id_version_and_status_in_comments`.
  - `tests/cli_edit.rs` (new; `EDITOR` values run through `sh -c`; scripts written into the test dir; `TMPDIR` is a fresh test dir):
    - `edit_saves_new_version_with_same_id_and_sources_then_restore` [AC1]: `ck add` body `alpha`; `EDITOR="sed -i s/alpha/beta/"`; `ck edit A` → exit 0, line `A v2 …`; `get --json`: same ID, body `beta`, sources equal v1's; `ck_tty(restore A 1, [OWNER_PASSWORD])` → body `alpha`, version 3.
    - `edit_without_change_creates_no_version`: `EDITOR=true` → exit 0, stdout `no change`, version 1, `TMPDIR` holds no `ck-edit-*` file.
    - `edit_from_a_stale_version_is_rejected_and_kept` [AC2]: outer editor script runs `EDITOR="sed -i s/alpha/first/" "$CK_BIN" edit "$CK_ID"` and then `sed -i s/alpha/second/ "$1"`; outer `ck edit` → exit 2, stderr contains `version conflict` and a path; that file exists and contains `second`; `get` shows `first` at version 2.
    - `edit_of_confirmed_claim_becomes_unverified`; `edit_of_aliases_only_keeps_confirmed` [R7, D8] — the record is made `confirmed` through `Store::write_version` with `owner_confirm`, so no prompt is involved.
    - `edit_parse_error_keeps_file_and_exits_2`: editor writes `no front matter`; exit 2, stderr names the file, file exists, version 1.
    - `edit_editor_failure_exits_2`: `EDITOR=false` → exit 2, version 1.
    - `edit_unknown_id_exits_1`.
    - `hanging_editor_is_killed_with_its_group`: editor script `sleep 30 & echo $! > "$TMPDIR/editor.pid"; wait`; `run_with_timeout(ck edit A, 2)` returns `timed_out` within 5 s; after 1 s, `/proc/<editor pid>` no longer exists; the record is still at version 1.
    - `backgrounded_editor_child_does_not_hang_the_harness`: editor script `sleep 30 & echo $! > "$TMPDIR/editor.pid"; exit 0` (the sleeper keeps the inherited stdout and stderr); `ck edit` itself finishes (`no change`), yet `run_with_timeout(.., 2)` returns `timed_out` within 5 s and the sleeper is gone after 1 s.
- Change: `src/cli/edit.rs` (new), `Command::Edit`.
  - Document: line `+++`; comments `# ck record <id>, version <n>, status <status>.`, `# Edit the fields and the body, then save and close the editor.`, `# valid_from and valid_until: RFC 3339 or YYYY-MM-DD; delete the line for none.`, `# scope: "global" or a repo identity such as "github.com/owner/repo".`; `toml::to_string(&EditHeader)`; line `+++`; body; final `\n`. `#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)] struct EditHeader { kind: String, title: String, #[serde(default)] aliases: Vec<String>, scope: String, valid_from: Option<String>, valid_until: Option<String> }`; window bounds rendered with the `W` rule (C7).
  - `parse_document(text) -> Result<RecordContent, String>`: first line must be `+++`; header ends at the next `+++` line; body is the rest minus one trailing `\n`; times via `parse_time_input`; then `normalize()`.
  - Flow: `get_record(id, None)` (malformed or unknown ID → exit 1); create `<temp_dir>/ck-edit-<id>-v<n>-<6 random base32>.md` with `create_new` and mode `0o600`; run `sh -c "<VISUAL or EDITOR or vi> \"$1\"" sh <path>` with inherited stdio; non-zero exit → exit 2 `editor exited with <status>; your edit is kept at <path>`; parse error → exit 2 `<error>; your edit is kept at <path>`; parsed content equal to the normalized original → print `no change`, delete the file, exit 0; else `PUT` with `base_version` n; 409 → exit 2 `version conflict: <id> is now at version <m> (you edited version <n>); your edit is kept at <path> (server <url>)`; other errors keep the file and name it; success deletes the file and prints `record_line`.
- Verify: `cargo test -j 2 -- --test-threads=2` → green.

### S10 — README and release check [AC9]
- Check (no failing test possible: docs and build): `README.md` (new) covers build, `server.toml` with a LAN or Tailscale `listen` address, `ck device add`, `ck owner set-password` (and that `confirm`/`restore` ask for it at a terminal), client `config.toml` or `CK_SERVER`/`CK_TOKEN`, each command, exit codes, a link to `docs/json.md`, and that traffic is plain HTTP so a Tailscale address is the recommended listen address.
- Verify:
  - `cargo build --release -j 2` → one executable `target/release/ck`; `target/release/ck --version` → `ck 0.1.0`.
  - Release smoke in a temp dir: `target/release/ck device add smoke --db $D/ck.db` → token; `target/release/ck serve --db $D/ck.db --listen 127.0.0.1:0` in the background; then `CK_SERVER=<printed url> CK_TOKEN=<token> target/release/ck add --global --kind fact --title Smoke --body hello`, `… search hello`, `… get <id>`, `… status` → exit 0 each; stop the server.
  - `cargo test -j 2 -- --test-threads=2`, `cargo clippy --all-targets -j 2 -- -D warnings`, `cargo fmt --check` → all clean.

## Risks
- Plain HTTP (D2): on a shared LAN a token can be sniffed — README recommends the Tailscale address; TLS can be added later behind `Client` without changing commands.
- The owner password crosses the network in the confirm or restore request body over plain HTTP (D2, D24), like the device token — README recommends the Tailscale address.
- An agent started from the owner's terminal has that controlling terminal, so its `ck confirm` shows the prompt there and blocks until someone types or the harness times out; it still cannot supply the password. README says to answer only prompts you started.
- Any device can trigger the throttle with wrong passwords and lock owner actions for at most 300 s (D25) — accepted for one owner; the counter resets on the first right password after the wait.
- One SQLite connection behind a mutex (D3)
- One SQLite connection behind a mutex (D3) could queue reads behind writes once extraction runs — writes are single short transactions here; `hybrid-search` measures p95 and can add a read pool inside `Store`.
- FTS query syntax injection — terms are reduced to alphanumerics and quoted (`query_syntax_is_inert`).
- Tests start real `ck serve` processes: the only side effects are temp-dir databases and loopback ports; `HOME`, `XDG_*`, `TMPDIR` and `CK_*` are overridden so the developer's config, git `insteadOf` rules and real server are never touched; nothing listens beyond `127.0.0.1`.
- Clock-free tests: no test depends on wall-clock values except the 2 s busy timeout, which tests wait out once each (S3, S6, S8).
- First build compiles bundled SQLite (about a minute with `-j 2`) and downloads crates; the worker needs crates.io access once.
- A DeepSeek worker may stub or weaken a test to pass — every Step names its tests; the review reruns the suite and reads the diff.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S3 (`restore_copies_old_snapshot_as_new_version`), S8 (`restore_brings_back_old_version_as_new`), S9 (`edit_saves_new_version_with_same_id_and_sources_then_restore`) |
| AC2 | S3 (`stale_base_version_is_conflict_and_writes_nothing`), S6 (`second_edit_from_same_base_is_409_and_first_kept`), S9 (`edit_from_a_stale_version_is_rejected_and_kept`) |
| AC3 | S2, S4, S7 (three `search_*` clone tests) |
| AC4 | S4, S7 (`search_exact_id_and_alias_rank_first`, `search_prints_at_most_five_lines`, `search_json_has_documented_shape`, `documented_json_fields_appear_in_docs`) |
| AC4a | S4 (`global_all_terms_match_outranks_repo_one_term_match`, `equally_relevant_repo_record_ranks_first`, `strong_global_match_outranks_weak_repo_match`), S7 (`search_ranks_by_relevance_with_repo_boost`) |
| AC5 | S3, S7 (`related_lists_links_both_ways_with_type`), S8 (`link_then_related_both_ways`) |
| AC6 | S3 (`conflict_view_shows_both_sides`), S7 (`get_shows_validity_window`, `get_shows_both_conflict_sides`, `unverified_is_marked_everywhere`) |
| AC7 | S7 (`stopped_server_exits_2_naming_url`, `search_with_no_hit_exits_1`) |
| AC8 | S5, S6 (`request_without_token_…`, `revoked_token_…`, `serve_binds_only_configured_address`, `serve_refuses_all_interfaces`) |
| AC8a | S11 (`confirm_api_requires_owner_password`, `restore_api_requires_owner_password`, `owner_password_not_set_is_403`), S8 (`confirm_without_terminal_…`, `confirm_with_wrong_password_…`, `confirm_with_owner_password_…`, `restore_without_terminal_…`, `restore_with_wrong_password_…`, `restore_brings_back_old_version_as_new`) |
| AC9 | S1, S6, S10 |
| R10a owner password: salted slow hash, set on the server host, wrong changes nothing, repeated failures slowed | S11 (`src/owner.rs` tests, `set_password_*`, `repeated_wrong_passwords_are_throttled`, `Throttle` unit tests, `owner_password_change_applies_without_restart`) |
| Edge: no git remote → global, said in `--json` | S2, S7 (`search_outside_repo_says_so_in_json`), S8 (`add_outside_repo_…`) |
| Edge: several remotes → `origin` | S2 (`detect_uses_origin`) |
| Edge: unknown ID → exit 1 naming it | S7, S8, S9 |
| Edge: edit with no change → no version | S9 (`edit_without_change_creates_no_version`) |
| Edge: edit after a newer save → conflict, temp file kept | S9 (`edit_from_a_stale_version_is_rejected_and_kept`) |
| Edge: database locked or corrupt → exit 2, no partial write | S3, S6 (`locked_database_…`, `corrupt_database_…`), S8 (`add_while_database_locked_…`) |
| R11 `ck status` | S6, S7 |

## Changes after build
- check: the editor group-kill tests treat a zombie as gone — under `unshare -Urpf` with `cargo test` last in a `bash -c` `&&` list, bash execs cargo as the namespace's pid 1, which never reaps orphans, so `/proc/<pid>` of a killed sleeper stays.
- check: the test harness kills a process group with `libc::killpg` after a checked `pid_t` conversion (group ≤ 1 refused), never `kill(1)` (Tests deadlines; procps-ng 4.0.4 turns `kill -KILL -12345` into `kill(-1)`). `rusqlite` is also a dev-dependency (integration tests hold `BEGIN EXCLUSIVE`); `Store::open` retries the WAL pragma on busy for `BUSY_TIMEOUT` (C3); `search_json_has_documented_shape` compares keys as a set (serde_json sorts keys).
- check: S4/S7 ranking tests use non-exact titles and assert `match: keyword`, so they exercise the keyword tiers; new S4 `repo_boost_lifts_a_slightly_weaker_repo_record` shows the global record first without a repo and the repo record first with it (D9).
- check: `ck link` validates the target ID format before any request (D21); S8 `link_to_malformed_target_exits_1_before_any_request`.
- check: every CLI error prints on one line (D22), and a failed response-body read names the server URL (R9).
- check: `ck device` / `ck owner set-password` with `--db` still require an explicit `--config` to exist and parse (C8).
- check: `server::serve` itself refuses an empty listen list and unspecified addresses before opening the database (S6 "validate listen", D14).
- check: empty sections print `sources: none` and `conflict with: no linked record` on one line (C7).
- check: S3 `write_replaces_head_aliases_links_and_fts` also replaces a link and checks both directions; S7 `get_older_version` gives v1 and v2 different bodies.
- check: `canonical_identity` strips every trailing `.git` (S1 said one), so it is idempotent — the client, the route and the store each canonicalize a scope, and strip-one made a `x.git.git.git` remote's records unfindable from that same clone (R4, AC3, D11); S1 `canonical_identity_is_idempotent`, S4 `repeated_git_suffix_scope_is_found_from_the_same_remote`. The known-host path lowercasing now runs before the suffix stripping, so `github.com/acme/X.GIT` canonicalizes to `github.com/acme/x` in one pass (Codex r3). That lowercasing is ASCII-only (these hosts allow only ASCII names): Unicode lowercasing can grow the byte length past the 300 limit or fold a final sigma differently with and without `.git`, so a second pass could reject or change an identity (Codex r4).
- check: `run_tty` starts its deadline at spawn and caps each prompt and echo wait by it; on a missed prompt or the deadline it kills the pty child's group and reaps it; the final drain is capped at 2 s (Tests deadlines, S11).

## Review round 1 — 2026-12-07
- Accepted (Major, repo identity): path case is now kept except on `github.com`, `gitlab.com`, `bitbucket.org`; host always lowercased (D11, S1 `is_repo_identity`, S2 table with a case-distinct negative case).
- Pushed back (same finding, ports): dropping the port stays — an SSH and an HTTPS remote of one repo never share a port, and R4 requires them equal; two repos at the same host and path on different ports is not a case worth breaking that for.
- Accepted (Major, ranking): D9 now follows R5 literally — exact groups, then keyword matches scope by scope (repo, global, other), AND before OR inside each scope; S4 tests `repo_partial_match_ranks_above_global_full_match`, `all_terms_rank_before_any_term_within_a_scope`, `repo_match_survives_many_global_matches` replace `all_terms_rank_before_any_term`. Relevance-over-scope is an owner question, listed as an open item, not built.
- Pushed back (Major, owner trust boundary): the brief settles it — R7 and the parent AC3 name `ck confirm`/`ck restore` as owner actions and R10 makes the device token the only CLI credential. D7 now states the trust assumption instead of claiming clients cannot reach owner evidence; Risks records that an agent holding a device token can run them. Gating them behind a separate owner credential would be a product change: open item for the owner.
- Accepted (Minor, proxies): `Client` and the test agent use `proxy(None)` (client also `max_redirects(0)`); tests remove proxy variables and set `CK_SERVER`/`CK_TOKEN` explicitly.
- Accepted (Minor, deadlines): `run_with_timeout` drains output on threads and kills and reaps after 20 s; server start waits for the `listening on` line with a 10 s deadline; the test HTTP agent has explicit timeouts.
- Own lens: `related` with no links names the ID on stderr (C7).
- status: in-progress

## Review round 2 — 2026-12-07
- Codex conceded both round 1 push-backs (ports; device-token trust assumption) and confirmed the scope-first ranking matches R5.
- Accepted (Major, NEW, scope canonicalization): S1 now builds `repo::canonical_identity`, used by `normalize_remote` (S2), by `RecordContent::normalize` (stored scopes are canonicalized, not just checked) and by the search `repo` parameter; `is_repo_identity` means "already canonical"; S1 tests `canonical_identity_table`, `is_repo_identity_means_already_canonical`; S6 test `scope_is_canonicalized_on_write`.
- Accepted (Minor, NEW, restore): restore always writes a new version (R3), even when the old state equals the head; restoring the current version is a 400; S3 `restore_of_state_equal_to_head_still_creates_version`, S8 `restore_current_version_exits_2`.
- Accepted (Minor, REPEAT, deadlines): test commands run in their own process group and a timeout kills the group, reaps and joins readers; S9 `hanging_editor_is_killed_with_its_group`.
- status: in-progress

## Review round 3 — 2026-12-07
- Codex conceded both push-backs again and confirmed D9 matches R5; no Blocker or Major.
- Accepted (Minor, NEW, migration race): the migration loop reads `user_version` inside each `Immediate` transaction (C3); S3 `concurrent_open_migrates_once`.
- Accepted (Minor, NEW, test contradiction): S1 `normalize_rejects_bad_fields` now uses `https://github.com/x`; new `normalize_canonicalizes_scope` (`GitHub.com/X.git` → `github.com/x`).
- Escalations still open for the owner (not built, not blocking): relevance vs scope precedence in R5 (D9); a separate owner credential for `ck confirm`/`ck restore` (D7).
- Verdict: "Correct these two localized defects before implementation; no architectural redesign is needed." Both corrected above.
- status: converged

## Review round 4 — 2026-12-07
- Second review run, on the plan amended for the owner's answers to brief Q2 (relevance ranking with repo boost, AC4a) and Q3 (owner password for `ck confirm`/`ck restore`, R10a, AC8a): D7, D9, D23–D27, C1–C3, C5, C7, Tests, S4, S6, new S11, S7–S10, Risks, Coverage.
- Codex conceded the ports push-back again; Q3 resolves the earlier owner-trust escalation; it called the relevance tiers solid.
- Accepted (Major, NEW, owner-check race): verification is serialized — `OwnerGate::check_blocking` holds the throttle mutex (`try_lock`) from the throttle check through Argon2 to the counter update inside one `spawn_blocking`, so cancellation cannot skip counting and at most one Argon2 runs; a concurrent attempt gets 429 (D25, C5); S11 unit tests `busy_gate_refuses_without_reading_the_store`, `throttled_gate_refuses_even_the_right_password`, `right_and_wrong_passwords_update_the_counter`, integration `concurrent_wrong_passwords_never_exceed_the_free_attempts`.
- Accepted (Minor, NEW, pty echo race): `run_tty` waits until the pty's termios shows `ECHO` off (`libc::tcgetattr` on the master fd) before typing; probed: echo was off on the first poll after the prompt.
- status: in-progress

## Review round 5 — 2026-12-07
- Codex confirmed the serialized owner gate closes the round 4 race and conceded both earlier push-backs.
- Accepted (Major, NEW, listen guard): an IPv4-mapped wildcard (`[::ffff:0.0.0.0]`) would pass a plain `is_unspecified()` check and open every IPv4 interface on a dual-stack socket; listen validation now checks `IpAddr::to_canonical().is_unspecified()` before binding (D14, C8); S6 `listen_rejects_unspecified_addresses` and `serve_refuses_all_interfaces` cover `[::ffff:0.0.0.0]`, `listen_accepts_mapped_specific_address` keeps `[::ffff:127.0.0.1]` allowed.
- status: in-progress

## Review round 6 — 2026-12-07
- No Blocker or Major. Codex called the version check, FTS updates, serialized password verification and mapped-wildcard guard sound, and conceded the earlier push-backs.
- Accepted (Minor, NEW, conflict-side window): `ConflictSide` carries `valid_from`/`valid_until` (C6), so a time-bounded opposing claim shows its window in text and JSON (R8); S3 and S7 fixtures give the other side a window and assert it.
- Accepted (Minor, REPEAT, deadlines): one absolute deadline covers child exit and output draining; on expiry the group is killed even after its leader exited and reader shutdown is bounded; S9 `backgrounded_editor_child_does_not_hang_the_harness`.
- Verdict: "Correct these two localized gaps before implementation; no architectural redesign is needed." Both corrected above.
- status: converged
