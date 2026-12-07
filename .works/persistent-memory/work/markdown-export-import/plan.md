# Markdown export and import — plan

Status: ready
Contract: brief.md
Scout: .works/persistent-memory/scout-context-knowledge.md, .works/persistent-memory/work/markdown-export-import/scout-context-knowledge.md
Review: converged — 6 rounds (Codex `sol`, high). Round 6: "Verdict: Safe to implement".

## Approach
Add two server-host commands to the `ck` crate, `ck export <dir> [--push]` and `ck import <dir> [--replace]`. Like `ck device add`, they open the server's SQLite database directly (core-server D13), so import needs no network and no running server. Branch `feat/markdown-export-import` from `main` after `session-collect` and `extraction-worker` have merged. This child adds no migration and no route. It appends two CLI variants and adds new files, plus visibility-only edits to four `store::records` helpers, two `cli::server_commands` functions and, when they are private, extraction-worker's Decide and `Progress`. The format mirrors `ck edit`: TOML front matter between `+++` lines, then the body (core-server D18). Each file is one full version snapshot, mirroring `record_versions` (core-server D4). Current versions live in `records/<scope>/`, earlier ones in `history/<id>/`. Sources and links are serialized from the model types, so the export follows the model. Export reads one SQLite snapshot and writes only files whose bytes changed, then deletes stale ones, so an unchanged store produces no Git diff. Import is two passes. The first validates every file and lists every problem without writing. The second inserts everything in one IMMEDIATE transaction and rebuilds aliases, links and FTS through the write path's own helpers. Any failure rolls back, so the old store stays intact until commit.

