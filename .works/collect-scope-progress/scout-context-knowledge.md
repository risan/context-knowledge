# Scout: context-knowledge

Scope: `[collect]` include/exclude (src/config.rs, src/collect/scope.rs, src/repo.rs), `ck collect` flow (src/cli/collect_commands.rs, src/collect/mod.rs), docs, tests. Read-only. Commit main @ 45f28e1.

## Repo rules
- No AGENTS.md or CLAUDE.md exists in the repo root (checked: `ls` shows none). Only README.md and docs/ apply.
- README exit-code rule: "Errors are one line on stderr: `ck: <message>`." — README.md:594-595 (section `## Exit codes`, line 586).
- Client config is read by `ck` from `~/.config/ck/config.toml` or `CK_CONFIG` — README.md:229-230.

## Map
- `src/config.rs:219-223` — `CollectConfig { include: Vec<PathBuf>, exclude_paths: Vec<PathBuf>, exclude_repos: Vec<String> }`. Only three fields; no include-identity field exists.
- `src/config.rs:226-238` — `CollectFileConfig` / `CollectSection { include: Vec<String>, exclude: Vec<String> }`, with `#[serde(deny_unknown_fields)]` on the section (line 232).
- `src/config.rs:240-278` — `load_collect_config(path, home)`: missing file gives defaults; parse errors and entry errors.
- `src/config.rs:280-318` — `expand_entry`: `~`, `~/`, `/` prefixes only; trailing `/` stripped; `.`/`..` rejected.
- `src/repo.rs:3-42` — `canonical_identity` (repo identity normaliser).
- `src/repo.rs:44-46` — `is_repo_identity`.
- `src/repo.rs:48-81` — `normalize_remote` (git URL to identity).
- `src/repo.rs:91-143` — `detect(dir)`: runs `git -C <dir> remote -v`; prefers `origin`, else the single remote, else a note.
- `src/collect/scope.rs:60-67` — `SkipReason { OwnJob, Excluded, OutsideInclude, BeforeSetup, UnresolvedParent }`.
- `src/collect/scope.rs:69-97` — `ScopeRules` and `ScopeRules::new`. Built-in excluded paths are `~/.cache` and `/tmp` (lines 79-82); config `exclude_paths` are appended; `include` becomes `PathForms`.
- `src/collect/scope.rs:99-159` — `ScopeRules::decide`: the check order is in Current behavior below.
- `src/collect/scope.rs:191-233` — `Identities` and `detect(cwd, include)`: per-cwd identity cache; `repo_hint` applied per header.
- `src/collect/scope.rs:264-312` — `repos_under(roots, max_dirs)`: walks include roots for `.git` dirs, skipping `.git`, `node_modules`, `vendor`, `target`; `MAX_WALK_DIRS = 200_000` (line 9).
- `src/collect/mod.rs:288-302` — `RunOptions { history, dry_run }` and `RunSummary`.
- `src/collect/mod.rs:497-` — `run(options, paths, config, client, now)`, the whole scan, decide and upload flow.
- `src/collect/mod.rs:282-286` — batch and report limits (`MAX_BATCH_TURNS = 500`, `MAX_BATCH_BYTES = 1 MiB`).
- `src/collect/mod.rs:42` — `READ_CHUNK_TURNS = 2000`.
- `src/cli/collect_commands.rs:40-78` — `collect(history, dry_run)`: loads config, builds client (none when dry-run), calls `run`, prints, maps errors to exit.
- `src/cli/collect_commands.rs:80-89` — `skipped_line`.
- `src/cli/collect_commands.rs:91-146` — `print_summary`.
- `src/cli/mod.rs:112-118` — `Command::Collect { history, dry_run }` with `--history` and `--dry-run` flags only.
- `src/cli/mod.rs:444-447` — `eprintln!("ck: {}", ...)` for any `Failure`.
- `src/setup.rs:148-185` — `unit_files`: `ck-collect.service` (`ExecStart="<ck>" collect`, no flags) and `ck-collect.timer` (`OnCalendar=*:0/15`, `Persistent=true`).
- `src/cli/collect_commands.rs:340-368` — `install_timer`, prints `timer: ck-collect.timer enabled (every 15 minutes)`.
- `src/client.rs:149-150` — `upload_session` (POST `/api/v1/sessions`).
- `src/client.rs:166-170` — `report_collect_run` (POST `/api/v1/collect/runs`).
- `src/api.rs:337-343` — `SkipCounts` (serialised run report).
- `src/api.rs:389-397` — `SessionUpload` (`repo: Option<String>` at line 394).
- `src/collect/state.rs:280-306` — `RunLock` (`collect.lock` in state dir, try-lock, refuses a concurrent run).
- `README.md` and `docs/json.md` — see Contracts and Tests.

