# Scout: context-knowledge

Scope: per-record repo scope. Read-only. Commit main @ b821974. The collect scope code (src/collect/scope.rs, src/config.rs, src/repo.rs, src/collect/mod.rs, src/cli/collect_commands.rs) is unchanged since 45f28e1, so `.works/collect-scope-progress/scout-context-knowledge.md` still holds for it (checked with `git diff 45f28e1 b821974 -- src/collect src/config.rs src/repo.rs src/cli/collect_commands.rs`: empty). That report is cited below instead of re-derived.

## Repo rules
- No AGENTS.md or CLAUDE.md in the repo (checked with `find`). Only README.md and docs/ apply.
- Tests command, documented: `cargo test -j 2 -- --test-threads=2` plus `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check` — README.md:605-609 (section `## Tests`, line 603).
- Client error rule: "Errors are one line on stderr: `ck: <message>`." — see collect-scope-progress scout, Repo rules (README.md:594-595).

## Map
- `src/collect/claude.rs`, `src/collect/codex.rs`, `src/collect/omp.rs`, `src/collect/opencode.rs` — per-harness readers: header (cwd, repo_hint) and turns (tool calls).
- `src/collect/mod.rs` — `clean_records`, `make_turn`, `tool_text`, `tool_input_text`, the scan/decide/upload loop (identity computed once per session at line 638, `SessionUpload` built at ~732-739).
- `src/collect/privacy.rs` — `clean_turn`, `redact_secrets`, `PrivateScan::strip`.
- `src/collect/scope.rs` — `Identities::identity` (202-214), `detect` (217-232), `ScopeRules::decide` (100-159).
- `src/repo.rs` — `detect(dir)` (91), `canonical_identity` (3-42).
- `src/model.rs` — `Turn` (117-121), `Author` (54-58), `RecordContent::normalize` scope canonicalisation (334-339).
- `src/api.rs` — `SessionUpload` (388-397), `SessionSummary` (304-317), `UploadResponse` (298-301), `StatusResponse` (166-176).
- `src/client.rs` — `upload_session` (~149).
- `src/server/mod.rs` — route table, `POST /api/v1/sessions` (203-206).
- `src/server/routes.rs` — `upload_session` (86-124).
- `src/store/sessions.rs` — `SessionMeta` (9-16), `append_turns` (71-), insert (97-110).
- `src/store/schema.rs` — `MIGRATIONS` (1-8), `MIGRATION_2` sessions table (85-98), `MIGRATION_5` (218-), `MIGRATION_6` (230-).
- `src/store/mod.rs` — `run_migrations` (225-244).
- `src/store/jobs.rs` — `JobSession` (80-86) and `scope()` (88-91), `load_session` (156-184), `apply` (824-852), `submit_extract` (1683-1699), `submit_passages` (1861-1886), `candidate_records` (247-265), claim-side prompt build (1050-1104).
- `src/extract/prompt.rs` — `EXTRACT_SYSTEM` (12-31), `PromptSession` (59-63), `extract_prompt` (231-268).
- `src/extract/output.rs` — `RawFinding` (25-38), `build_finding` (112-140), `parse_extract` (192-219).
- `src/extract/merge.rs` — `plan` (207), `new_state` (93-105); scope appears only in a test fixture (417).
- `src/worker.rs` — `run_worker` calls `run_step` (246).
- `src/providers/mod.rs` — `run_step` (50-63): Deepseek and OpencodeGo to `http::run`; Claude and Codex to `cli::run`.
- `src/providers/http.rs` — system and user messages (43-44).
- `src/providers/cli.rs` — `step_arguments` (69-100, 139).
- `src/store/similar.rs` — `candidates` (46-69, exact scope match at 61).
- `src/store/search.rs` — `FILTER` (22), `SCOPE_RANK` (23-24).
- `src/cli/read_commands.rs` — `ck search` repo from cwd (104-120).
- `src/store/consolidation.rs` — scope list for consolidation (1339-1372), merge scope equality (2151-2156, 2288).
- `src/web/records.rs` (52-69), `src/web/view.rs` (195-200 scope facet select), `src/store/web.rs` (183 facet).
- `src/portable/export.rs` (57) and `src/portable/format.rs` (353-357) — export path by scope.

