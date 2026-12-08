# Web view and line corrections — check

Status: fixed
Diff: main...d4cc706 (main @ 9006203; rebased from feat/hybrid-search @ ea4c84a, previous check at feat/hybrid-search...e28925e)
Contract: brief.md 502a75c27611a9bd4be7262341f76c8451dc5a04, plan.md 0d3c36260538b07dff9523713381c22e7194a680
Suite: `timeout 50m systemd-run --user --scope --unit=ck-check-web-r3 -p MemoryMax=6G -p MemorySwapMax=0 env CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → `test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s` (exit 0; 954 passed, 0 failed, 3 ignored (the real-model tests, which need CK_TEST_MODEL_DIR) over all targets, on d4cc706; run 1 on 1e9be92: 949 passed; run 2 on d30c31e: 953 passed)
Run: debug `ck` built by the suite from 1e9be92 (the four later commits change tests, the restore guard, passage helpers and page parsing only). Temp HOME/XDG dirs and a temp db; owner password typed through a pty (python `pty.fork` on `ck owner set-password`); `ck device add`; `ck serve --listen 127.0.0.1:<free port>`; two records added with `ck add`. curl with a cookie jar → GET /records with no session gave 303 /login; GET /login gave 200; a wrong password gave 403 and no Set-Cookie; the owner password gave 303 /records with `ck_session=…; Path=/; HttpOnly; SameSite=Strict; Max-Age=43200`; the list page gave 200 with both records and the D6 CSP and `no-store` headers. The search `?q=deploys` gave 200 with both hits labelled `keyword`, in the API's order (`fallback: true`, reason "embedding model multilingual-e5-small is not installed"). The record page gave 200 with sources, links-out, links-in, corrections and history, and 3 line checkboxes. The edit form, posted with the body changed, gave 303 `notice=edited`; the API then showed v2 `confirmed`, `updated_by {device: "@web", action: "edit"}`, sources client + owner. The same POST without csrf gave 403. The diff v1→v2 showed `<del>…Fridays.</del>` and `<ins>…Mondays.</ins>`. Marking lines 2–3 with a note gave 303 `notice=queued`, and `ck status` showed `pending 1 correction record <id> correct`. `/api/v1/status` with only the cookie gave 401. Logout gave 303 /login, and the old cookie then gave 303 /login. Second run: the real multilingual-e5-small installed with `ck model install --from` the local files, and serve restarted. `ck status` showed `ready; 2 indexed`, and the web search "when do we ship to prod" listed both records labelled `semantic`, in the same order as `GET /api/v1/search?…&semantic=true` (`fallback: false`). Both servers were stopped with SIGTERM to a positive pid; none is left running, and the temp dirs are deleted.
Verify: 3 rounds, Claude Opus + Codex sol (high); r1 full pass over `git diff main...HEAD` (file-list mode), r2 re-verify, r3 granted round — "Verdict: Both remaining findings are resolved; this scoped re-verification passes."

## Fixed
This re-check (after the rebase onto main @ 9006203):
- 01a07a0 — `Store::owner_change` refused to restore an old version whose state equals the head (`old.state == head.state`). After `ck restore 1` (v3 = v1's state), the web restore of v1 answered 400 "version 1 is the current version". It now refuses only `version == head.version`, as `routes::restore` does. Test `web_restore_of_an_old_version_equal_to_the_head_is_written`. Codex r1 Major.
- cdf2866 — main's prepared-passage helpers `Store::job_passages` and `Store::submit_passages` (called by `run_prepared` before every submit) parsed correction progress as extraction `Progress`. It worked only because `Progress` is `#[serde(default)]`. Both now return no passages for a non-extraction job. Integration test `correction_applies_while_the_embedding_model_is_ready` runs a flagged correction through the built-in worker with a ready test embedder, so its claim and submit pass the strict passage guard. Codex r1 Minor.
- 423d114 — `GET /records?page=<huge>` overflowed `(page - 1) * 50`: a panic in a debug build, a wrap to page 1 in release. `page_offset` now uses checked arithmetic and an `i64` bound, and returns 400. Test `list_page_beyond_any_offset_is_refused`. Codex r1 Minor.
- d30c31e — D8 is now pinned with a ready model. `search_with_a_ready_model_ranks_and_labels_like_ck_search` (test embedder) asserts the web rows equal the API's `semantic=true` hits in order and match label, with at least one `semantic`. The old test compared only a prefix and ran in keyword fallback. Codex r1 Minor (test part).
- d4cc706 — r2's two test gaps: `correction_jobs_have_no_passages_to_prepare` gives a claimed correction a progress that extraction cannot parse, so each guard is load-bearing. The page test adds `184467440737095518`, which fits `usize` but whose offset exceeds `i64::MAX`.

