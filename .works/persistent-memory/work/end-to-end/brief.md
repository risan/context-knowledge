# End-to-end check

Status: ready
Type: chore
Route: quick-change — one scripted scenario over the finished children
Next: build
Scout: .works/persistent-memory/scout-context-knowledge.md

## Request
Integration check for Context Knowledge (`.works/persistent-memory/brief.md`), owned by the final roadmap row.

## Goal
Prove the children work together on one server, from a raw session to a restored export.

## Target
- `/home/risan/code/context-knowledge` — an automated scenario test over the `ck` binary.

## Acceptance criteria
- [ ] AC1 — One scenario with fixture sessions from all four harnesses: `ck setup` → scheduled `ck collect` → `ck worker` extraction (recorded provider responses) → `ck search` finds a paraphrased fact from each harness → a web correction and a `ck flag` produce new versions → a scheduled consolidation run → a scheduled export → `ck import` into a fresh server with networking disabled returns the same records and history.
- [ ] AC2 — The same scenario with the server stopped during collection loses nothing and duplicates nothing after restart.

## Constraints
- Build on main after consolidation merges (schedules, `ck consolidate`, scheduled export come from it).
- One new integration test file, `tests/end_to_end.rs`, plus small shared helpers in `tests/common/` only where an existing private helper must be shared (for example `no_network` from `tests/export_import.rs`). No product code changes; a product gap found on the way is a stop, not a fix.
- Tests never touch the real `~/.claude`, `~/.codex`, `~/.local/share/opencode`, `~/.omp` or `~/.config/ck`; no real provider or network calls; no model download (no e5); cargo `-j 2`, `--test-threads=2`; never shell out to `kill` with a negative pid.
- No fixed sleeps. Poll a specific run, job or slot identity every 100–200 ms with a 60-second deadline per asynchronous stage; fail at once on a failed job. Ephemeral ports; use the reported listening address. Whole test under 5 minutes.

## Test design (from the brief review)
D1 — Setup and scheduled collect. Use `CollectHome` and the existing four harness fixture writers, with fixture working directories beneath that home (not under `/tmp`, which scope excludes). Seed the four harness install directories before setup. Run `ck setup --server <url>` with the test device token on piped stdin, then close stdin. Set the common fixture start to the recorded setup timestamp plus one second (fixture time arithmetic, no sleep; OpenCode stores milliseconds and scope rejects sessions older than setup); appended turns use later, increasing timestamps. Write the client fake-provider configuration (D2) before the first setup; setup then adds credentials and keeps providers. Never replace the client configuration afterwards with provider-only text; URL refreshes keep the provider table. Assert the timer/service unit contents and the stubbed `systemctl` calls, then drive the service invocation with `CollectHome::run_unit(&[])`, without `--history`. This proves timer installation and service execution; it does not wait for a real systemd timer.

D2 — Worker and recorded responses. Keep server providers empty; configure only the client's `[providers.fake]` with `kind = "deepseek"`, the loopback `FakeProvider` URL and a dummy key, as in `client_worker_runs_api_jobs_with_its_own_key`. Server `[jobs] settle_minutes = 0`, `poll_secs = 1`. Run bounded, non-following `ck worker` invocations after each enqueue stage and assert the required jobs reach `done` with no failed jobs. Register separate fixture responses for extraction, judge, correction and consolidation prompt markers (`FakeProvider` uses the first matching rule and returns 500 when none matches). Extraction dispatches on a unique fixture marker per harness and quotes actual uploaded turns. Judge responses classify the intended distinct findings. Correction replacements match the requested lines. Consolidation responses resolve handles from the actual prompt (helpers in `tests/common/consolidation.rs`), never guessed record IDs. Register expansion/answer responses if any search input yields zero results.

D3 — Paraphrased search. Use `test_hash_config` with explicit concept groups covering four fixed fact/query pairs, one per harness. After extraction, call `wait_embedded`. For each pair run `ck search --json <query>` from the fixture repo and require exit 0, `fallback == false`, and the expected record ID at rank 1 with `match == "semantic"`. Query words are absent from the stored title, body and aliases. This checks the semantic-path integration, not real-model quality.

D4 — Corrections. Correct two distinct extracted records. Web path: `Web::login(OWNER_PASSWORD)`, GET `/records/<id>`, take `csrf`, `base_version` and `base_fingerprint`, POST `/records/<id>/corrections` with those fields, a repeated `line` field per selected body line, and the fixture note; require 303. Separately run `ck flag <other-id> --note <fixture-note>`. Run the worker; both correction jobs finish. Each record keeps its ID and session sources, gains exactly one version with the expected corrected body, and keeps its previous version readable. The `ck flag` correction must be `unverified` (flag jobs carry agent origin). The test states the web correction's expected status: `confirmed` requires an owner note stating the replacement content and a recorded response with `note_states_change = true` and an exact supporting `note_quote`; otherwise `unverified`.