## Current behavior
### 1. Turn data per harness
- Tool calls are kept, rendered as text. Tool results are kept too.
  - Claude: `tool_use` becomes an `Author::Tool` turn via `tool_text(name, input)` (`src/collect/claude.rs:396-398`); `tool_result` at 403-405. Test `root_session_turns_in_order_with_authors` (`src/collect/claude.rs:521`) expects `Bash {"command":"ls"}`.
  - Codex: only `response_item` lines are read (`src/collect/codex.rs:333`). `function_call` arguments are parsed JSON, written as `name {json}` (`src/collect/codex.rs:434-444`); `custom_tool_call` input is raw text (`src/collect/codex.rs:390-392`). Test `tool_calls_and_both_output_shapes_are_tool_turns` (`src/collect/codex.rs:601`).
  - OMP: `toolCall` blocks give `tool_text(name, arguments)` (`src/collect/omp.rs:453-456`); `toolResult` at 466-468. Test `turns_in_order_with_tool_calls_and_results` (`src/collect/omp.rs:553`).
  - Opencode: tool parts give `tool_text(name, state.input)` (`src/collect/opencode.rs:416-423`); output at 430. Test `tool_part_gives_call_and_result_turns` (`src/collect/opencode.rs:698`).
- Argument JSON is serialised verbatim (no key filtering): `tool_input_text` (`src/collect/mod.rs:219`, `write_json_value` after it). File paths, `cd ...` in bash commands, and `file_path` keys all reach the turn text.
- Dropped: reasoning, injected context and non-user/assistant roles (Codex `src/collect/codex.rs:333-...`, test `skips_developer_injected_and_reasoning` at `src/collect/codex.rs:523`; Opencode test `reasoning_synthetic_system_and_idle_are_skipped` at `src/collect/opencode.rs:739`).
- Per-turn cwd: not kept by any harness reader. The cwd is read only for the session header:
  - Claude: first user/assistant line with `cwd` (`src/collect/claude.rs:264-276`). `read_turns` (`src/collect/claude.rs:297-`) never reads `cwd`. Claude fixture lines carry `cwd` on several lines (`src/collect/claude.rs:556`, `:561`), so the field exists per line in the files as the repo's fixtures write them.
  - Codex: `session_meta` payload `cwd` (`src/collect/codex.rs:227`), `repo_hint` from `git.repository_url` (`src/collect/codex.rs:244-256`). No `turn_context` handling in `src/collect` (grep finds none).
  - OMP: session header `cwd` (`src/collect/omp.rs:202-217`), `repo_hint: None` (`:220`).
  - Opencode: `session.directory` as `cwd` (`src/collect/opencode.rs:168`), `repo_hint: None` (`:171`).
- The turn struct sent is `Turn { author, at, text }` (`src/model.rs:117-121`). `Author` is `User | Assistant | Tool` (`src/model.rs:54-58`). No tool name, argument, or cwd field exists on a turn; tool information lives only inside `text`.
- Upload body is `SessionUpload { harness, session, parent, cwd, repo, started_at, first_turn, turns }` (`src/api.rs:389-397`). The collector builds it at `src/collect/mod.rs` ~732-739 with `cwd: found.header.cwd` and `repo: identity.clone()`. `identity` is computed once per session (`src/collect/mod.rs:638`) from `Identities::identity` (`src/collect/scope.rs:202-214`), which is `detect(cwd)` (git remote of the cwd) falling back to `repo_hint`.
- Batches: up to 500 turns or 1 MiB text per upload (`src/collect/mod.rs:282-283`, batching loop ~711-727). Every batch repeats the same `cwd` and `repo`.

### 2. Privacy cleaning
- Removes (`src/collect/privacy.rs`):
  - `<private>...</private>` blocks, case-insensitive, nested (`SCAN` at 12-15; `PrivateScan::strip` 78-115).
  - PEM private key blocks, replaced by `[redacted private-key]` (`src/collect/privacy.rs:10`, `strip`).
  - Secret-shaped strings via `SECRETS` table (18-64) and `redact_secrets` (117-124): AWS keys, GitHub and other tokens, `sk-` keys, Slack, Google, Stripe, `ck_` tokens, JWTs, `Authorization:` bearer values, URL passwords, `password=`/`secret=`/`token=`/`api_key=` assignments.