Seams for later children: `consolidation` (#7) schedules `portable::export::export(&Store, dir, &ExportOptions)` on its own `Store::open` connection; the format is documented in `docs/export.md`. `hybrid-search` (#5) must classify its vector table in `store::portable::RECORD_TABLES` (the S2 classification test fails until it does) and rebuild vectors after an import (R6).

## Decisions
- D1 — Export and import open the database file on the server host (`--db`/`--config`, resolved by `config::resolve_db_path`, as `ck device add` does). Rejected: HTTP routes driven by a device-token client. Import would then need the network, which contradicts R4 and AC1. Any agent holding a token could also replace the store.
- D2 — No schema migration, no server route, no new crate. CLI changes append `Command::Export` and `Command::Import` after whatever variants the merged children added, and append match arms. The roadmap's predicted conflicts (migrations, routes) do not arise.
- D3 — Layout (C3). `ck-export.toml` marks a ck export. `records/global/` and `records/repos/<identity segments>/` hold one `<title-slug>-<id>.md` per record (the current version). `history/<id>/<NNNN>.md` holds each earlier version. A directory listing then shows titles, grouped by scope. A history path never moves when a record changes scope or title. ck owns `records/` and `history/`: it rewrites them and deletes stale files there. Nothing else in `<dir>` is touched. Archived records are written like the others, with `status = "archived"`. Each of the two trees also carries a fixed `.gitattributes` (C3, D13). Rejected: ID-only file names plus generated index READMEs (more generated files for the same browsing), and all versions in one growing file per record (every new version rewrites the old text, which makes the diff noisy).
- D4 — Each file holds one full version: front matter fields mirror the `record_versions` columns (C2), and `links`/`sources` are `Vec<model::Link>`/`Vec<model::Source>` serialized as they are. A field a later child adds to `Source`, `Quote` or `Link` then flows into the export. A field added to `RecordContent`, `RecordState` or `Change` breaks the build of `format.rs` (C2 drift guard) until the format carries it. The AC1 round-trip test catches any remaining drift. The record file also carries the record's `created_at`, so the head row is restored exactly. Rejected: per-source export DTOs (they drift from the model).
- D5 — The header ends at the first `+++` line whose preceding text parses as a `toml::Table`. toml 1.2.3 writes strings that contain a newline as multi-line `"""` strings, so a quoted `+++` line appears raw in the header (scout probe). `ck edit`'s rule ("first `+++` line") would cut such a header. A prefix that ends inside an open multi-line string never parses, so the first parseable prefix is the real header. Rejected: escaping (the serializer has no option for it, and `'''` literal strings cannot escape).
- D6 — Unknown keys are invalid everywhere. At the top level, `#[serde(deny_unknown_fields)]` handles them, as in `EditHeader`. Nested keys (`links[i]`, `sources[i]`, `sources[i].quotes[j]`) are checked by comparing the raw `toml::Table` with `toml::Table::try_from(&header)` key by key. The model types silently drop unknown keys (scout probe), so a typo in a hand edit would otherwise lose data.
- D7 — Stable output (R3). Nothing time-dependent is written. Records are processed in ID order and versions in number order. Vectors keep their stored order. A file is rewritten only when its bytes differ, and stale files are deleted. Exporting an unchanged store therefore changes no file. Re-exporting an imported store reproduces the export byte for byte (S4 test).
- D8 — Import runs in two passes (C6). Pass 1 parses and validates every file. It keeps only an index (paths, IDs, version numbers, creation times, the SHA-256 of each file's bytes), lists every problem, and opens no write transaction. Pass 2 re-reads one record at a time, in `(created_at, id)` order, inside one transaction. It imports a file only when its bytes still hash to pass 1's digest, so exactly the validated bytes are written: a file edited, replaced or swapped for a symlink between the passes rolls the import back. Memory stays bounded at the 50k-record scale of the parent AC18. The insert order approximates the original `seq` order, which search uses for ties. Rejected: holding every parsed version in memory (hundreds of MB at that scale), and validating inside the write transaction (a write before validation finishes, and the write lock held while problems are collected).
- D9 — One `BEGIN IMMEDIATE` transaction with `PRAGMA defer_foreign_keys = ON` (C4). Inside it: the empty check, then with `--replace` deleting every row of `RECORD_TABLES`, then inserting heads, versions and derived rows (`replace_derived`, `insert_fts`), then `COMMIT`. Deferred FKs let a link name a record inserted later. At commit, any remaining violation fails `COMMIT`, and dropping the transaction rolls back (scout probe). Readers keep the old snapshot until commit, and a crash leaves the old store, so R5's "recoverable until the import succeeds" holds. Devices, the owner password, sessions and every other kept table are untouched. Rejected: building a new database file and swapping it in (a running `ck serve` keeps the old file open, and devices, owner and sessions would need copying), and a separate backup copy (the rollback already keeps the old store).
- D10 — "Empty" means no row in `records`. Import validates first: pass 1 runs before the database is even opened, so invalid input never creates, migrates or touches the target file. It then opens the store and checks emptiness inside the import transaction, before pass 2 reads anything. A record added meanwhile by a running server therefore still causes a refusal.
- D11 — Every table is classified. `RECORD_TABLES` (`links`, `record_aliases`, `records_fts`, `record_versions`, `records`) is cleared and rebuilt on `--replace`. Everything else is kept. Rule for the builder and later children: a table whose rows exist only because of a record (derived per-record data such as aliases, links, FTS, usage counts or vectors) goes in `RECORD_TABLES`. A table of inputs or operational state (devices, owner, sessions, turns, collect runs, jobs, findings) is kept. A kept table with an FK to `records` stays kept: the deferred FK check then refuses a replace that would orphan its rows. Work in a kept table that was prepared against specific record versions is undone by `reset_record_work` (C4). It runs in the replace transaction after every history is inserted. Such work is a lease or a cached `(id, version)` decision: a replace can put different content under the same ID and version, and extraction-worker's Final check compares only those pairs, so the work must be redone against the imported records. For extraction-worker (its final plan: C5 `Progress`, C7 lifecycle), two things happen. First, every `running` job returns to `pending` with `lease`, `lease_expires_at` and `worker` cleared, the effect of its `release_worker_leases` for every worker, so the old worker's submit fails with `lease_lost`. Second, every job that is not `done` and whose step is `judge` (pending, failed or just released) loses its cached judgments: `batch` is cleared, every `decided` and `judged_against` entry becomes `None`, `rejudges` becomes 0, and the `retarget` map is emptied. Decide then runs again on it against the imported records, because extraction-worker runs Decide only once, when the last extract step is submitted. Findings, summary, state, step, `failures` and `retry_at` are kept, so the next claim or retry judges whatever Decide left undecided (or runs Final check when nothing is). A job at step `extract` holds no decisions yet (Decide has not run), so it needs only the lease reset. An import without `--replace` goes into a store with no records, so no cached pair can name imported content, and it runs no reset. The builder applies this rule to the merged extraction-worker schema and records the result in the build report. The S2 test `every_table_is_classified` fails on any unlisted table.
- D12 — Import keeps IDs, version numbers, every timestamp, actions, devices and `restored_from` exactly. Content is stored as `RecordContent::normalize()` returns it. That is idempotent on stored content, so a round trip is exact, and a hand edit is normalized the way `ck edit` normalizes it. Link targets in every version must name a record in the same import. Link types pass the store's own check and keep their exact stored string, padding included, because the store keeps it so (C2).
- D13 — Git runs through the `git` CLI (`std::process::Command`), as `repo::detect` does (C7). For `--push`, `<dir>` must be the top directory of a Git work tree with an `origin` remote. This is checked before anything is written, together with a refusal when the index already holds staged changes outside the export's own paths (`ck-export.toml`, `records/`, `history/`). Each run stages only those paths, with `git add -A --force`, so ignore rules (`.gitignore`, `.git/info/exclude`, the global excludes file) can never leave records out of the backup. An untracked file elsewhere in the repo (a database, notes) is never staged (scout probe 2). Git must keep the files byte for byte, because a body may hold `\r\n` (`normalize` trims only the end). `records/.gitattributes` and `history/.gitattributes` unset `text`, `filter`, `ident` and `working-tree-encoding`. That outranks the root `.gitattributes` and the global attributes file on commit and on checkout of a fresh clone (scout probe 3). After staging, and before the no-change test, every managed file's index blob must equal `git hash-object --no-filters` of the file, unchanged files included: a filter can turn a changed file back into HEAD's bytes, and the index would then show no change. Only `.git/info/attributes` can still override, and the check then refuses to commit. It commits only when `git diff --cached --quiet` reports changes. It then pushes `origin HEAD` on every `--push` run, so a commit whose push failed goes out on the next run (brief edge). Git runs with stdin null (only `hash-object --stdin-paths` gets its paths through a pipe) and `GIT_TERMINAL_PROMPT=0`, with `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` removed. When `user.name` or `user.email` is unset, it falls back to the identity `ck <ck@localhost>` (an unset identity fails `git commit`, per the scout probe). The remote is the export repo's own `origin`: ck stores no Git URL or credential. Rejected: the `git2` crate (a new C dependency), and a remote URL in ck config.
- D14 — Commit message: subject `ck export: <a> added, <u> updated, <r> removed`, counted per record ID from the staged record files. A move between scope directories counts as updated. The body has one line per changed record, `added|updated <id> <title>` or `removed <id>`, sorted by ID, at most 50 lines, then `and <n> more`.
- D15 — Export refuses a database path that does not exist: a mistyped `--db` would otherwise create an empty store, and `--push` would publish the deletion of every record. It also refuses a `<dir>` whose `records/` or `history/` exists without a valid marker, because the sweep would delete foreign files. An existing `ck-export.toml` counts only when it is a regular file (not a symlink) that passes `parse_marker`. An empty, malformed, unsupported-format or symlinked marker is refused before anything is deleted or written. It never follows a symlink inside the trees it owns; it removes such links first.
- D16 — Import prints each problem on its own stderr line, `ck: <path relative to dir>: <message>` (each message a single line), and then the final one-line failure. That keeps core-server D22's one line per error while listing every problem (R5).
- D18 — One writer per export directory. Export holds an exclusive `std::fs::File::try_lock` on the directory itself (`File::open(dir)`), from the marker check through the push. Import holds a shared `try_lock_shared` on it through both passes. A busy directory is refused at once: `another ck export or import is using <dir>`. Two exports therefore never sweep each other's files, and an import never reads a half-written export. It needs no lock file in the repo (scout probe 4: flock on a directory fd works across processes). Rejected: waiting for the lock (a scheduled run that waits could hang behind a stuck one), and a lock file in the export (it would show up in `git status`).
- D17 — AC1's "networking disabled": the test runs `ck import` under `unshare --user --map-root-user --net` (scout probe: works, also nested in the suite's `unshare -Urpf`). It imports into the database of a running, empty `ck serve`, then compares `ck get --json` for every record and version from both servers. The same wrapper running `ck status` against that server exits `2`, which proves the import ran with no network.

## Contracts

### C1 — Module layout
| Path | Holds |
|---|---|
| `src/lib.rs` (changed) | append `pub mod portable;` |
| `src/portable/mod.rs` (new) | `pub mod export; pub mod format; pub mod git; pub mod import;` |
| `src/portable/format.rs` (new) | marker, `VersionHeader`, `render`, `parse`, paths (C2, C3) |
| `src/portable/export.rs` (new) | `ExportOptions`, `ExportReport`, `export` (C5) |
| `src/portable/import.rs` (new) | `ImportOptions`, `Problem`, `ImportFailure`, `import`, `scan`, `apply` (C6) |
| `src/portable/git.rs` (new) | `check_push_target`, `Commit`, `commit_all`, `push`, `summary` (C7) |
| `src/store/mod.rs` (changed) | append `pub mod portable;` to the module list |
| `src/store/portable.rs` (new) | `impl Store`: snapshot reads and the import transaction (C4) |
| `src/store/records.rs` (changed) | visibility only: `struct Snapshot` and its three fields, `fn insert_version`, `fn replace_derived`, `fn insert_fts` become `pub(super)` |
| `src/cli/mod.rs` (changed) | `pub mod portable_commands;`; `Command::Export`, `Command::Import` and their match arms appended (C8) |
| `src/cli/server_commands.rs` (changed) | `fn db_path` and `fn open_store` become `pub(crate)` |
| extraction-worker's job module (changed only if needed) | visibility only: Decide and `Progress` become `pub(crate)` when they are private (C4 `reset_record_work`) |
| `src/cli/portable_commands.rs` (new) | `export`, `import` (C8) |
| `tests/export_import.rs` (new) | integration tests; their helpers live in this file (C9); `tests/common/mod.rs` is not changed |
| `docs/export.md` (new), `README.md` (changed) | format, layout, commands (S6) |

### C2 — File format (`src/portable/format.rs`)
- `pub const MARKER: &str = "ck-export.toml";` `pub const MARKER_TEXT: &str = "# Context Knowledge export. ck import <this directory> rebuilds a ck store from it.\nformat = 1\n";`
- `pub fn parse_marker(text: &str) -> Result<(), String>`: a `#[serde(deny_unknown_fields)] struct Marker { format: i64 }`. `format != 1` → `unsupported export format <n>`.
- Header, field order = output order, `#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)] struct VersionHeader`:

| Key | Type | Source |
|---|---|---|
| `id` | `String` | `StoredRecord::id` |
| `version` | `i64` | this version's number |
| `kind`, `title`, `scope` | `String` | `RecordContent` |
| `status` | `model::Status` | |
| `aliases` | `Vec<String>`, `#[serde(default)]` | |
| `valid_from`, `valid_until` | `Option<Timestamp>` | omitted when `None` |
| `created_at` | `Option<Timestamp>` | record file only: `StoredRecord::created_at` |
| `updated_at` | `Timestamp` | when this version was saved: `StoredRecord::updated_at` |
| `action` | `model::Action` | `Change::action` |
| `device` | `Option<String>` | `Change::device` |
| `restored_from` | `Option<i64>` | `Change::restored_from` |
| `links` | `Vec<model::Link>`, `#[serde(default)]` | `RecordState::links` |
| `sources` | `Vec<model::Source>`, `#[serde(default)]` | `RecordState::sources` |

- `pub fn render(record: &StoredRecord, current: bool) -> Result<String, String>` returns `"+++\n" + toml::to_string(&header) + "+++\n" + body + "\n"`. `created_at` is `Some` only when `current`. Serializer errors are returned, never unwrapped.
- Drift guard (D4): `render` destructures `RecordContent { .. }`, `RecordState { .. }` and `Change { .. }` naming every field, without a `..` rest pattern, and `parse` builds them with full struct literals. A field added to any of them later is then a compile error here, not a silently lossy export.
- `pub struct ParsedFile { pub id: String, pub version: i64, pub created_at: Option<Timestamp>, pub updated_at: Timestamp, pub state: RecordState, pub change: Change }`.
- `pub fn parse(text: &str) -> Result<ParsedFile, String>`. Each error is one line:
  1. `text` must start with `"+++\n"`, else `the file must start with a +++ line`.
  2. The header is the text up to the first line equal to `+++` whose preceding text parses as `toml::Table` (D5). No such line: return the first candidate's TOML error, or `missing the closing +++ line` when there is no `+++` line.
  3. `toml::from_str::<VersionHeader>(header)`. On error: `line <n>: <error.message()>`, where `n` = 2 + the number of `\n` before `span().start` (file line numbers), or just the message without a span.
  4. Unknown-key check (D6): `unknown key <path>` (e.g. `sources[0].quotes[1].bogus`).
  5. The body is everything after the fence line, with one trailing `\n` stripped (as `cli::edit::parse_document` does).
  6. `RecordContent { .. }.normalize()` error → `invalid record: <error>`. `ids::is_valid_id(id)` false → `invalid id "<id>"`. `version < 1` → `version must be at least 1`. `restored_from` outside `1..version` → `restored_from <r> must be between 1 and <version - 1>`.
  7. Each link: `model::validate_link_type(type)` must succeed (else `invalid link type "<t>"`). That is the store's own check (`validate_links`), and the type is kept exactly as written: the store checks the trimmed value but stores the string it was given, so `" consumes "` is valid and stays padded; the target must pass `ids::is_valid_id` (`invalid link target "<t>"`) and differ from `id` (`links to itself`); no duplicate `(type, target)` (`duplicate link <type> <target>`).
  - Target existence is checked by import (C6), not here.

### C3 — Paths (`src/portable/format.rs`)
- `pub fn record_path(scope: &str, title: &str, id: &str) -> PathBuf` = `records/` + `scope_dir(scope)` + `record_file_name(title, id)`.
- `scope_dir`: `"global"` → `global`. Otherwise `repos/` + one directory per `/`-separated segment of the identity. Each segment keeps bytes in `[A-Za-z0-9._-]` and replaces every other byte with `_`. An empty segment or one starting with `.` gets a leading `_` (never `.`, `..` or `.git`). The segment is cut to 100 bytes. A segment ending in `.md` gets a trailing `_` (a directory never collides with a record file). The mapping is cosmetic: import reads the scope from the front matter.
- `record_file_name(title, id)`: slug = each ASCII alphanumeric char lowercased, every other char becomes `-`; runs of `-` collapse; `-` is trimmed from both ends; the slug is cut to 60 bytes and trailing `-` trimmed again. The name is `<slug>-<id>.md`, or `<id>.md` when the slug is empty.
- `pub fn history_path(id: &str, version: i64) -> PathBuf` = `history/<id>/<version as {:04}>.md` (`0001.md`, `10000.md`).
- `pub const GIT_ATTRIBUTES: &str = "# Written by ck export: Git stores these files byte for byte.\n* -text -filter -ident -working-tree-encoding\n";`. It is written as `records/.gitattributes` and `history/.gitattributes`.
- `pub fn id_from_record_file_name(name: &str) -> Option<&str>`: the name ends in `.md`; its stem's last 10 bytes (via `str::get`) pass `ids::is_valid_id`; and the stem is exactly those 10 bytes or ends in `-` + them.

### C4 — Store API (`src/store/portable.rs`, `impl Store`)
- `pub const RECORD_TABLES: &[&str] = &["links", "record_aliases", "records_fts", "record_versions", "records"];` (D11).
- `fn reset_record_work(transaction: &rusqlite::Transaction<'_>) -> Result<(), StoreError>` (private; D11): `import_histories` runs it after every history is inserted, only with `replace`. On a base without job tables it does nothing. With extraction-worker (final plan):
  1. `UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL, worker = NULL WHERE state = 'running'`.
  2. For each row of `SELECT id, progress FROM jobs WHERE state != 'done' AND step = 'judge'`: deserialize its `Progress`, clear `batch`, set every `decided` and `judged_against` entry to `None`, `rejudges` to 0, and empty the whole `retarget` map (its exclusions and offers came from judgments against the replaced records, and a judge claim applies them after building fresh candidates). Then run extraction-worker's Decide on it inside this transaction, and write `progress` (and `updated_at`) back. Decide is extraction-worker's own function: when it or `Progress` is private, it becomes `pub(crate)`, a visibility-only edit.
  The builder maps both steps to the merged API and records the mapping in the build report.
- `pub struct ReadSnapshot<'a> { _transaction: rusqlite::Transaction<'a> }` and `pub fn read_snapshot(&self) -> Result<ReadSnapshot<'_>, StoreError>` = `Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)`. SQLite fixes the snapshot at the first read after `BEGIN DEFERRED`, not at `BEGIN`. From that read on, while the guard lives, every read on this store sees one snapshot, and dropping the guard rolls the read transaction back. `export` reads `record_ids` first, so its snapshot starts there.
- `pub fn record_ids(&self) -> Result<Vec<String>, StoreError>`: `SELECT id FROM records ORDER BY id`.
- `pub struct RecordHistory { pub id: String, pub created_at: Timestamp, pub versions: Vec<StoredRecord> }` (versions `1..=current` in order; the last is the head).
- `pub fn record_history(&self, id: &str) -> Result<Option<RecordHistory>, StoreError>`: `get_record(id)` for the head, then `get_version(id, v)` for `v in 1..head.version`. A missing version → `StoreError::Data("record <id> is missing version <v>")`.
- `pub struct ImportCounts { pub records: usize, pub versions: usize, pub replaced: i64 }`.
- `pub enum ImportError { NotEmpty(i64), Input(String), Store(StoreError) }` with `Display` and `From<StoreError>`.
- `pub fn import_histories<I>(&mut self, histories: I, replace: bool) -> Result<ImportCounts, ImportError> where I: IntoIterator<Item = Result<RecordHistory, String>>`:
  1. `let transaction = self.conn.unchecked_transaction()?` (IMMEDIATE), then `transaction.pragma_update(None, "defer_foreign_keys", true)?`.
  2. `existing = SELECT COUNT(*) FROM records`. When `existing > 0` and not `replace` → `Err(NotEmpty(existing))`.
  3. When `replace`: `DELETE FROM <t>` for each `t` in `RECORD_TABLES`.
  4. For each item: `Err(message)` → `Err(Input(message))`. For `Ok(history)`, check that `versions` is non-empty and `versions[i].version == i + 1`, else `Input`. Insert the head with the same columns as `insert_head`, but with `created_at = history.created_at` and `updated_at = head.updated_at`. Then `insert_version` for each version with `Snapshot { state, change, created_at: version.updated_at }`, `replace_derived(&transaction, id, &head.state)`, and `insert_fts(&transaction, seq, &head.state.content)`. Here `seq` is `transaction.last_insert_rowid()` read right after the head insert (`seq` is the rowid).
  5. When `replace`: `reset_record_work(&transaction)?`, after the inserts so Decide sees the imported records.
  6. `transaction.commit()`. A failure (e.g. a deferred FK violation) → `Err(Store(..))`; the dropped transaction rolls back.
  - Dropping `transaction` on any early return rolls everything back.
- Errors from rusqlite map through the existing `From<rusqlite::Error> for StoreError` (busy → `StoreError::Busy`).

### C5 — Export (`src/portable/export.rs`)
- `pub struct ExportOptions { pub push: bool }`.
- `pub struct ExportReport { pub records: usize, pub versions: usize, pub commit: Option<git::Commit>, pub push: Option<Result<(), String>> }`. `push` is `None` without `--push`.
- `pub fn export(store: &Store, dir: &Path, options: &ExportOptions) -> Result<ExportReport, String>`:
  1. With `push`: `git::check_push_target(dir)?`. Without it: `create_dir_all(dir)`. Then take the exclusive directory lock (D18), held until `export` returns; busy → `Err("another ck export or import is using <dir>")`.
  2. Marker check (D15), before anything is deleted or written:
     - `dir/ck-export.toml` exists (`symlink_metadata`) but is not a regular file, or fails `parse_marker` → `Err("<dir>/ck-export.toml is not a valid ck export marker; nothing was changed")`.
     - It does not exist, but `dir/records` or `dir/history` does → `Err("<dir> has records/ or history/ but no ck-export.toml; ck export writes only into an empty directory or an earlier export")`.
  3. Walk `records/` and `history/` with `symlink_metadata` and remove every symlink (never followed).
  4. Take `let snapshot = store.read_snapshot()?` and, for each `id` in `store.record_ids()?`, `store.record_history(&id)?`. Each earlier version goes to `history_path(id, v)` with `render(.., false)`; the head goes to `record_path(scope, title, id)` with `render(.., true)`. Write each through `write_if_changed`, add its relative path to `written: HashSet<PathBuf>`, keep `titles: HashMap<id, title>`, and count records and versions. Drop the snapshot.
  5. `write_if_changed(MARKER, MARKER_TEXT)`, plus `GIT_ATTRIBUTES` as `records/.gitattributes` and `history/.gitattributes`, both in `written`.
  6. Sweep: under `records/` and `history/`, delete every file not in `written`, then remove empty directories, deepest first (the two roots included).
  7. With `push`: `commit = git::commit_all(dir, &titles)?`, then `push = Some(git::push(dir))`.
  - `write_if_changed(root, rel, bytes)`: `create_dir_all(parent)`; when the existing regular file's bytes are equal, skip; otherwise `fs::write`. I/O errors name the path.

### C6 — Import (`src/portable/import.rs`)
- `pub struct ImportOptions { pub replace: bool }`. `pub struct Problem { pub path: PathBuf, pub message: String }` (`path` relative to `dir`). `pub enum ImportFailure { Invalid(Vec<Problem>), NotEmpty(i64), Failed(String) }`.
- `pub fn import(db: &Path, dir: &Path, options: &ImportOptions) -> Result<ImportCounts, ImportFailure>`:
  1. Take the shared directory lock (D18); busy → `Failed("another ck export or import is using <dir>")`.
  2. Pass 1, `pub fn scan(dir) -> Result<Index, Vec<Problem>>`, runs before the database is opened (D10). Directory entries are read sorted by name, and every symlink is a problem (`symbolic links are not imported`).
     - `ck-export.toml`: missing → `missing ck-export.toml; this is not a ck export`; else `parse_marker` errors.
     - `records/` (absent = no records; not a directory → problem): `records/.gitattributes` is skipped; every other file must end in `.md` (else `unexpected file`), be UTF-8, and pass `format::parse`. It must have `created_at` (`missing created_at; record files carry the record's creation time`). `id_from_record_file_name(name)` must equal its `id` (`file name must end with <id>.md`). A second file with the same `id` → `duplicate ID <id>; also in <first path>`.
     - `history/` (absent = none): `history/.gitattributes` is skipped; every other entry must be a directory named by a valid ID (else `unexpected file` / `unexpected directory`). Each file in it must be named exactly `format!("{:04}.md", version)` of its parsed `version` (`file name must be <NNNN>.md`). Its `id` must equal the directory name (`id <x> does not match its directory`). It must have no `created_at` (`created_at belongs only in the record file`). Nested directories → `unexpected directory`.
     - Cross checks. Their work is bounded by the number of files read, never by a version number. For a record at version `N`, sort the versions of its history files. A history version `>= N` → `version v is not earlier than the current version N` (on that history file). The rest must be exactly `1..N`: walk the sorted list and report each gap once on the record file, as `missing earlier version a (history/<id>/<aaaa>.md)` for one version or `missing earlier versions a to b (history/<id>/)` for a run. So `version = 9223372036854775807` with no history gives one problem at once. A history directory with no record file → `earlier versions of <id> have no record file`. Every link target in every version must be a record ID in the import (`link target <t> is not in the import`, once per file and target).
     - Problems are sorted by `(path, message)`. Any problem → `Invalid(problems)`, and no write transaction was opened.
     - `Index` keeps, per record: its path, `N`, `created_at`, and the paths of its history files; for every file, the SHA-256 of the bytes pass 1 parsed (`sha2::Sha256::digest`, as `ids::token_hash` uses); plus the set of record IDs.
  3. `Store::open(db)`; an error → `Failed("cannot open database <db>: <e>")`. The emptiness check happens inside `import_histories` before the iterator is read.
  4. Pass 2, `pub fn apply(store: &mut Store, dir, &index, replace) -> Result<ImportCounts, ImportFailure>`: walk the index sorted by `(created_at, id)`. A lazy iterator does the following for each record file and its history files:
     - Checks with `symlink_metadata` that the path is still a regular file, reads its bytes, and compares their SHA-256 with the index. A mismatch, a symlink, or a missing file → `Err("<path> changed during the import")`.
     - Parses those same bytes.
     - Yields `RecordHistory { id, created_at, versions }`, where version `v` is `StoredRecord { id, version: v, current_version: N, state, created_at, updated_at, change }`.
     `apply` hands the iterator to `store.import_histories(iterator, replace)`.
  5. Map `ImportError::NotEmpty` → `NotEmpty`; `Input`/`Store` → `Failed(error.to_string())`.

### C7 — Git (`src/portable/git.rs`)
- Every call: `Command::new("git").arg("-C").arg(dir)`, `env_remove` of `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `env("GIT_TERMINAL_PROMPT", "0")`, `stdin(Stdio::null())`, output captured. The one exception is `hash-object --no-filters --stdin-paths` (`commit_all` step 2): its stdin is piped, a scoped thread writes the paths one per line and then drops the handle, and the caller collects stdout with `wait_with_output`, so neither side can block on a full pipe. The paths are ck's own file names (C3 allows no newline), because the export sweep leaves nothing else under the managed paths. A spawn error → `cannot run git: <e>`. Failure messages use git's stderr, joined onto one line.
- `pub fn check_push_target(dir: &Path) -> Result<(), String>`:
  - `fs::canonicalize(dir)` fails → `export directory <dir> does not exist; clone the export repository there first`.
  - `rev-parse --show-toplevel` fails or differs from the canonical dir → `<dir> must be the top directory of a Git repository (git clone <remote> <dir>)`.
  - `remote get-url origin` fails → `<dir> has no origin remote; ck export --push pushes to origin`.
  - `diff --cached --name-only -z` lists a path outside the managed set (`ck-export.toml`, or under `records/` or `history/`) → `<dir> has staged changes outside the export (<first such path>); commit or unstage them first`.
- `const MANAGED: [&str; 3] = ["ck-export.toml", "records", "history"]`. The pathspec list is each managed path that exists on disk or that `ls-files -z -- <path>` still lists (a tracked tree the sweep removed). A pathspec matching nothing makes `git add` exit 128 (scout probe 2).
- `pub struct Commit { pub id: String, pub subject: String }`.
- `pub fn commit_all(dir: &Path, titles: &HashMap<String, String>) -> Result<Option<Commit>, String>`:
  1. `add -A --force -- <pathspec list>` (`--force` stages files that ignore rules would hide).
  2. Byte check (D13), before anything decides whether there is a change. Every entry `ls-files -s -z -- <pathspec list>` prints (mode, blob, stage, path) is compared with the blob ID `hash-object --no-filters --stdin-paths` prints for that path's file on disk. Unchanged files are checked too: a filter can turn a changed file back into HEAD's bytes, and the index then shows no change at all. A difference → `Err("git would change the bytes of <path> (check .git/info/attributes); nothing was committed")`.
  3. `diff --cached --quiet`: exit `0` → `Ok(None)`; `1` → run `diff --cached --name-status --no-renames -z` and parse it as `status\0path\0` pairs; anything else is an error.
  Then build `summary(&changes, titles)`.
  4. Identity (D13): if `config --get user.name` or `config --get user.email` exits non-zero, put `-c user.name=ck -c user.email=ck@localhost` before `commit`.
  5. `commit -q -m <subject>`, plus `-m <body>` when the body is not empty. Then `rev-parse --short HEAD` → `Commit`.
- `pub fn summary(changes: &[(String, String)], titles: &HashMap<String, String>) -> (String, String)`: D14. Only paths under `records/` whose file name gives an ID through `id_from_record_file_name` count. Statuses: `A` = added, `D` = removed, `M` and `T` = updated. An ID with both `A` and `D` = updated.
- `pub fn push(dir: &Path) -> Result<(), String>`: when `rev-parse --verify -q HEAD` exits non-zero there is nothing to push → `Ok(())`. Otherwise `push -q origin HEAD`, and a failure → `git push failed: <stderr>; the export is committed locally and the next ck export --push pushes it`.

### C8 — CLI
```
ck export <dir> [--push] [--config <path>] [--db <path>]
ck import <dir> [--replace] [--config <path>] [--db <path>]
```
- Variants: `Export { dir: PathBuf, #[arg(long)] push: bool, #[arg(long)] config: Option<PathBuf>, #[arg(long)] db: Option<PathBuf> }` and `Import { dir: PathBuf, #[arg(long)] replace: bool, config, db }`. Arms: `portable_commands::export(&dir, push, config, db)` and `portable_commands::import(&dir, replace, config, db)`.
- `export`:
  - `path = server_commands::db_path(..)?`. `!path.is_file()` → `Failure::error("no database at <path>; nothing was exported")` (D15). `store = server_commands::open_store(&path)?`; `export(..)` errors → `Failure::error`.
  - stdout: `exported <r> records (<v> versions) to <dir>`. With `--push`, add `committed <id> <subject>` or `no change to commit`, then `pushed to origin`, or `Failure::error(<push error>)` (exit 2) after the lines above.
- `import`:
  - `path = db_path(..)?`, then `portable::import::import(&path, &dir, ..)`. It opens the store itself, after validation (D10); a missing file becomes a new empty store only when the input is valid. Success → stdout `imported <r> records (<v> versions) from <dir>`, plus `; replaced <m> records` with `--replace`.
  - `Invalid(problems)` → each `eprintln!("ck: {}: {}", path.display(), message)`, then `Failure::error("import refused: <n> problems in <dir>; nothing was written")`.
  - `NotEmpty(n)` → `Failure::error("the store at <path> already has <n> records; ck import --replace replaces them; nothing was written")`.
  - `Failed(m)` → `Failure::error("import failed: <m>; nothing was written")`.
- Exit codes: `0` done, `2` any failure (core-server R9). Neither command reads the client config, `CK_SERVER` or `CK_TOKEN`, and neither asks for the owner password.

### C9 — Test helpers (in `tests/export_import.rs`)
- `mod common;` reuse: `TestServer`, `base_command`, `ck_command`, `run_with_timeout`, `ck_bin`. Each helper below is added in the Step whose tests first use it (an unused test helper fails `clippy -D warnings`).
- `struct Seeded { deploy, kafka, check, left, right, old, empty: String }` from `seed_rich_store(store: &mut ck::store::Store) -> Seeded`. It writes through `create_record`/`write_version` (16 versions in all), using `RecordContent`, `RecordState`, `Change`, `Source`, `Quote`, `Link` from `ck::model`:
  - `deploy`, global, aliases `["release policy"]`. v1 add with body `Deploys happen on Fridays.\n+++\nnot a fence`. v2 edit with body `\nDeploys happen on Thursdays.\n---\nend` (leading blank line). v3 `owner_confirm(Some("checked with ops"))` with `Action::Confirm`. v4 restore of v1 (`Action::Restore`, `restored_from: Some(1)`).
  - `kafka`, scope `github.com/acme/api`, title `Kafka retention "7 days" | ünïcode`, aliases `["retention"]`, window 2026-11-01 to 2026-11-30. v1 add. v2 edit adding a session source: harness `claude`, session `s-1`, quotes `[user, at Some, "we keep 7 days\n+++\nreally"]` and `[assistant, at None, "'''ok''' \"\"\" \\ tab\t"]`.
  - `check`, global, title `Cargo build jobs`, body `The build runs cargo with quokka limits.\r\nSecond line keeps its CRLF.`. v1 add. v2 adds a repo-check source (`github.com/acme/api`, commit `0123abc`, paths `["Cargo.toml"]`, result `pass`) and the link `" consumes "` → `kafka` (padded with spaces: the store accepts it and keeps the padding). v3 edit adds the alias `cargo jobs` and keeps the link, so the padded type is in a history file and in the record file.
  - `left` and `right`: each v1 add. v2 sets status `Conflict`, and `left` v2 links `conflicts_with` → `right`.
  - `old`: v1 add with body `zephyrine notes`; v2 status `Archived`.
  - `empty`: v1 add with body `""`.
- `tree(dir) -> BTreeMap<String, Vec<u8>>`: every file under `dir` except `.git/`, keyed by relative path.
- `views(server, ids) -> BTreeMap<String, serde_json::Value>`: `get <id> --json`, plus `get <id> --version <v> --json` for `v in 1..current_version`, plus `related <id> --json` (exit 0 or 1; core-server D22 prints the JSON either way). Each value is the parsed stdout.
- `git(root, dir, args) -> Output`: `base_command(root, "git").current_dir(dir)`, 20 s timeout.
- `no_network(root, args, env: &[(&str, &str)]) -> Output`: `base_command(root, "unshare").args(["--user", "--map-root-user", "--net", "--"]).arg(ck_bin()).args(args)` plus `env`, through `run_with_timeout(.., 60)`; it panics on a timeout.

## Tests
- Suite (all must pass at every Step's Verify), from the worktree: `timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'`.
- One Step: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 <filter> -- --test-threads=2`.
- At most 2 build jobs and 2 test threads. Processes are stopped only through the harness's `kill_group` (`libc::killpg`, group ≤ 1 refused); never shell out to `kill` with a negative pid.
- Side effects, all sandboxed:
  - Servers: a temp-dir SQLite database on `127.0.0.1:0`.
  - Git: temp repos and a local bare remote, `HOME`/`XDG_CONFIG_HOME` at the temp dir, `GIT_CONFIG_NOSYSTEM=1`, `env_clear` (no developer identity, signing or `insteadOf`).
  - Network: none beyond loopback; the AC1 import runs with none at all.
  - Config probe before the first push test: S5 `test_git_has_no_identity` shows that `git config --get user.email` in a test clone exits `1`.

## Steps

### S1 — File format and paths [R1, R3, support]
- Tests first: `src/portable/format.rs` `#[cfg(test)]`:
  - `render_then_parse_round_trips_every_source_kind`: client, owner with and without a note, session with two quotes (one `at: None`), repo check with empty `paths`; all `Change` fields; window; aliases.
  - `quoted_fence_line_stays_in_the_header`: a quote and an owner note containing a `+++` line. The rendered header contains a raw `+++` line (the probe's finding, D5), and `parse` returns the same record.
  - `body_round_trips_edge_cases`: `""`, `"\nstarts blank"`, `"a\n+++\nb"`, `"---\nx"`, `"tab\tand  spaces"`.
  - `render_is_deterministic_and_omits_none`: two renders are equal; no `created_at`/`device`/`restored_from`/`valid_until` key when `None`.
  - `record_file_has_created_at_and_history_file_has_none`.
  - `padded_link_type_round_trips`: a link of type `" consumes "` renders and parses back with the padding kept.
  - `unknown_keys_are_rejected_with_their_path`: top-level `bogus`, `links[0].bogus`, `sources[0].bogus`, `sources[0].quotes[1].bogus`.
  - `toml_errors_name_the_file_line`: `status = "robot"` on file line 7 → the message starts with `line 7:` and names `unverified`.
  - `invalid_fields_are_rejected`: no opening fence, no closing fence, bad id, version 0, `restored_from` equal to the version, a self link, a duplicate link, a link type with inner whitespace (`two words`), an all-space link type, an empty title, a bad scope, a reversed window. Each gives its C2 message.
  - `marker_parses_only_format_1`: `MARKER_TEXT` OK; `format = 2` and an unknown key fail.
  - `paths_are_safe_and_stable`: `record_path("global", "Deploy policy!", id)` = `records/global/deploy-policy-<id>.md`; a title with no ASCII alphanumerics → `<id>.md`; `github.com/acme/api` → `records/repos/github.com/acme/api/`; `example.com/../.git/x.md/ü` → segments `example.com`, `_..`, `_.git`, `x.md_`, `__`; a 300-byte segment is cut to 100. Every component is `Component::Normal`. `history_path(id, 3)` = `history/<id>/0003.md`, version 10000 → `10000.md`.
  - `id_from_record_file_name_cases`: `deploy-policy-<id>.md` and `<id>.md` → `Some`; `x<id>.md`, `<id>.txt` and `README.md` → `None`.
- Change: `src/lib.rs`; `src/portable/mod.rs` (new; for now only `pub mod format;`); `src/portable/format.rs` (new, C2, C3).
- Verify: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --lib portable::format -- --test-threads=2` → green, then the suite.

### S2 — Store snapshot and import transaction [R4, R5, R6, Must not change]
- Tests first: `src/store/portable.rs` `#[cfg(test)]`, with stores from `Store::open_in_memory` (or a temp file where stated):
  - `record_history_lists_every_version_in_order`: add, edit, confirm and restore give 4 versions; `created_at` and each `updated_at`/`change` match `get_version`.
  - `read_snapshot_ignores_later_commits` (temp file): take a snapshot and read `record_ids` under it (the read fixes the snapshot). A second `Store::open` on the same file then adds a record, and `record_ids` under the guard still has the old count. After the guard is dropped, the new record appears.
  - `import_into_empty_store_keeps_ids_versions_and_times`: histories from a seeded source store go into a fresh store. For every id and version, `record_view` is equal; `related` is equal; `counts` is equal. `search` finds a record by a body word and by its alias at rank 1. The archived record appears only with `history: true` (R6).
  - `links_may_point_to_later_records`: A links to B, A is imported first, the import succeeds.
  - `non_empty_store_is_refused_without_replace`: `ImportError::NotEmpty(1)`, nothing changed.
  - The next three tests need the merged extraction-worker store API (as drafted: `claim_step`, `submit_step`, `fail_step`, `job`). Each sets the judge budget so that one batch holds one finding (as extraction-worker's `judge_runs_in_batches_sized_to_the_provider` does). The export used to replace the store has record A with different content at the same ID and version.
  - `replace_revokes_leases_on_record_judgments`: claim a `judge` step whose candidate is A at version v. Replace the store, then submit the old judge output → `StoreError::LeaseLost`, and A has the imported content. The next claim lists that finding again, with A's imported content in its prompt.
  - `replace_between_judge_batches_rejudges_cached_decisions`: findings 0 and 1 both have candidate A at version v. Submit batch 1, so finding 0 is decided against `(A, v)` and the job is `pending` at `judge`. Replace the store. The job's progress now has no decision, no `judged_against` entry, an empty `batch` and `rejudges = 0`. The next claim lists finding 0 again, with A's imported content.
  - `replace_resets_failed_jobs_and_reruns_decide`: as above, but batch 2's step fails, so the job is `failed` with `retry_at` set. The export also holds a record B whose content `same_claim`s finding 1. After the replace, the job is still `failed` with the same `failures` and `retry_at`; finding 0 is undecided; finding 1 is `Same(Record(B))` from the rerun Decide, without a judge call.
  - `replace_during_a_redo_clears_retarget`: findings 0 and 1 both have candidate A. Batch answers make finding 0 `changed A`, so finding 1 is redone with A excluded and finding 0 offered (`retarget` holds that entry) and the job is `pending` at `judge`. Replace the store with an A whose content finding 0 no longer supersedes. After the replace, `retarget` is empty; the next claim lists both findings with A among the candidates of each; answering finding 0 `same A` and finding 1 `same A` completes the job with A's evidence added and no new record. Repeat with the redo's step failed (`failed`, `retry_at` set): `retarget` is empty too, and `failures` and `retry_at` are unchanged.
  - `replace_swaps_records_and_keeps_devices_and_owner`: after `add_device` and `set_owner_password_hash`, replace with other records. The old ID is gone and FTS no longer matches its words. `device_for_token` still resolves; the owner hash is unchanged; `replaced == 1`.
  - `failed_input_rolls_back_everything`: with `replace = true`, the iterator yields `Ok`, then `Err("broken")` → `ImportError::Input`. Old records, versions and FTS are intact; the new ID is absent.
  - `orphaned_reference_rolls_back_replace`: a test-only `CREATE TABLE test_ref (record_id TEXT NOT NULL REFERENCES records (id))` row points at the old record. A replace without it → `ImportError::Store`, and everything old is intact (D9 safety net).
  - `every_table_is_classified`: every `sqlite_master` table (excluding `sqlite_%` and `records_fts_%` shadow tables) is in `RECORD_TABLES` or the test's `KEPT_TABLES`, and every `RECORD_TABLES` entry exists. `KEPT_TABLES` = `devices`, `owner`, plus every table the merged children added, classified by the D11 rule. At the time of writing these are session-collect's `sessions`, `session_turns`, `collect_runs`, plus extraction-worker's tables. The build report lists each table's class.
- Change: `src/store/portable.rs` (new, C4); `src/store/mod.rs` (`pub mod portable;`); `src/store/records.rs` (visibility only, C1); extraction-worker's module with Decide and `Progress` (visibility only, when they are private; C4).
- Verify: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --lib store:: -- --test-threads=2` → green, including the existing `store::records` and `store::search` tests unchanged; then the suite.

### S3 — `ck export` to a directory [R1, R3, AC2, parent security constraint]
- Tests first: `tests/export_import.rs` (new):
  - `export_writes_one_file_per_record_and_earlier_versions`: a server seeded with `Deploy policy` (global, 3 versions), a record scoped to `github.com/acme/api` and an archived one (1 version each), so 5 versions. `ck export <dir> --db <db>` exits 0 with stdout `exported 3 records (5 versions) to <dir>`. `tree(dir)` keys are exactly the marker, `records/.gitattributes`, `history/.gitattributes`, three record files at their C3 paths, and `history/<id>/0001.md`, `0002.md` of `Deploy policy`. The marker bytes equal `MARKER_TEXT`. The archived file has `status = "archived"`; the `Deploy policy` file has `version = 3` and `created_at`.
  - `export_twice_is_byte_identical` [AC2]: `seed_rich_store`, then export into `a` and `b` → `tree(a) == tree(b)`. Export into `a` again → `tree(a)` is unchanged.
  - `export_follows_title_and_scope_changes`: export. Then change the title and scope of the only record in `github.com/acme/api`, and put `records/global/stray.md` and a root `notes.txt` in place. Export again: the old file and its emptied directory are gone, the new path exists, `stray.md` is gone, and `notes.txt` is kept.
  - `export_contains_no_device_or_owner_secrets`: no exported file contains the device token, `ck::ids::token_hash(token)` or `$argon2`.
  - `export_refuses_a_foreign_directory`: `<dir>/records/mine.txt` plus each of these markers → exit 2, stderr names `ck-export.toml`. `mine.txt` is kept and the marker is unchanged. The markers: none, an empty file, `format = 2`, a symlink to a valid marker elsewhere.
  - `export_refuses_a_busy_directory`: the test process holds `File::open(dir)?.try_lock()` → `ck export <dir>` exits 2 `another ck export or import is using`, and `tree(dir)` is unchanged.
  - `export_refuses_a_missing_database`: `--db <root>/nope.db` → exit 2 `no database at`; neither `nope.db` nor `<dir>` is created.
- Change: `src/portable/export.rs` (new): C5 without the Git parts, that is `pub fn export(store: &Store, dir: &Path) -> Result<ExportReport, String>` with `ExportReport { records, versions }`, step 1 without `push` (`create_dir_all`, then the lock) and steps 2–6 (S5 adds `ExportOptions`, `commit`, `push` and steps 1 and 7); `src/portable/mod.rs` (`pub mod export;`); `src/cli/portable_commands.rs` (new, `export` without `--push`); `src/cli/mod.rs` (`Command::Export` without `push` for now, `pub mod portable_commands;`); `src/cli/server_commands.rs` (visibility). Test helpers: `seed_rich_store`, `tree`.
- Verify: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --test export_import -- --test-threads=2` → green, then the suite.

### S4 — `ck import` [AC1, AC4, AC5, R4, R5, R6, edges: broken link, duplicate ID]
- Tests first:
  - `src/portable/import.rs` `#[cfg(test)]`, on export directories made from `Store::open_in_memory` histories through `format::render`:
    - `scan_lists_every_problem_sorted_by_path`: one directory with a broken link target, a duplicate ID, a missing history version, an orphan history directory, an unexpected `.txt`, a symlink, a wrong file name and `created_at` in a history file. `Invalid` holds exactly these problems, sorted.
    - `missing_marker_and_unknown_format_are_problems`.
    - `huge_version_is_one_problem`: a lone record file with `version = 9223372036854775807` → `scan` returns `Invalid` with exactly `missing earlier versions 1 to 9223372036854775806 (history/<id>/)`, under the harness's normal test timeout. `import` with a `--db` path that does not exist leaves no file there.
    - `empty_export_imports_nothing`: marker only → `Ok` with 0 records.
    - `import_refuses_a_busy_directory` (in `tests/export_import.rs`): while the test process holds `File::open(dir)?.try_lock()`, `ck import <dir>` exits 2 `another ck export or import is using`, and the target store is unchanged.
    - `file_changed_between_passes_rolls_back`: `scan`, then change one valid body in a record file, then `apply` with `replace` into a store holding one record → `Failed(.. changed during the import)`, and the store is unchanged. The same holds when the file is swapped for a symlink to a valid file with other content.
  - `tests/export_import.rs`:
    - `round_trip_restores_every_record_and_version_without_network` [AC1, R4, R6]:
      1. Server A gets `seed_rich_store`; take `views(A)`, then `ck export <dir>`. Server B starts empty.
      2. `no_network(B.root(), ["import", dir, "--db", B.db], &[])` exits 0 with stdout `imported 7 records (16 versions) from <dir>`. `no_network(B.root(), ["status"], &[("CK_SERVER", B.url), ("CK_TOKEN", B.token)])` exits 2 (`cannot reach`), which proves there is no network in that namespace (D17).
      3. `views(B) == views(A)`.
      4. In B, `search zephyrine` exits 1 and with `--history` finds `old`; `search retention --all-repos` gives `kafka` first; `search quokka` finds `check` (R6).
      5. `ck export <dir2>` from B gives `tree(dir2) == tree(dir)`.
    - `corrupt_file_writes_nothing_and_names_it` [AC4]: in A's export, the first line of one record file becomes `---`. Importing into empty B exits 2; stderr names that relative path and ends with `nothing was written`; B's `ck status --json` has `records.total == 0`. The same corrupt import with `--db <root>/new.db` leaves no `new.db`. With `--db` a 0-byte file, the file stays 0 bytes and no `-wal` appears (D10).
    - `every_problem_is_listed_and_replace_changes_nothing` [R5, edges]:
      1. In A's export, set one link target to `zzzzzzzzzz`, copy one record file to `records/global/copy-<id>.md`, and delete `history/<deploy>/0001.md`.
      2. Server C has one record; take `views(C)`, then `ck import <dir> --replace`.
      3. It exits 2; stderr has one line each for `link target zzzzzzzzzz is not in the import`, `duplicate ID`, and `missing earlier version 1`.
      4. `views(C)` is unchanged.
    - `non_empty_server_without_replace_is_refused` [AC5]: C with one record → exit 2, stderr `already has 1 records` and `--replace`; C's views are unchanged.
    - `replace_imports_and_keeps_device_tokens_and_owner_password` [R5]: C with record X, `ck import <dir> --replace` exits 0 with `replaced 1 records`. `ck get X` now exits 1, and every A record's views are equal in C. These calls use C's original device token, so devices were kept. `C.store().owner_password_hash()` is `Some`.
- Change: `src/portable/import.rs` (new, C6); `src/portable/mod.rs` (`pub mod import;`); `src/cli/mod.rs` (`Command::Import`); `src/cli/portable_commands.rs` (`import`). Test helpers: `views`, `no_network`.
- Verify: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --lib portable::import -- --test-threads=2` and `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --test export_import -- --test-threads=2` → green, then the suite.

### S5 — `--push`: commit and push [AC3, R2, edge: push fails]
- Tests first: `tests/export_import.rs`, each with `git init -q --bare remote.git` and `git clone -q remote.git export` under the server's temp root:
  - `test_git_has_no_identity`: `git config --get user.email` in `export` exits 1 (config probe, C9/Tests).
  - `push_commits_once_and_skips_unchanged` [AC3]: two seeded records. `ck export export --push` exits 0, stdout has `committed ` and `pushed to origin`, and `git -C remote.git rev-list --all --count` = `1`. A second run exits 0 with `no change to commit`; remote and local counts stay `1`.
  - `commit_message_summarizes_the_changes`: after the first push, retitle one record and add one. The remote's last commit then has subject `ck export: 1 added, 1 updated, 0 removed`, body lines `added <id> <title>` and `updated <id> <new title>`, and author `ck <ck@localhost>`.
  - `failed_push_keeps_the_commit_and_the_next_export_pushes_it` [edge]:
    1. After the first push, `remote set-url origin <root>/missing.git` and change a record.
    2. `--push` exits 2; stderr has `git push failed` and `committed locally`; local count 2, remote 1.
    3. Restore the URL and run again: exit 0 with `no change to commit` and `pushed to origin`; remote count 2.
  - `push_needs_a_repository_root_with_origin`: a repo without `origin`, a subdirectory of the clone, a plain directory and a missing path each exit 2 with their C7 message. None of them gets `ck-export.toml` or `records/`.
  - `push_uses_the_repository_identity_when_set`: `user.name Owner`, `user.email owner@example.com` in the clone → the remote commit's author is `Owner <owner@example.com>`.
  - `push_commits_only_the_export`: an untracked `ck.db` and `notes.txt` in the clone root → after `--push`, `git ls-tree -r --name-only HEAD` lists exactly the `tree(export)` keys minus `ck.db` and `notes.txt`.
  - `push_refuses_unrelated_staged_changes`: `notes.txt` staged in the clone → exit 2 `staged changes outside the export`; no marker and no `records/` are written; `notes.txt` is still staged and uncommitted.
  - `fresh_clone_imports_byte_for_byte` [AC1, R2]: the clone first commits a root `.gitattributes` with `* text eol=crlf`. Seed `seed_rich_store` (whose `check` body has an internal CRLF), then `--push`. `git clone remote.git fresh`, import `fresh` into an empty server: `views` equal A's.
  - `info_attributes_that_change_bytes_are_refused`: `.git/info/attributes` with `* text eol=lf` → `--push` exits 2 `would change the bytes of records/...`; no new commit locally or on the remote.
  - `push_refuses_a_change_that_filters_would_erase`: a server with one record whose body is `a\nb` pushes. Export it to a scratch directory, replace `a\nb` with `a\r\nb` in its record file (same version and metadata), and import that into an empty server B. Add `.git/info/attributes` with `* text eol=lf` to the clone. Then `ck export export --push --db <B db>` exits 2 `would change the bytes of records/...`, and there is no new commit locally or on the remote. Before this check the staged blob equalled HEAD's and the run reported `no change to commit`.
  - `push_includes_ignored_export_files`: the clone's `.gitignore` has `*.md`, its `.git/info/exclude` has `records/`, and `<root>/config/git/ignore` (the global excludes file under the test's `XDG_CONFIG_HOME`) has `history/`. After `--push`, `ls-tree -r --name-only HEAD` still lists every exported file.
- Change: `src/portable/git.rs` (new, C7); `src/portable/mod.rs` (`pub mod git;`); `src/portable/export.rs` (`ExportOptions`, `ExportReport.commit`/`push`, C5 steps 1 and 7; the signature becomes C5's); `Command::Export` gains `--push`; `portable_commands::export` prints the push lines (C8). Test helper: `git`.
- Verify: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --test export_import -- --test-threads=2` and `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 --lib portable:: -- --test-threads=2` → green, then the suite.

### S6 — Docs and release check [support, Must not change]
- Check first (no test can fail first; docs and a contract diff):
  - `git diff --stat $(git merge-base main HEAD) -- src/model.rs src/api.rs src/store/schema.rs src/server docs/json.md` → empty. The record and version contracts, JSON shapes, schema and routes are unchanged.
  - `git diff $(git merge-base main HEAD) -- src/store/records.rs src/cli/server_commands.rs` (plus extraction-worker's job module when C4 touched it) → only `fn`/`struct`/field lines gaining `pub(super)` or `pub(crate)`.
- Change:
  - `README.md`: an "Export and import" section after "Commands". It covers both commands and the server-host note (like "Devices"), `--push` (clone the export repo first; it pushes to `origin`; the repo is written only by ck), `--replace`, and that an import into a running server can make writes wait or fail with `store_busy` while it commits.
  - `docs/export.md` (new): layout (C3), front matter keys (C2), body rule, what import validates (C6), and that indexes and later vectors are rebuilt, not exported (R6).
- Verify:
  - The suite → green.
  - Smoke run with `cargo build --release -j 2` and the release binary, inside `unshare -Urpf --mount-proc` with a temp `HOME`/`XDG_*` (as the core-server check run did):
    1. `ck device add smoke --db <tmp>/a.db`, `ck serve --listen 127.0.0.1:0 --db <tmp>/a.db`, then `ck add --kind fact --title Smoke --body text` with `CK_SERVER`/`CK_TOKEN`.
    2. `ck export <tmp>/out --db <tmp>/a.db` → `exported 1 records (1 versions) to <tmp>/out`.
    3. `ck import <tmp>/out --db <tmp>/b.db` → `imported 1 records (1 versions) from <tmp>/out`.
    4. `ck import <tmp>/out --db <tmp>/a.db` → exit 2 `already has 1 records`.
    5. Stop the server with SIGTERM to its own pid (a positive pid, never a group).

## Risks
- A kept table that extraction-worker adds with an FK to `records` makes `--replace` refuse whenever the import lacks a referenced ID. That is safe (nothing is written; D9, D11). The S2 classification test forces the decision at build time.
- An import into a running server holds the write lock while it inserts, and server writes then fail with `store_busy` after the 2 s busy timeout. The README says so; reads keep working on the old snapshot.
- The `--push` byte check hashes every managed file on each run: one `hash-object` process, linear in the export's size.
- A long export holds one read transaction, so the WAL grows until it ends. That is bounded by the export's duration.
- `git push` can wait on SSH or the network. `GIT_TERMINAL_PROMPT=0` and a null stdin stop credential prompts. A hard timeout belongs to consolidation's scheduler, which runs it unattended.
- Someone else pushes to the export repo: the push is rejected and exit 2 repeats until it is resolved by hand. The docs say ck is the repo's only writer.
- `.git/info/attributes` on the importing machine's clone could still convert bytes on checkout (it outranks the tree's `.gitattributes`). Import then sees changed bodies. It is a local setting the owner controls, and the export side refuses it (C7 byte check).
- Edit conflicts with session-collect and extraction-worker are limited to appended lines in `src/lib.rs`, `src/store/mod.rs` and `src/cli/mod.rs`, plus visibility-only edits (C1, C4); this child adds no migration or route.
- Record text with a secret in it is exported as stored. Keeping secrets out of the store is session-collect's privacy filter; S3 pins that device and owner secrets never reach the export.
- If extraction-worker keeps session summaries outside `records`, they are not exported (R1 exports records). That is noted for `end-to-end` (#8).

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S4 (`round_trip_restores_every_record_and_version_without_network`), S5 (`fresh_clone_imports_byte_for_byte`); S1, S2 support |
| AC2 | S3 (`export_twice_is_byte_identical`), S4 (re-export of the import) |
| AC3 | S5 (`push_commits_once_and_skips_unchanged`) |
| AC4 | S4 (`corrupt_file_writes_nothing_and_names_it`, incl. no new or touched database file) |
| AC5 | S4 (`non_empty_server_without_replace_is_refused`), S2 |
| R1 | S1, S3 |
| R2 | S5 (incl. `push_commits_only_the_export`, `push_refuses_unrelated_staged_changes`, `push_includes_ignored_export_files`) |
| R3 | S1 (`render_is_deterministic_and_omits_none`), S3 |
| R4 | S2, S4 |
| R5 | S2 (`failed_input_rolls_back_everything`, `orphaned_reference_rolls_back_replace`), S4 (`file_changed_between_passes_rolls_back`) |
| R6 | S2, S4 (search after import), S6 (docs) |
| Edge: push fails → commit stays, exit 2, next export pushes | S5 (`failed_push_keeps_the_commit_and_the_next_export_pushes_it`) |
| Edge: broken link target → invalid, nothing imported | S1, S4 (`every_problem_is_listed_and_replace_changes_nothing`, `scan_lists_every_problem_sorted_by_path`) |
| Edge: two files with the same ID → invalid | S4 (same tests) |
| Must not change: core-server record and version contracts | S2 (`record_view` equality, existing store tests unchanged), S4 (`ck get --json` equality), S6 (contract diff check, full suite) |
| Parent: no secrets in the export; import validates before writing | S3 (`export_contains_no_device_or_owner_secrets`), S4 |

## Changes after build
Build deviations accepted at check (2026-12-08):
- C4: only extraction-worker's `decide` needed the visibility edit (`pub(crate)`; `Progress` was already `pub`). It takes `&Connection`, so `reset_record_work` passes the transaction by deref, and the job's scope is read from `sessions.repo` (the same rule as the merged `JobSession::scope`, whose loader is private).
- C2/D6: toml 1.2.3 has no `Table::try_from`; the typed header goes through `toml::Value::try_from(&header)?.as_table()`. Same check.
- C7: the byte check visits `records/` entries before `history/`, so a mismatch names a record file first.
- S2: the judge-job fixtures claim the extract step with a large provider budget and the judge step with the cost-sized one (one provider maximum sizes both prompts).

Fixes made at check:
- C5 step 3 / D15: a symlinked `records/` or `history/` root is now removed like any other link in the trees; export followed it, deleting symlinks and writing files outside `<dir>`. Test: S3 `export_never_follows_a_symlinked_tree_root`.
- D8/C6: pass 1 keeps only each file's ID, version, `created_at` and link targets (plus path and digest); it held every parsed version until the scan ended.
- S4: `import_refuses_a_busy_directory` (planned, missing) is added; the leftover `#[allow(dead_code)]` on `Seeded` is removed.
- C7 `check_push_target`: the staged-changes check runs `diff --cached --name-only --no-renames -z`. With rename detection a staged `notes.txt → records/...` listed only its destination, and the commit then carried the deletion of `notes.txt`. Test: S5 `push_refuses_a_staged_rename_into_the_export`.
- C6 cross checks: a record file that repeats an ID is still link-checked, so its broken targets are listed too (R5). Test: `duplicate_record_files_are_link_checked_too`.
- D16/C8: each problem's path and message are folded to one line before printing (a padded link type such as `"\nconsumes\n"` put a newline into `duplicate link`). S4 `every_problem_is_listed_and_replace_changes_nothing` adds that case and checks every stderr line starts with `ck: `.
- S2 `import_into_empty_store_keeps_ids_versions_and_times`: the alias assertion now searches an alias that the head keeps and that no title or body contains, and requires `MatchKind::Alias` (it passed through the keyword fallback).

## Review round 1 — 2026-12-08
- Accepted (Major): `git add -A` staged the whole repo and the commit took unrelated staged changes. Now only the export's own paths are staged, and the commit refuses staged changes elsewhere (D13, C7, S5 `push_commits_only_the_export`, `push_refuses_unrelated_staged_changes`).
- Accepted (Major): ignore rules could silently drop record files from the commit. Staging uses `git add -A --force` (scout probe 2); S5 `push_includes_ignored_export_files` covers `.gitignore`, `.git/info/exclude` and the global excludes file.
- Accepted (Major): pass 2 re-read files after validation, so an edit or symlink swap between passes could import bytes pass 1 never validated. The index now holds a SHA-256 per file, and pass 2 imports only matching bytes; anything else rolls back (D8, C6, S4 `file_changed_between_passes_rolls_back`).
- Accepted (Major): any existing marker, even an invalid one, authorized the sweep. A marker now counts only as a regular file that passes `parse_marker`; anything else is refused before any change (D15, C5 step 2, S3 `export_refuses_a_foreign_directory` cases).
- Accepted (Minor): `BEGIN DEFERRED` fixes the snapshot at the first read. The C4 wording and the S2 snapshot test now read first.
- Own lens: drift guard (exhaustive destructuring of `RecordContent`, `RecordState` and `Change` in `format.rs`, so a later model field cannot be exported lossily; D4, C2). FTS `seq` comes from `last_insert_rowid()` right after the head insert (C4). The `views` helper accepts exit 1 from `related` (C9).
- status: in-progress

## Review round 2 — 2026-12-08
- Accepted (Major): the CLI opened (created, migrated) the database before validating. Pass 1 now runs before the store is opened, and `import(db, dir, ..)` opens it only for valid input. The emptiness check moved inside the transaction (D10, C6, C8). S4 also checks that a corrupt import creates no `new.db` and leaves a 0-byte file untouched.
- Accepted (Major): Git attributes could change bytes (internal CRLF in bodies). `records/` and `history/` carry a fixed `.gitattributes` that unsets `text`/`filter`/`ident`/`working-tree-encoding`. Staged blobs are compared with `hash-object --no-filters` before the commit (scout probe 3; D13, C3, C5, C7). S5 adds `fresh_clone_imports_byte_for_byte` (root `* text eol=crlf`, CRLF body, import of a fresh clone) and `info_attributes_that_change_bytes_are_refused`. The seed has a CRLF body.
- Accepted (Major): concurrent exports could sweep each other's files. Export now takes an exclusive `try_lock` on the directory fd and import a shared one; a busy directory is refused (D18, scout probe 4). S3 and S4 add busy-directory tests (the lock is held in the test process, which is deterministic).
- Accepted (Major): `--replace` kept extraction-worker leases whose cached `(id, version)` candidates could match different imported content. D11 adds `REPLACE_RESETS`, run in the replace transaction; as drafted, it returns running jobs to pending with the lease cleared. S2 `replace_revokes_leases_on_record_judgments` uses the merged API.
- status: in-progress

## Review round 3 — 2026-12-08
- Accepted (Major): import rejected link types the store accepts. `validate_link_type(" consumes ")` succeeds and returns the trimmed value, but `validate_links` stores the original string, so a stored padded type failed the old equality check. Import now only requires the check to succeed and keeps the string (C2 item 7, D12). The seed's `check` record carries a padded `" consumes "` link in v2 and v3 (now 16 versions), and S1 adds `padded_link_type_round_trips`.
- Accepted (Major): a filter could erase a change before the byte check ran. With `.git/info/attributes` `* text eol=lf`, a CRLF-only change staged as HEAD's blob, `diff --cached --quiet` exited 0 and the run reported no change. The byte check now runs on every managed index entry, before the no-change test (C7 `commit_all` steps 1–3, D13). S5 adds `push_refuses_a_change_that_filters_would_erase`.
- Accepted (Major): a huge `version` made the continuity check enumerate `1..N`. Gaps are now found by walking the sorted history versions and reported once per run, so the work is bounded by the files read (C6 cross checks). S4 adds `huge_version_is_one_problem`.
- Accepted (Minor): `stdin(Stdio::null())` contradicted `hash-object --stdin-paths`. That one call now pipes its paths from a scoped writer thread (C7).
- status: in-progress

## Review round 4 — 2026-12-08
- Accepted (Major, REPEAT of round 2's lease finding): revoking leases was not enough. Extraction-worker as drafted keeps `decided`, `judged_against` and `batch` in a pending or failed job's progress, runs Decide only once, and its Final check compares only `(id, version)` pairs, so a replace with other content under the same ID and version could be applied on stale judgments. The import's old claim that "the next claim re-runs Decide" was wrong. `REPLACE_RESETS` becomes `reset_record_work` (C4), which runs after the inserts in the replace transaction. It revokes running leases, then clears the cached judgments of every unfinished job at step `judge` (batch, decisions, candidate snapshots, `rejudges`) and reruns Decide against the imported records. Findings, state, step, `failures` and `retry_at` are kept (D11). S2 adds `replace_between_judge_batches_rejudges_cached_decisions` and `replace_resets_failed_jobs_and_reruns_decide`, and Decide/`Progress` may get a visibility-only edit (C1, S6).
- Unconfirmed: round 4 was the last round under the default cap, and a Major buys no extra round, so this fix has not been re-reviewed.
- status: capped-open

## Review round 5 — 2026-12-08
Codex `sol` (high, read-only), checked against extraction-worker's final plan (Status: ready). Round 4's fix holds for the named caches; the job columns, states and steps match. 1 Major (NEW), accepted.
- `reset_record_work` kept `progress.retarget`, whose exclusions and offers came from judgments against the replaced records; a later finding could skip an imported record and create a duplicate (Major, NEW) → accepted. Step 2 now empties `retarget` as well (C4, D11). D11 now cites extraction-worker's final C5 `Progress`. Test: S2 `replace_during_a_redo_clears_retarget` (pending and failed redo).

## Review round 6 — 2026-12-08
Codex `sol` (high, read-only), confirming round against extraction-worker's final plan. Round 5's Major resolved; every other persisted `Progress` field checked and none carries a record judgment. 1 Minor (D11's summary omitted `retarget`) → fixed. "Verdict: Safe to implement".