D5 — Scheduled consolidation, then scheduled export. Start with `[consolidation] every = "off"` and `[export] every = "off"`. After both corrections finish, set `[consolidation] every = "2s"` in the temp server config and restart on the same database. Capture the newly scheduled run ID through `ck status --json` (trigger `schedule`), then set consolidation `off` and restart before running the worker (the queued run stays; a live 2-second schedule would keep enqueuing runs). Run the client worker and require that exact run to finish within 60 seconds, and inspect `ck consolidate report <run-id> --json`. Require one fixture change: archive one extra trivial extracted record, with its new version, reason and evidence. Then set consolidation `off`, set `[export] every = "2s"` with `dir` a temp Git clone and `push = true` (a local bare origin, as in `tests/schedules.rs::export_clone`), and restart. Require a new successful export slot and that the pushed tree holds the post-consolidation versions. After a successful scheduled export slot, restart with both schedules `off` and verify `ck status --json` reports both `off` before comparing or importing. Config changes take effect only on restart. Manual `ck consolidate`/`ck export` are not substitutes.

D6 — Offline import. Clone the pushed origin to a temp dir and restore with `unshare --user --map-root-user --net -- <ck-bin> import <export-dir> --db <fresh-db>`, using the isolated environment and timeout helper from `tests/export_import.rs::no_network` (share it through `tests/common/`). Require exit 0 within 60 seconds. Prove isolation: a `ck status` through the same wrapper against a live test server fails with exit 2 and "cannot reach". Missing `unshare` or user namespaces is a test failure with a clear message, never a silent pass. Then start a fresh server on the restored database (providers and schedules off) and compare through it.

D7 — Equality. After source changes stop, take the full source record ID set with `Store::record_ids` (archived records included). The restored ID set and total record and version counts match exactly. For every ID compare parsed `ck get --json` for the head and every earlier version, plus `ck related --json`, as in `tests/export_import.rs::views`: IDs, version and current-version numbers, content, aliases, scope, status, validity windows, sources and quotes, links, timestamps and change metadata. Keep array order where it carries meaning; compare relationship sets canonically. Exclude sessions, jobs, schedules, auth, usage and vectors. Both correction histories and the consolidation change must be part of the compared data.

D8 — AC2 outage. After an acknowledged first collection, append a fixed set of turns to all four sessions, stop the server, and run the collection service: it exits 2 naming that server and advances no checkpoint past acknowledged positions. Restart on the same database. `TestServer::restart` picks a new port and `run_unit` ignores `CK_SERVER`/`CK_TOKEN`, so refresh setup's saved URL with a piped-token `ck setup --server <new-url>` (setup time and collect state kept), then rerun the service. Require exactly the four sessions, each with its complete ordered turns and contiguous sequence numbers, fully extracted turn counts, the expected findings and their evidence. Then rerun collection and the worker unchanged: zero new uploaded turns, no new records, versions or duplicate evidence (collection-run and status entries do not count). AC2 may run as its own test or as a stage of the AC1 scenario before D4.

## Changes after build
- check: D8 recovery is compared against the record, version and session-source baseline taken before the outage (the appended turns hold no finding); stored turns compare by exact author and text; evidence quotes compare by exact fixture text.
- check: D4 asserts the session sources of both corrected records are unchanged by the correction, and the flagged record's `current_version` is 2.
- check: D5 takes the run id from the first status that shows one and asserts the report's run id and `trigger == "schedule"` instead of the transient `queued run` message (a later slot overwrites it with `skipped: run N is still pending`).
- check: D8 no longer asserts the restarted server's URL differs (the OS may reuse the released port); the setup URL refresh is unconditional.
- check: `item_handles` moved from `tests/common/consolidation.rs` into `tests/end_to_end.rs` (one caller; the brief allows shared helpers only for existing private ones).
- check: `no_network` panics "network isolation is unavailable" only when exit 1 comes with stderr starting `unshare:`, so a `ck` exit 1 (no results, unknown record) passes through.
- check: `drain_jobs` checks the 60 s stage deadline before launching each worker run and again before accepting a settled state, so a late worker run cannot pass a stage that overran.
- check: `CollectHome::git` runs fixture Git through `base_command` with a 20 s timeout, so host Git config cannot reach fixture commits (final Codex diff review).