- `clean_turn` (126-133) applies this to every turn, tool text included. Test `unescaped_tool_input_is_redacted` (`src/collect/privacy.rs:484`).
- Turns over `MAX_TURN_BYTES` (65,536, line 8) are split (`split_turn`, 135-172).
- Paths survive. No rule in `privacy.rs` matches paths or `cd` commands; a path is changed only if it contains one of the secret shapes above.

### 3. Server side
- Sessions table (`src/store/schema.rs:85-98`, MIGRATION_2): `seq`, `harness` (CHECK), `native_id`, `parent_native_id`, `device`, `cwd TEXT NOT NULL`, `repo TEXT` (nullable, line 92), `started_at`, `turn_count`, `extracted_turns`, `created_at`, `updated_at`, `UNIQUE (harness, native_id)`. No later migration alters `sessions` (grep `ALTER TABLE sessions` finds nothing).
- `repo` is written only when the session row is inserted: `src/store/sessions.rs:97-110` (bound at 107). The existing-session path updates only `turn_count` and `updated_at` (`src/store/sessions.rs:116`). Test `first_upload_metadata_is_kept` (`src/store/sessions.rs:654`, assertion at 682) pins that the first upload's `cwd` and `repo` win.
- Route: `POST /api/v1/sessions` (`src/server/mod.rs:203-206`, body limit `SESSION_BODY_LIMIT`). Handler `upload_session` (`src/server/routes.rs:86-124`):
  - session and parent at most 300 chars; `cwd` at most 4096 bytes (92-94).
  - `repo` canonicalised with `repo::canonical_identity`, else `ApiError::invalid("repo {repo} is not a repo identity")` (96-102).
  - `first_turn` not negative; at most 1000 turns per upload; each turn at most 70,000 bytes (104-115).
  - Calls `store.append_turns` with `SessionMeta` (`src/store/sessions.rs:9-16`).
- `JobSession` (`src/store/jobs.rs:80-86`): `seq`, `harness`, `native_id`, `repo: Option<String>`, `started_at`. `scope()` returns `repo` or `"global"` (88-91). `load_session` selects `repo` from `sessions` (156-184). Claim path builds `PromptSession { repo: session.repo.clone(), ... }` (`src/store/jobs.rs:1050-1054`).

