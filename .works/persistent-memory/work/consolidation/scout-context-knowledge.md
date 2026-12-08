# Scout addendum: consolidation

Checked 2026-12-08 against `main` @ `cda7e47` (core-server #1, session-collect #2, extraction-worker #3 merged). markdown-export-import, hybrid-search and web-view are planned (`Status: ready`) and build before this child; their plans are the interface.

## Verified on main (cda7e47)
- Queue: `src/store/jobs.rs` — `claim_attempt` selects only `job_type = 'extraction'` (`:940`); `submit_step` loads the session before dispatching on `step` (`:1270`); `set_failed` sets `retry_at` by backoff for every job (`:531`); `set_done` writes `progress = '{}'` (`:568`); tick and `retry_job` run `json_set(progress, '$.rejudges', 0)` on any failed job (`:1190`, `:1346`). `provider_for` returns `None` for an empty offer list (`:212`).
- Partial unique index `jobs_open_extraction` and `session_summaries` (one row per session, upserted with `ON CONFLICT (session_seq) DO UPDATE`, `job_id` = the last job) in `MIGRATION_3` (`src/store/schema.rs`).
- Workers: `src/worker.rs` — `JobHost::claim(&self, offers: &[ProviderOffer])`; `run_worker` builds offers from providers only. `ClaimRequest { providers }` (`src/api.rs:352`); server claim refuses 0 offers (`src/server/jobs.rs:20`). `ck worker` exits 2 with no provider (`src/cli/worker_commands.rs:16`).
- Process supervision: `src/providers/cli.rs` `supervise(child, input, timeout_secs)` (`:202`, private), `kill_group` (`:182`, pid > 1 check, `libc::killpg`), `spawn` sets `process_group(0)` and `PR_SET_PDEATHSIG`.
- Records: `create_record_tx`, `write_version_tx`, `load_record` are `pub(crate)` (`src/store/records.rs:306`, `:347`, `:149`); `write_version_tx` writes no version when the state is equal, except for `Action::Restore`.
- Model: `Source::RepoCheck { repo, commit, paths, result, added_at }` (`src/model.rs`); `Action` = add, edit, confirm, restore, link, extract; `CONFLICTS_WITH`, `SUPERSEDES` constants; `RecordContent::same_claim`.
- Merge helpers: `extract::merge::{evidence_time, trust_rank, same_quote}` are `pub`; `add_evidence`, `merge_aliases` private. `extract::output::{json_object_of (pub), collapse_whitespace (pub(crate))}`; `extract::prompt::json_chars` pub.
- Repo identity: `repo::detect(dir)` runs `git -C <dir> remote -v`, origin first (`src/repo.rs:91`); `repo::is_repo_identity`.
- Restore route: `routes::restore` verifies `owner_gate` then writes the old state as-is with `Action::Restore` (`src/server/routes.rs:410`).
- Core search exact alias group matches `normalize_key(query) == record_aliases.alias_norm` (`src/store/search.rs:75`); the search route allows queries of 1..=1000 chars.
- Test harness: `TestServer::start_with_config`, `server.store()`, `server.api(..)`, `git_repo`, `wait_until`, `base_command` (env cleared, `HOME`/`XDG_*` at the temp root, `GIT_CONFIG_NOSYSTEM=1`); `tests/common/provider.rs` `FakeProvider`, `deepseek_config` (appends `extra` after a `[jobs]` table), `seed_session`, `extract_json`, `finding_json`, `quote_json`.
- `docs/json.md` is checked by `tests/cli_read.rs::documented_json_fields_appear_in_docs` (every `ck status/search/get/related --json` key must appear in backticks).

## Probe: git reads at the default branch as last fetched (git 2.43.0)
Scratch repos under the session scratchpad; a bare `remote.git` (`init --bare -b main`), a seed clone pushing `main`, then `git clone remote.git work`:
- `git clone` sets `refs/remotes/origin/HEAD` → `refs/remotes/origin/main`; `git rev-parse --verify --quiet 'refs/remotes/origin/HEAD^{commit}'` gives the SHA. A repo made with `init` + `remote add` + `fetch` has no `origin/HEAD` (the empty-clone case printed `Cannot determine remote HEAD`).
- After `git checkout -b feature`, a commit on `feature` and an uncommitted edit, `git grep -z -n -I -F --full-name --no-color -e 7878 -e redis -e dirty <sha> --` printed only `main`'s lines. Format: `<sha>:<path>\0<line>\0<text>\n` (a path containing `:` stays whole between the `<sha>:` prefix and the first NUL).
- `git cat-file -e <sha>:<path>` exits 0 for a present file and non-zero for a missing one; `git ls-tree -r --name-only -z <sha>` lists paths NUL-separated.
- `git remote set-url origin git@github.com:acme/api.git` after the clone keeps `origin/HEAD` and the remote-tracking refs; `repo::detect` then gives `github.com/acme/api`. Tests use this to give a local fixture repo a real-looking identity.
- `git show -s --format=%cI <sha>` gives the commit time with offset (`2026-12-08T03:53:55+07:00`), which `jiff::Timestamp` parses.

## Probe: partial clones (git 2.43.0)
- A bare repo with `uploadpack.allowFilter true`, then `git clone --filter=blob:none file://<bare> pc`. `git -C pc config --get-regexp '^(extensions\.partialclone|remote\..*\.promisor)$'` prints `remote.origin.promisor true`, so the regexp detects the clone.
- `GIT_NO_LAZY_FETCH` exists only from git 2.44, so on this machine a partial clone must be refused rather than read.

## Probe: commit time without `git show`
- `git cat-file commit <sha>` prints `committer t <t@t> 1796676842 +0700` for the fixture commit. The epoch field gives the commit time with no pretty-format, pager or signature verification involved.

## Update — markdown-export-import merged (main `63a829c`)
- `src/store/portable.rs:218` `reset_record_work`: `UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL, worker = NULL WHERE state = 'running'` (every job type), then rewrites `Progress` only for `state != 'done' AND step = 'judge'`.
- `src/store/portable.rs:10` `pub const RECORD_TABLES`; `every_table_is_classified` (`:1114`) keeps its kept tables in a local `kept` array (no `KEPT_TABLES` const).
- `src/store/portable.rs:106` `import_histories(&mut self, histories, replace: bool)`.
- `src/cli/mod.rs:124` `Command::Export { dir, --push, --config, --db }`.
- `src/store/schema.rs:1` `MIGRATIONS` still holds 3 entries; hybrid-search and web-view add theirs before this child.
- `src/repo.rs:91` `detect` spawns `git -C <dir> remote -v` with the inherited environment (no `GIT_*` removal); `normalize_remote` (`:48`) is `pub`.
- `src/collect/privacy.rs:45` URL password rule `([a-zA-Z][a-zA-Z0-9+.-]*://[^\s:/@]+:)[^\s@/]+@` → `${1}[redacted password]@` (the replacement holds a space).