## Current behavior
### 1. Parsing and validation of `[collect]`
- `include` entries go only through `expand_entry`. Any entry not starting with `~`, `~/` or `/` fails with `collect entry {entry:?} in {config path} must be an absolute path` (`src/config.rs:289-296`). So a repo identity such as `github.com/acme/widgets` in `include` is rejected with that message. The test `collect_config_rejects_bad_entries` checks it at `src/config.rs:846-848` (it asserts only that the error contains the entry text and the config path).
- `exclude` entries are classified by prefix (`src/config.rs:266-268`): `~`, `~/` or `/` means a path (goes through `expand_entry`). Anything else goes to `repo::canonical_identity`. If that returns `None`, the error is `collect exclude entry {entry:?} in {config path} is not a path or repo identity` (`src/config.rs:270-275`). `https://x/y` is rejected this way (test at `src/config.rs:849`).
- Entries that are neither `include` nor `exclude` never reach the repo path, so `include` has no identity form at all.
- Unknown keys in `[collect]` are an error (`deny_unknown_fields`, `src/config.rs:232`). Test: `exlude = []` at `src/config.rs:850`.
- Malformed TOML gives `invalid collect config {path}: ...` (`src/config.rs:253-258`). Unreadable file gives `cannot read client config {path}: ...` (`src/config.rs:246-251`).
- Identity normalisation (`src/repo.rs:3-42`):
  - Rejected when empty, longer than 300 bytes, containing whitespace, containing `://`, having no `/`, having a `:` or `@` in the host part, or having an empty path after stripping (lines 5-16, 37-39).
  - Host is lowercased. The path is lowercased only for `github.com`, `gitlab.com`, `bitbucket.org` (lines 18, 27-31).
  - Empty path segments are dropped; trailing `.git` is stripped repeatedly (lines 19-23, 34-36).
  - Output is `host/path`. Example from the test table: `github.com/Acme/Widgets` → `github.com/acme/widgets` (`src/repo.rs:156`); `Git.Example.com/Team/Repo.git` → `git.example.com/Team/Repo` (`src/repo.rs:166-168`).
- Excludes are stored as `exclude_paths` (`PathBuf`, `config.rs:221`) and `exclude_repos` (`String`, `config.rs:222`). No validation of `include` against `exclude` overlap.