### 4. Extraction
- Prompt given to the model: `extract_prompt` puts `"session": {"harness", "repo", "started_at"}` into the user JSON (`src/extract/prompt.rs:256-260`; `"repo": session.repo` at 259). `repo` is null for a session without one. Test `extract_prompt_carries_previous_summary_and_titles` asserts `session.repo` (`src/extract/prompt.rs:605`, assert at 614).
- System prompt (`EXTRACT_SYSTEM`, `src/extract/prompt.rs:12-31`): the answer example (line 16) and per-finding fields are kind, title, body, aliases, valid_from, valid_until, links, quotes (bullets 24-30). No `scope` field is requested or described.
- Scope override: `RawFinding` (`src/extract/output.rs:25-38`) has no `scope` field and no `deny_unknown_fields`, so a model-supplied `scope` is ignored. `build_finding` writes the caller's `scope` (`src/extract/output.rs:112-140`, line 140). `parse_extract(text, part, scope)` forwards it (`src/extract/output.rs:192`, call at 219). Test `scope_comes_from_the_session` (`src/extract/output.rs:535`) sends `"scope": "github.com/other/repo"` and expects the session's repo.
- Callers passing scope: `submit_extract` (`src/store/jobs.rs:1699`, `parse_extract(output, &turns, &session.scope())`), and `submit_passages` (`src/store/jobs.rs:1886`, inside `submit_passages` at 1861).
- Findings to records: `merge::plan` (`src/extract/merge.rs:207`) builds `RecordState` with `content: finding.content.clone()` (`new_state`, `src/extract/merge.rs:93-105`), so the scope from `parse_extract` is what is stored. `apply` (`src/store/jobs.rs:824-852`) calls `create_record_tx` (`src/store/records.rs:314`), which inserts `content.scope` (`insert_head`, `src/store/records.rs:227-250`). `RecordContent::normalize` canonicalises scope to `global` or a repo identity or errors (`src/model.rs:334-339`).
- `src/extract/merge.rs:417` is a test fixture (`scope: "global"`), not production scope use.
- Dedupe candidates use exact scope: `candidate_records` (`src/store/jobs.rs:247-265`) calls `candidates`, whose SQL is `WHERE r.scope = ?1` (`src/store/similar.rs:61`).
- Both workers get the same prompt. The job's `system` (`EXTRACT_SYSTEM`) and `prompt` (`extract_prompt`) are built at `src/store/jobs.rs:1096-1104`. `run_worker` calls `run_step` (`src/worker.rs:246`). `run_step` (`src/providers/mod.rs:55-59`): `Deepseek | OpencodeGo` go to `http::run`, which sends `step.system` and `step.prompt` as system and user messages (`src/providers/http.rs:43-44`). `Claude | Codex` go to `cli::run`, which passes `step.system` via `--system-prompt` (`src/providers/cli.rs:97-98`) or concatenates both (`src/providers/cli.rs:139`). "Built-in DeepSeek worker" is therefore the same worker path with `ProviderKind::Deepseek` (`src/config.rs:1205-1211`); no separate DeepSeek code path was found.

### 5. Record scope elsewhere
- `ck search`: `repo::detect(current_dir)` gives the repo (`src/cli/read_commands.rs:104-105`). SQL filter `(r.scope = 'global' OR r.scope = ?2 OR ?3)` (`src/store/search.rs:22`); `SCOPE_RANK` boosts exact scope (23-24, `REPO_BOOST` in same file). With `--all-repos` the filter is off (`src/store/search.rs:22` `?3`).
- Consolidation: scope list is every distinct record scope when `all_repos`, else `[repo, "global"]` (`src/store/consolidation.rs:1339-1349`); searched per scope (1361-1372). Merges require equal scope (`src/store/consolidation.rs:2151-2156`, `:2288`).
- Web: record list scope from query (`src/web/records.rs:52-69`); scope facet from `browse_facet("scope")` (`src/store/web.rs:183`), select at `src/web/view.rs:195-200`; edit form field (`src/web/view.rs:771`, `src/web/actions.rs:113`). These are per record, not per session.
- Export: `format::record_path(scope, title, id)` puts each record under `records/<scope dir>/` (`src/portable/export.rs:57`, `src/portable/format.rs:353-357`).
- One-scope-per-session assumption is in the sessions row and API: single `repo` column (`src/store/schema.rs:92`), single `repo` field in `SessionUpload` (`src/api.rs:394`) and `SessionSummary` (`src/api.rs:304-317`), and `JobSession::scope()` (`src/store/jobs.rs:88-91`). Per-record scope already exists, so this is the only session-level assumption.

### 6. Migrations
- `MIGRATIONS` is an ordered array of raw SQL constants `MIGRATION_1` to `MIGRATION_6` (`src/store/schema.rs:1-8`).
- `run_migrations` (`src/store/mod.rs:225-244`) reads `PRAGMA user_version`, refuses a database newer than the binary (232-236), runs `migrations[version]` in a transaction, sets `user_version = version + 1`, and loops. Called from `src/store/mod.rs:164` and `:174`.
- Column-add pattern exists: `MIGRATION_5` has `ALTER TABLE jobs ADD COLUMN record_id TEXT;` plus an index (`src/store/schema.rs:218-222`). Test `records.rs:1142-1151` (in `src/store/records.rs`) asserts `user_version == MIGRATIONS.len()`.
- A new column or table is a new `MIGRATION_7` const and an entry in `MIGRATIONS`. Editing an applied constant is not guarded by the repo; no repo rule covers it.

