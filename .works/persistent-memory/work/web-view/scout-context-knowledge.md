# Scout: context-knowledge for web-view

Checked 2026-12-08 while planning, on `main` @ `15e7553` (core-server #1 and session-collect #2 merged). Contracts of the children that merge before this one were read from their plans: extraction-worker (final, `Status: ready`, at `.claude/worktrees/extraction-worker/.works/persistent-memory/work/extraction-worker/plan.md`; its build is in progress, S1–S2 committed), markdown-export-import (`.works/persistent-memory/work/markdown-export-import/plan.md`, `Status: needs-review`), hybrid-search (brief only; no plan yet).

## Code on main (file:line)
- Router: `src/server/mod.rs:160` `pub fn router(state: AppState) -> Router`; API routes, then `.layer(from_fn_with_state(state.clone(), require_device))` at :178, then `.with_state(state)` at :182. No fallback is set anywhere in `src/`.
- `AppState { store: Arc<Mutex<Store>>, owner_gate: Arc<OwnerGate> }` (:20); `Device { name }` (:26); `run_store` (:101) maps `StoreError` to `ApiError`; `require_device` (:124) reads `Authorization: Bearer`.
- Search handler: `src/server/routes.rs:151` `pub async fn search(State<AppState>, Query<SearchQuery>) -> Result<Json<SearchResponse>, ApiError>`; validates `q` (1..=1000 chars), `repo` (canonical identity), `limit` (1..=50); calls `Store::search(&SearchParams)`. With `repo: None` and `all_repos: false` the filter keeps only `global` records (`src/store/search.rs` `FILTER`).
- Owner checks: `src/server/owner.rs:106` `OwnerGate::verify(self: &Arc<Self>, state: &AppState, password: Option<String>) -> Result<(), ApiError>`; one throttle for every caller; error codes `owner_password_required`, `owner_throttled` (429), `owner_password_not_set` (403), `owner_password_invalid` (403).
- Owner password storage: `src/store/owner.rs:7` `set_owner_password_hash` (upsert, new salt each time via `owner::hash_password`), `:19` `owner_password_hash() -> Option<String>`.
- Record transitions: `src/model.rs:374` `RecordState::client_edit`, `:403` `owner_confirm(note, now)` (pushes `Source::Owner`, status `Confirmed`); `Action` enum at :187 (`add, edit, confirm, restore, link`; extraction adds `extract`); `RecordContent::normalize` at :280 (title 1..=300 chars, no newline; body ≤ 100 000 bytes after `trim_end`).
- API owner handlers to mirror: `routes::edit` (:220), `confirm` (:348), `restore` (:402): head check → transition → `Store::write_version(id, base_version, state, &change)`.
- Store: `src/store/records.rs` `get_version` (:361), `write_version` (:365), `record_view` (:533), `related` (:543, both directions with `Direction::{Out, In}`). No store function lists a record's versions. `Store.conn` is private to the `store` module and its children.
- Device names allow only `[A-Za-z0-9._-]` (`src/store/devices.rs:7`), so a `@`-prefixed label can never be a device.
- IDs and tokens: `src/ids.rs` `new_token()` (`ck_` + 52 base32 chars), `token_hash()` (SHA-256 hex), `is_valid_id()`.
- Display helpers: `src/cli/output.rs:11` `pub(crate) fn bound_text`, `:24` `pub fn window_text`.
- Test harness: `tests/common/mod.rs` `OWNER_PASSWORD` (:16), `kill_group` (:72, `libc::killpg`, group ≤ 1 refused), `TestServer::start` (:201, sets the owner password), `start_without_owner_password` (:205), `store()` (:273), `seed_record` (:441), `api_at` (GET/POST/PUT with JSON only).
- Migrations: `src/store/schema.rs` `MIGRATIONS = &[MIGRATION_1, MIGRATION_2]`; `run_migrations` and `open_file` are `pub(crate)` in `src/store/mod.rs`.

## Contracts of earlier children (from their plans)
- extraction-worker C3/C4/C7/C8/C10/C11: `jobs` table (`job_type` without CHECK, `session_seq` nullable, `progress`/`stats` JSON text, states `pending|running|done|failed`); `Store::{job_tick, claim_step, submit_step, fail_step, retry_job, jobs_status, job}`; claim dispatches by `step` (`extract`, `judge`) and picks the lowest `(order_at, id)` of a claimable type; failure path with backoff; `retry_job` and tick step 2 reset `progress.rejudges`; `JobView`, `ProviderOffer`, `ClaimedStep`, `StepOutcome` in `src/api.rs`; `[jobs] extraction = "<provider>"` parsed by a `deny_unknown_fields` struct into `JobSettings.routes`; `extract::output::json_object_of`; `store::records::{write_version_tx, load_record}` (`pub(crate)`); `cli::output::jobs_text`; tests: `common::provider::{FakeProvider, deepseek_config}`, `TestServer::start_with_config`, `common::wait_until`. DeepSeek JSON mode needs the word "json" in the prompt (its S4 test).
- markdown-export-import C4/D11: `store::portable::RECORD_TABLES`; every table must be classified (test `every_table_is_classified`); kept tables survive `ck import --replace`; `reset_record_work` releases every `running` job and resets extraction `judge` jobs only; `Store::import_histories(histories, replace)`. Its file format serializes `model::Action` through serde, so a new variant is exported as its snake_case name.
- hybrid-search brief: R7 counts records returned by `ck search`, `ck get`, `ck related` (where the count happens is not planned yet).

## Crate probes (registry sources)
- `maud` 0.27.0: `html!`, `Markup = PreEscaped<String>`, `DOCTYPE`, `PreEscaped`; escapes `& < > "`; the optional `axum` feature (axum-core 0.5) is not needed when the handler builds the response itself.
- `similar` 3.2.1 (rust-version 1.85): `similar::capture_diff_slices_deadline(Algorithm, &[T], &[T], Option<similar::Instant>) -> Vec<DiffOp>`; `DiffOp::as_tag_tuple() -> (DiffTag, Range, Range)`; `DiffTag::{Equal, Delete, Insert, Replace}`; `similar::Instant` is `std::time::Instant`.
- `serde_urlencoded` 0.7.1 is already in `Cargo.lock` (axum `query`); `from_bytes::<Vec<(String, String)>>` keeps repeated keys in order (its own doc example).
- axum 0.8.9: `axum::body::to_bytes(Body, limit)`; `Redirect::to` answers 303; `Router::merge`; `Router::layer` applies only to routes added before it. The `form` feature is not needed.
- ureq 3.6.0: `RequestBuilder::send_form(pairs)`; with `max_redirects(0)` a 3xx response is returned, not followed; no cookie jar without the `cookies` feature (tests send `Cookie` by hand).
- jiff 1.1.0: `Timestamp + SignedDuration` (`impl Add<SignedDuration> for Timestamp`).