### 2. How scope is applied
- Identity source: `Identities::identity` (`src/collect/scope.rs:202-214`). It takes `crate::repo::detect(cwd)` (the git remote of the session's cwd; origin preferred, else the single remote, see `src/repo.rs:91-143`). If that yields none, it falls back to `header.repo_hint` (set only by Codex from its repository URL, `src/collect/codex.rs:244-256`). For a cwd that no longer exists, `detect` (`src/collect/scope.rs:217-232`) uses the nearest existing ancestor, but only when that ancestor is under an include root and the git toplevel is under that root too.
- Order of checks in `ScopeRules::decide` (`src/collect/scope.rs:100-159`):
  1. `OwnJob`: any header in the chain (session and its parents) whose cwd is under the job dir (lines 107-118).
  2. `Excluded`: for each header in the chain, its cwd under an `exclude_paths` root (built-ins `~/.cache`, `/tmp`, plus config) (lines 119-128), then its identity in `exclude_repos` (lines 129-133). Checks apply to the whole chain, so an excluded ancestor excludes a child.
  3. `OutsideInclude` (only if `include` is non-empty, lines 135-147): the chain root (`chain.last()`, i.e. the top-most ancestor, or the session itself) must be under an include root, OR its identity must be in `repos_under_includes`.
  4. `BeforeSetup` (lines 149-156): only when not `history` and not `tracked` (position already saved), and the root's `started_at` is before `setup_at`.
  - `UnresolvedParent` is not produced by `decide`; it comes from `ancestors()` (`src/collect/scope.rs:162-188`) and is checked earlier in `run()` (`src/collect/mod.rs:563-570`).
- "Excluded" vs "outside include roots": Excluded means matched an exclude path/repo (or built-in path) — checked before includes, so an excluded repo wins even if under an include root. "Outside include roots" means `include` is non-empty and neither the root's cwd nor its identity matched.
- Two-pass include walk (`src/collect/mod.rs:583-601`): when a session is `OutsideInclude`, `repos_under(&config.include, MAX_WALK_DIRS)` runs once per run (`src/collect/mod.rs:584-585`), and `decide` runs again with that walk's identities. A walk error (e.g. "include-root walk stopped after 200000 directories") is pushed to `refused` (`src/collect/mod.rs:586-588`) and makes the run exit 2 (`src/cli/collect_commands.rs:65-74`).
- Sessions with no repo identity (no git remote, not a git repo, or a local-path remote): `identity` is `None` and `exclude_repos` cannot match them; path exclusions still apply. With `include` empty they are collected with `repo: None` (`src/collect/mod.rs:736`). With `include` non-empty they are collected only if their cwd is under an include root; otherwise `OutsideInclude`. Dry-run labels them `(no repo)` (`src/cli/collect_commands.rs:97`).
- Skipped counters: `run()` increments `skipped.{unresolved_parent, own_job, excluded, outside_include, before_setup}` (`src/collect/mod.rs:563-628`) and returns them in `RunSummary.skipped` (`src/collect/mod.rs:293-295`). Printed by `skipped_line` (`src/cli/collect_commands.rs:80-89`) as `skipped: N excluded, N own jobs, N outside include roots, N before setup, N with unknown parent`. Serialised as `SkipCounts` (`src/api.rs:337-343`) into the run report.
- A session already at its saved position is silently `continue`d (not counted as skipped), `src/collect/mod.rs:632-637`.

### 3. The `ck collect` flow
- Entry: `collect_commands::collect(history, dry_run)` (`src/cli/collect_commands.rs:40-78`). Loads client config (`load_collect_config`, line 42-43). Builds a `Client` via `client_from_env()` unless dry-run (lines 44-48).
- `collect::run` (`src/collect/mod.rs:497-`):
  1. Lock: `RunLock::acquire(&paths.state_dir)` unless dry-run (lines 504-508). Concurrent run error: `another ck collect is running (lock ...)` (`src/collect/state.rs:303-305`).
  2. Without `--history` and without `setup_at`, returns error `ck setup has not run on this machine; run ck setup, or ck collect --history to collect older sessions` (`src/collect/mod.rs:511-516`).
  3. Discovery: for all four harnesses (`Harness::ALL`, order claude, codex, omp, opencode; `src/model.rs` test line 508), `discover_harness` runs (lines 520-534). This is the scan phase; it completes for all harnesses before any upload.
  4. Scope decision per found session (lines 559-641). Candidates are sorted by harness, `started_at`, `native_id` (lines 643-649).
  5. Dry-run returns here with `would_collect` groups (lines 651-669): no upload, no `report_collect_run`.
  6. Upload loop (lines 681-829): per session, read in chunks (`read_harness`, `READ_CHUNK_TURNS = 2000` at line 42), then batches of up to 500 turns or 1 MiB text (lines 711-727), each batch one `client.upload_session` call (lines 731-741). Response `turn_count` / `accepted` update counters; position saved after each batch (`state.save_position`, lines 765-770, 808-813). A 400 response refuses that session only (lines 773-784). Other errors set `aborted` and stop (lines 785-789, 826-828).
  7. After the loop: `run_report` built (line 841), saved locally (`save_last_run`, line 842), and posted via `client.report_collect_run` (line 843). A post failure is recorded as `mark_undelivered` and added to `aborted` (lines 843-850).
- Output: no output happens during the run. Everything is printed at the end by `print_summary` (`src/cli/collect_commands.rs:91-146`), via `println!` (stdout). Per-harness line: `{harness}: {sessions} sessions, {turns} turns` (line 118-123), with optional `; N malformed records skipped`, `; N sessions in unknown format`, `; error: ...`. Not-installed harness: `{harness}: not installed` (line 114). Then the `skipped:` line (line 141), then `uploaded {uploaded_sessions} sessions, {uploaded_turns} turns` (lines 142-145).
- Dry-run lines (`src/cli/collect_commands.rs:92-107`): `would collect {harness} {identity or (no repo)}: {count} sessions`, then `skipped: ...`, then `would collect {total} sessions; nothing uploaded`.
- Errors: returned as `Failure` and printed on stderr as `ck: <message>` (`src/cli/mod.rs:444-447`). Exit code from `Failure.code`; `collect` uses `Failure::error` (exit 2 per README). Final error when refusals exist: `{n} sessions were refused or a harness failed; see ck status` (`src/cli/collect_commands.rs:71-74`). Aborted run: its message is returned as the error (lines 62-64).
- Flags: `--history` and `--dry-run` only (`src/cli/mod.rs:113-118`). No `--json` or `--quiet` for `collect` (grep for `quiet` in `src/` returns nothing).
- stdout vs stderr: summary on stdout (`println!`); errors on stderr. No `eprintln!` in `src/collect/` or `collect_commands.rs`.
- Systemd timer: `ck-collect.service` runs `"<ck path>" collect` with no flags (`src/setup.rs:171`), `Type=oneshot`, environment pinned to CK_CONFIG and XDG paths (`src/setup.rs:160-171`). Timer `OnCalendar=*:0/15`, `Persistent=true` (`src/setup.rs:173-182`). Under systemd stdin is not a TTY and the output goes to the journal.
- TTY and progress: `std::io::IsTerminal` is used once in the crate, `src/cli/collect_commands.rs:206` (`std::io::stdin().is_terminal()` for the token prompt in setup). No progress output, spinner or TTY check exists in the collect path or anywhere else in `src/`. `grep` for `progress`/`spinner` hits only job and consolidation "progress" data types (e.g. `src/extract/mod.rs:15`), not terminal output.
- Crates (Cargo.toml lines 8-33 `[dependencies]`): clap, serde, serde_json, jiff, getrandom, sha2, rusqlite, axum, tokio, toml, ureq, argon2, rpassword, toml_edit, regex, libc, ort, unicode-segmentation, maud, similar, serde_urlencoded. No indicatif, console, crossterm or other progress crate. `Cargo.lock` has no `indicatif` entry (grep returns nothing). Dev-deps: tempfile, libc, rusqlite, portable-pty (`Cargo.toml` dev-dependencies).
- Harness scanning and sessions are read sequentially; no threads in the collect path (`src/collect/mod.rs` has no thread or rayon use found in the flow above).

## Pattern
- `src/config.rs:226-238` `CollectSection` with `deny_unknown_fields` — mirror this for any new `[collect]` key.
- `src/config.rs:266-277` — the path-vs-identity split by prefix and `canonical_identity` is the existing pattern for exclude; an owner/org pattern would need a new classification step and error text.
- `src/repo.rs:3-42` `canonical_identity` — the owner/org glob would match against the canonical `host/owner/...` string produced here.
- `src/collect/scope.rs:100-159` `decide` — exclusion checks are a loop over the chain with `identity_of`; a pattern exclude would go next to line 129-133.
- `src/collect/scope.rs:264-312` `repos_under` — existing walk-based identity discovery for include roots.
- `src/cli/collect_commands.rs:91-146` `print_summary` — existing summary-line pattern for stdout.
- `src/setup.rs:148-185` `unit_files` — the timer unit that runs `collect` without flags.

## Tests
- Framework: Rust built-in test harness (`cargo test`) with `tempfile` (dev-dep) and integration tests in `tests/`; `TestServer` and `CollectHome` helpers in `tests/collect.rs`.
- Command: Unknown. No repo doc or CI file in the repo was found that gives a verified test command. (`README.md:603` has a `## Tests` heading; its content was not read, so no command is verified.)
- Closest test: `src/config.rs:799` `collect_config_parses_include_and_exclude` — parses include paths, exclude paths and exclude repo identity.
- Closest test: `src/config.rs:837` `collect_config_rejects_bad_entries` — the rejection cases, including `github.com/acme/widgets` in include (line 846).
- Closest test: `src/collect/scope.rs:490` `decision_table` — order and results of `decide` (OwnJob, Excluded for paths and repos incl. ancestors, OutsideInclude, time scope).
- Closest test: `src/collect/scope.rs:417` `is_under_matches_whole_components`.
- Closest test: `src/repo.rs:154` `canonical_identity_table` and `src/repo.rs:190` `canonical_identity_is_idempotent`.
- Closest test: `src/collect/scope.rs:742` `repos_under_finds_every_repo_and_skips_dependency_trees`, `src/collect/scope.rs:795` `walk_stops_at_the_limit_with_an_error`.
- Closest test (integration): `tests/collect.rs:316` `include_root_collects_repo_and_worktree_only` (config `[collect]\ninclude = ["~/code"]`).
- Closest test (integration): `tests/collect.rs:381` `private_text_excluded_repo_and_keys_never_reach_the_server` (config `exclude = ["github.com/acme/secret"]`).
- Closest test (integration): `tests/collect.rs:827` `default_scope_skips_cache_and_tmp`; `tests/collect.rs:456` `job_directory_sessions_and_children_are_skipped`.
- Closest test (integration): `tests/collect.rs:1568` `worktree_of_a_deep_repo_counts_for_include`.
- Output assertions: `tests/collect.rs:202,219,243,293,605,1401` check `uploaded N sessions, M turns`; `tests/collect.rs:573-581` checks `--history --dry-run` lines `would collect claude github.com/acme/widgets: 1 sessions` and `would collect 1 sessions; nothing uploaded`.
- Concurrency: `tests/collect.rs:872` `concurrent_run_is_refused`; `src/collect/state.rs:434-444` RunLock test.
- Unit: `src/collect/mod.rs:935` `run_report_caps_samples_and_error_lengths`; `src/collect/mod.rs:868` `next_quarter_hour_steps_to_the_next_boundary`.
- Unit: `src/setup.rs:247` `unit_files_have_the_exact_text` (pins the timer and service text, including `ExecStart="/usr/bin/ck" collect`).
- Unit (repo detection): `src/collect/scope.rs` `identity_falls_back_to_repo_hint` (line 1011), `repo_hint_is_never_shared_between_sessions_of_one_cwd` (line 1029).
- Note: no test found for skipped-count text (`skipped:` line) beyond the dry-run path; `grep "skipped:"` in `tests/` returns nothing.

## Contracts
- `[collect]` config keys `include` (array of strings), `exclude` (array of strings), all else rejected — `src/config.rs:226-238`; documented at `README.md:347-353`.
- Repo identity form `host/owner/repo` (lowercase for github.com, gitlab.com, bitbucket.org) — `src/repo.rs:3-42`; documented as "paths or repo identities" at `README.md:352`.
- Exclude-only rule documented: "`exclude` entries are added to the built-in exclusions, never replace them." — `README.md:357-358`.
- Include rule documented: "a session counts only when its working directory is under a root or its repository identity is a repository found under a root" — `README.md:355-356`.
- Run report JSON `skipped` object with keys `own_job`, `excluded`, `outside_include`, `before_setup`, `unresolved_parent` — `docs/json.md:56-57`; example at `docs/json.md:38`.
- `POST /api/v1/sessions` (`SessionUpload` with `repo` optional) — `src/client.rs:149-150`, `src/api.rs:389-397`. `POST /api/v1/collect/runs` — `src/client.rs:166-170`, `docs/json.md:205`.
- CLI: `ck collect [--history] [--dry-run]` — `src/cli/mod.rs:113-118`; `ck setup` timer `ck-collect.timer` every 15 minutes — `src/cli/collect_commands.rs:365`, `README.md:318`.
- Summary line text in `src/cli/collect_commands.rs:91-146` and dry-run lines at `:92-107`; no docs in README quote these lines (grep `uploaded` in README returns nothing).

## Must not change
- Exclude-wins-over-include ordering in `decide` (Excluded before OutsideInclude) — `src/collect/scope.rs:119-147`, `tests/collect.rs:381` (private_text_excluded_repo...), `src/collect/scope.rs:490` decision_table.
- Built-in exclusions `~/.cache` and `/tmp` always applied; config can only add — `src/collect/scope.rs:79-82`, `README.md:357-358`, `tests/collect.rs:827`.
- Job-directory sessions always skipped first — `src/collect/scope.rs:107-118`, `tests/collect.rs:456`.
- Include counts a worktree outside the root when its repo is under a root — `src/collect/scope.rs:135-147` and `src/collect/mod.rs:583-601`, `tests/collect.rs:316`, `tests/collect.rs:1568`.
- Identity canonical form and idempotence — `src/repo.rs:154-222` (`canonical_identity_table`, `canonical_identity_is_idempotent`). A pattern matcher must compare against canonical identities.
- Rejected-entry messages: `src/config.rs:846-848` checks that the entry text and the config path appear in the error. Changing the wording must keep both.
- Stdout summary text parsed by `tests/collect.rs:202,219,243,293,573-605,1401`: `uploaded N sessions, M turns`, `would collect ...`.
- Stderr only for errors (`ck: <message>`, `src/cli/mod.rs:446`; README.md:594-595). A progress line on stderr would not change this contract, but stdout is asserted by tests (`stdout_of`).
- Timer unit text pinned by `src/setup.rs:247` `unit_files_have_the_exact_text`; adding flags to `ExecStart` changes it.
- Single-run lock — `tests/collect.rs:872` `concurrent_run_is_refused`, `src/collect/state.rs:434-444`.
- Upload batch limits and `--dry-run` never contacting a server — `src/collect/mod.rs:651-669`, `README.md:355-356`, `README.md:341` ("`--history --dry-run` lists what it would upload and contacts no server").

## Open decisions
- Owner/org pattern syntax (e.g. `github.com/jbandassociates/*`): not defined in the repo. Matching against canonical identity vs raw remote, glob vs prefix, whether `include` may also take identity patterns (currently rejected with "must be an absolute path"), and how a pattern combines with `exclude` precedence are not settled by the repo.
- Whether pattern matching applies to `repos_under_includes` walk results and to `repo_hint` (Codex) — not settled.
- Progress output: whether it goes to stderr or stdout, whether it is suppressed when stdout/stderr is not a TTY (the timer runs non-TTY), and whether a `--quiet` or `--json` flag is wanted — none exists or is specified. `IsTerminal` is only used in `collect_commands.rs:206`.
- Progress granularity: the run has three phases (scan/discover, scope decide with a possible repo walk, upload). Which unit to count (sessions, turns, bytes) is not specified. Scope decisions for all sessions happen before any upload (`src/collect/mod.rs:559-649`), so a total is known before upload starts.
- Whether the new progress crate (if any) is allowed: no progress crate is in Cargo.toml; adding one is not decided by the repo.
- Test command: Unknown (see Tests).