### 7. API compatibility
- `SessionUpload` has no `deny_unknown_fields` (`src/api.rs:388-397`). The only `deny_unknown_fields` uses are in `src/config.rs`, `src/cli/edit.rs`, `src/eval/mod.rs`, `src/portable/format.rs`. Server handler takes `Json<SessionUpload>` (`src/server/routes.rs:89`), so unknown fields are ignored by serde.
- Optional fields already use `Option` with `#[serde(default)]` elsewhere in `src/api.rs` (e.g. `StatusResponse.collection`, `:170-171`).
- Version check: none found for uploads. `StatusResponse.server_version` (`src/api.rs:167`) is printed next to the client version by `ck status` (`src/cli/read_commands.rs:38-39`). No handshake or minimum-version check exists.

### 8. Existing tests
- Upload route (`tests/session_api.rs`): helper `upload(session)` (14), `upload_twice_stores_turns_once` (74), `upload_with_gap_returns_the_server_count` (107), `upload_rejects_invalid_fields_and_stores_nothing` (126), `upload_canonicalizes_repo` (173), `three_mebibyte_upload_is_accepted` (186), `pending_sessions_are_listed` (201). No test for the 1000-turn or 70,000-byte limits (grep `1000 turns|70000 bytes` in `tests/` is empty).
- Store upload (`src/store/sessions.rs`): `append_creates_session_and_numbers_turns` (413), `overlapping_upload_stores_only_new_turns` (503), `first_upload_metadata_is_kept` (654).
- Collect end to end (`tests/collect.rs`): `include_root_collects_repo_and_worktree_only` (316), `private_text_excluded_repo_and_keys_never_reach_the_server` (381), `rerun_uploads_nothing_and_appended_turns_once` (180), `default_scope_skips_cache_and_tmp` (827), `worktree_of_a_deep_repo_counts_for_include` (1568).
- Extraction output (`src/extract/output.rs`): `scope_comes_from_the_session` (535), `bad_fields_drop_only_that_finding` (546), `links_are_remapped_and_bad_links_dropped` (605).
- Extraction end to end (`tests/extraction.rs`): `short_session_with_one_decision_yields_it` (248, scope asserted at 424), `fabricated_quote_is_rejected_others_kept` (298), `appended_turns_update_one_summary_without_duplicate_findings` (591).
- Scope in search and similarity: `src/store/search.rs:392` `repeated_git_suffix_scope_is_found_from_the_same_remote`; `src/store/similar.rs:400` `candidates_are_limited_to_the_exact_scope`.
- Prompt: `src/extract/prompt.rs:605` `extract_prompt_carries_previous_summary_and_titles`; `:689` `system_prompts_state_the_data_rule_and_the_json_word`.
- Harness readers: `src/collect/claude.rs:521`, `src/collect/codex.rs:601`, `src/collect/omp.rs:553`, `src/collect/opencode.rs:698`, `src/collect/privacy.rs:484`.
- Command: `cargo test -j 2 -- --test-threads=2` (README.md:607).

## Pattern
- `src/extract/output.rs:112-140` `build_finding` takes scope as a parameter from the caller. A repo-per-finding choice would mirror this: pass an allowed set, not a model string.
- `src/store/sessions.rs:97-110` insert with `repo` bound from `SessionMeta` — mirror for any new session column, and note the first-insert-only rule.
- `src/store/schema.rs:218-222` `MIGRATION_5` `ALTER TABLE ... ADD COLUMN` — mirror for a new column.
- `src/server/routes.rs:96-102` canonicalise-or-reject pattern for `repo` — mirror for any list of repos.
- `src/collect/scope.rs:129-133` exclude check by identity — the place where a repo-list filter would sit on the client.
- `src/collect/mod.rs:282-283` batch limits constant pattern.