From the previous check (on feat/hybrid-search; SHAs after the rebase):
- 756819d (was 8a363b0) — `job_tick` limited the whole automatic retry to extraction jobs (the build report's S4 audit), so a correction failed through the backoff path (provider error, invalid answer, capacity) stayed failed while `ck status` and docs/json.md promised `retry at <time>`. Now every job type is requeued when `retry_at` passes; only the `rejudges` progress reset is scoped to extraction. Conflicts keep `retry_at` NULL (D12). Test `failed_correction_retries_after_its_backoff` (fails on the old tick).
- 33340b2 (was 1371fb2) — plan tests the build skipped: S1 `previous_schema_upgrades_with_web_tables`, S9 `retry_of_another_records_job_is_404`.
- f4b646f (was 151e5b7) — the diff view compared aliases as comma-joined text, hiding `["a","b"]` → `["a, b"]`; now a JSON list, with a test.
- cb4c751 (was 2637124) — the search form never sent `scope`, which forced `all_repos`; it now carries the chosen repository as a hidden field, asserted in `records_list_filters_by_repo_kind_and_status`.
- 1e9be92 (was e28925e) — a retried and applied correction still showed its old error; the error now shows only while the job is failed, asserted in `failed_correction_leaves_the_record_and_offers_retry`.

Each fix has a line in plan.md `## Changes after build`.

## Pushed back
- Codex r1 finding 2, code part: "the web search page must render `fallback`/`fallback_reason`". No contract or plan item requires it. C8 lists the row columns (link, status, scope, title, snippet, match) and no fallback line. hybrid-search R3 requires only that `--json` says so. `ck search`'s human output prints no fallback reason either (`src/cli/` has no `fallback`), so the web page matches `ck search`. — conceded by Codex in r2. Kept as an optional addition under Open.

## Open
- Minor — the web search page does not say when search fell back to keywords, or why (model missing, loading or failed). `ck search` text output does not either; `ck status` and `--json` do. Adding a one-line notice would be a product addition beyond C8 — escalation for the owner.
- Pending by design (S10): the owner's manual browser check over Tailscale.

## Verdict
- Rebase fit, checked against `git diff ea4c84a 9006203 -- src`:
  - The web search still calls `routes::search` (D8). That handler is now `search_response`, with the query embedding outside the store lock and `search_hybrid_with`. The web passes `semantic: true` like `ck search` and renders `MatchKind::Semantic`. Ranking and labels match the API with and without a model (tests and both runs).
  - Web handlers do only store reads and writes under `run_store`, with no model work. Their writes reach the vector index through the `embed_queue` triggers.
  - Correction claims and submits run inside main's `run_prepared` strict guard. They never look up passages, and their passage lists are now empty by job type.
  - `StoreError::Preparing` and `NotPrepared` map through `ApiError` into `WebError`.
  - `claim_attempt` still takes corrections before main's extraction claims.
  - `job_tick`, `retry_job` and `submit_step` keep their correction branches after main's `in_job` error mapping.
  - MIGRATION_5 follows main's unchanged four migrations.
  - Nothing in web-view used the removed static model or the old fusion.
- Delivered as in the previous check: R1–R7 and AC1–AC6.
  - Auth: owner-password login through `OwnerGate`, hashed session tokens, 12 h expiry, revocation on password change and logout, `HttpOnly` and `SameSite=Strict`, no `Secure` per D3.
  - CSRF and Origin are checked once, in `require_session`. The API's `require_device` is unchanged, and the cookie does not open it.
  - maud escaping, with `PreEscaped` only for `STYLE`.
  - Corrections apply through `write_version_tx` in the submit transaction, after the version and fingerprint check.
- Deviations in build-report.md are justified. Its line "A failed correction with `retry_at` set stays failed until a manual retry" is superseded by 756819d.
- Test note (not fixed, no regression risk): the AC1 table posts no form fields besides `csrf`. It still fails if the session check is skipped, because it asserts 401 with "log in first".