## Contracts
- `POST /api/v1/sessions` body `SessionUpload` — `src/api.rs:389-397`, `src/server/routes.rs:86-124`, `src/client.rs:149`.
- `UploadResponse { turn_count, accepted }` — `src/api.rs:298-301`.
- `RecordContent.scope`: `global` or repo identity — `src/model.rs:334-339`, `src/model.rs:485-493`.
- Extraction job `prompt` JSON shape: `session.repo`, `harness`, `started_at` — `src/extract/prompt.rs:256-260`.
- Extraction model output per finding (no scope key): `src/extract/output.rs:25-38`, schema text `src/extract/prompt.rs:15-30`.
- Sessions table columns — `src/store/schema.rs:85-98`.
- `SessionSummary` (API listing) includes single `repo` — `src/api.rs:304-317`.
- Export path `records/<scope>/...` — `src/portable/format.rs:353-357`.

## Must not change
- Server canonicalises upload `repo` and rejects non-identities — `src/server/routes.rs:96-102`; test `tests/session_api.rs:173` `upload_canonicalizes_repo`.
- First upload's `cwd` and `repo` win for a session — `src/store/sessions.rs:654` `first_upload_metadata_is_kept`.
- Records are matched for dedupe by exact scope — `src/store/similar.rs:61`; test `src/store/similar.rs:400`.
- Model-supplied `scope` is ignored, not trusted — `src/extract/output.rs:535` `scope_comes_from_the_session`.
- Tool turn text format `name {json}` — `src/collect/claude.rs:521` (asserts `Bash {"command":"ls"}`), `src/collect/codex.rs:601`, `src/collect/omp.rs:553`, `src/collect/opencode.rs:698`.
- Privacy redaction and `<private>` removal — `src/collect/privacy.rs:484` and the tests from `:194` onward.
- Excluded repos never uploaded (session-level) — `tests/collect.rs:381`, and `src/collect/scope.rs:119-133` (exclude checked before include; excludes checked against the session chain's cwd and identity, not against any path-derived repo).
- Exclude is applied on the client only: `upload_session` (`src/server/routes.rs:86-124`) has no exclude list, so any new per-file repo list must be filtered before upload.
- Schema applied in order; `user_version` equals `MIGRATIONS.len()` — `src/store/records.rs:1142-1151`.
- Global fallback for sessions with no repo — `src/store/jobs.rs:90` and `src/store/search.rs:22`.

## Open decisions
- Shape of the new upload field (list of repos vs replacing `repo`), and whether `repo` stays as the session's primary repo. Not settled by the repo.
- Which signals count as "touched": file paths in tool arguments (which keys: `file_path`, `path`, Codex `patch` text), bash `cd`, and cwd changes. Per-turn cwd is not kept by any reader today (see Current behavior 1).
- How a path maps to a repo: nearest git toplevel via `repo::detect` (`src/repo.rs:91`) vs `repos_under` (`src/collect/scope.rs:264-312`). Not settled; paths outside any repo (e.g. `~/code/notes`) have no defined result.
- Whether the model picks one repo per finding from an offered list, or the server picks. Output schema has no scope key (`src/extract/prompt.rs:15-30`), and nothing validates a model-chosen scope against an offered list today.
- What happens when a finding fits none of the offered repos: fall back to `global` (today's rule for `None`, `src/store/jobs.rs:90`) or drop it. Not settled.
- Sessions touching repos after their first upload: `append_turns` keeps first-insert metadata (`src/store/sessions.rs:97-110`, test `:654`), and collect skips already-saved sessions (`src/collect/mod.rs:632-637`, per the earlier scout). Whether a late-detected repo needs an update path and a re-upload is not settled.
- Whether excluded repos are checked in the collector only, or also on the server. Server has no exclude config (`src/server/routes.rs:86-124`).
- Whether the extraction prompt should show the list of candidate repos (replacing `session.repo` at `src/extract/prompt.rs:259`) and how this changes the prompt budget (`src/extract/prompt.rs:196-225`).
- Dedupe when one finding applies to two repos: exact-scope matching (`src/store/similar.rs:61`) would not match across scopes. Not settled.
- Backfill of existing records and sessions. Not settled.
- Version skew: no upload version check exists (see Current behavior 7); whether an old client that omits the field or a new server that gets an old client's body must behave in a specific way is not settled.
- Whether a DeepSeek-specific prompt is wanted: none exists; both paths use `EXTRACT_SYSTEM` (`src/store/jobs.rs:1104`).
