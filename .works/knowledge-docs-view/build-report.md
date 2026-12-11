# Knowledge docs view — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/knowledge-docs-view in /home/risan/code/context-knowledge/.claude/worktrees/knowledge-docs-view — base main @ d5086f921ae6c239efba11c93b26ed9bbb5368d9
Builder: implementer (Claude Sonnet)
Tests: `cargo test -j 2 -- --test-threads=2` → `test result: ok. 1062 passed; 0 failed; 4 ignored; 0 measured; 0 filtered out; finished in 28.28s` (lib; the same run with `--no-fail-fast` over every test binary: 1462 passed, 0 failed, 8 ignored). `cargo clippy --all-targets -j 2 -- -D warnings` clean, `cargo fmt --check` clean.

## Steps
- S1 — 0f3f646 — safe Markdown rendering with `pulldown-cmark` 0.13.6 (`html` only): `Cargo.toml`, `Cargo.lock`, `src/web/markdown.rs`, `src/web/mod.rs` (`pub mod markdown`); 4 unit tests.
- S2 — c324341 — `DocsStatuses`, `DocRecord`, `docs_scopes`, `docs_records`, `scope_has_records`: `src/store/web.rs`; 5 unit tests.
- S3 — 5f38390 — `VectorIndex::vector`, `Semantic::vectors_for`: `src/embedding/index.rs`, `src/embedding/mod.rs`; 2 unit tests.
- S4 — fde8ad9 — clustering, labels, fingerprint, `TopicCache`, `AppState.topics`: `src/web/topics.rs`, `src/web/mod.rs` (`pub mod topics`), `src/server/mod.rs`; 12 unit tests.
- S5 — 28fcf0d — docs pages and routes: `src/web/docs.rs`, `src/web/mod.rs` (`pub mod docs`, two routes), `src/web/view.rs` (`Section::Docs`, views, CSS), `tests/web.rs` (6 new tests, 4 extended or updated); 1 unit test in `docs.rs`.
- S6 — 2180dbe — `seed_docs_demo` (ignored) in `tests/web_demo.rs`; `seed_web_demo` now shares `fresh_demo_dir`, `open_demo_store` and `finish_demo` with it.
- S7 — 6c1d100 — `tests/docs_timing.rs` (ignored), numbers below.
- S8 — 039a3a7 — README "Web view": one paragraph on Docs.
- S9 — cbae196 (signed) — docs reads on their own read-only connection (R8, AC11, D13): `src/store/reader.rs` (new: `DocsReader`, `Store::read_in_snapshot`; 4 unit tests), `src/store/web.rs` and `src/store/owner.rs` (docs queries, `owner_digest`, `web_session_valid`, `owner_password_hash` as free functions over `&Connection`; the `Store` methods delegate), `src/server/mod.rs` (`AppState.docs_reader`, opened in `run`, `None` in `test_state`; `run_docs_read` next to `run_store`), `src/web/auth.rs` (`check_session(lane)`, `require_docs_session`), `src/web/mod.rs` (the `docs` router), `src/web/docs.rs` (handlers read through `run_docs_read`; unit test `docs_pages_answer_while_the_store_lock_is_held`), `tests/docs_timing.rs` (reads through `DocsReader`). The router test was run red first (both docs URLs timed out on the held lock with the reader in place but the session still on the store lane), then green after `require_docs_session`.

Commits were made by the orchestrating session after the builder's signing hang: the owner supplied the SSH key passphrase through a private card; it was loaded into a temporary ssh-agent, and the file was deleted. All 8 commits are signed.
## S7 — measurement (AC6, AC10)
Copy of the owner's DB made with `sqlite3 <live> ".backup <copy>"` (1.08 GB; model `multilingual-e5-small@761b726`, 384 dims, 54 scopes). The live DB was never opened; the copy is deleted. Release build, `cargo test --release -j 2 --test docs_timing -- --ignored --nocapture`. Times are `docs_records` + `vectors_for` + `scope_html` (fingerprint, cache, clustering on a miss, every Markdown body, the page).

Run 2 (the copy already in the OS page cache):

| Scope | Step | Total | Page (`scope_html`) |
|---|---|---|---|
| global (6,066 shown, 6,066 vectors, 45 topics, HTML 4,541,628 bytes) | cold | 326.5 ms | 295.4 ms |
| | repeat | 47.3 ms | 19.1 ms |
| | first after an edit (`write_version`, old vector kept) | 348.7 ms | 324.4 ms |
| | first after a new vector (`Semantic::apply`) | 325.3 ms | 294.0 ms |
| | repeat after it | 44.6 ms | 18.6 ms |
| github.com/risan/context-knowledge (1,047 shown, 19 topics, HTML 788,578 bytes) | cold | 21.4 ms | 17.6 ms |
| | repeat | 6.4 ms | 2.7 ms |
| | first after an edit | 20.6 ms | 17.5 ms |
| | first after a new vector | 19.1 ms | 16.0 ms |
| | repeat after it | 7.4 ms | 3.2 ms |

Run 1 (right after the copy was written, file not in the OS page cache): the same except `global` cold, which took 2,332 ms in total: 2,038 ms was `docs_records` reading the 1 GB file from disk (`vectors_for` 8 ms, page 286 ms). The same step read 261 ms for the repository. Every step after the first was under 350 ms in run 1 too. This is disk I/O on a cold database file, not clustering or rendering, so I did not apply the Risks fallback (iteration cap 15, topic cap 40); the clustering is inside the 286-295 ms page time. HTML sizes: global 4.5 MB, largest repository 0.79 MB.

### S7 rerun after S9 (docs reads through `DocsReader`, fresh `.backup` copy, 1.10 GB, 6,118 global and 1,059 repository records shown; the copy is deleted)
The earlier table above timed reads on the shared `Store` connection and a smaller copy; this one reads through `DocsReader` (the connection the server's docs pages use). Release build, `docs_timing --ignored`, two runs. Run A is the first run on the fresh copy (file not in the OS page cache); run B is a repeat.

| Scope | Step | Run A total | Run B total | Run B page (`scope_html`) |
|---|---|---|---|---|
| global (6,118 shown, 45 topics, HTML 4,588,518 bytes) | cold | 929.2 ms (`docs_records` 640.6 ms) | 325.0 ms | 291.5 ms |
| | repeat | 42.5 ms | 46.7 ms | 20.9 ms |
| | first after an edit | 299.2 ms | 304.8 ms | 280.5 ms |
| | first after a new vector | 295.8 ms | 317.1 ms | 292.5 ms |
| | repeat after it | 43.8 ms | 62.4 ms | 24.2 ms |
| github.com/risan/context-knowledge (1,059 shown, 19 topics, HTML 797,743 bytes) | cold | 101.6 ms | 29.6 ms | 25.7 ms |
| | repeat | 6.5 ms | 6.8 ms | 3.1 ms |
| | first after an edit | 27.0 ms | 27.4 ms | 23.4 ms |
| | first after a new vector | 22.2 ms | 22.6 ms | 18.8 ms |
| | repeat after it | 6.5 ms | 6.8 ms | 3.1 ms |

Every step is under 1 s, as in the earlier run. Run A's `global` cold load is the one close to the limit (929 ms): 640 ms of it is `docs_records` reading the file from disk on its first use, as in the earlier run 1 (2.0 s on the live file). That read now happens on the docs reader, so it no longer holds the shared store lock (R8); AC6's repeat and first-after-change loads are 43-305 ms. The topic counts (45 and 19) match the earlier run; the labels above are from the earlier, slightly smaller copy and were not relisted.

### Topic labels, global (45 topics; label (records))
frogslayer, prod, jbamember (230); samsung, company, oem (220); omp, default, tool (218); sql, server, export (215); timeout, kill, process (208); jbw, jbwmaint, book (206); docker, tests, secrets (204); skus, sku, old (182); florida, level, levels (176); cloudflare, access, profile (171); box, lab, base (170); rig, railway, local (168); browser, playwright, pages (163); go-live, bundle, release (163); laravel, octane, php (161); tokens, token, auth (155); grant, registration, lgdfs (153); font, awesome, phone (151); price, row, null (150); canonical, flip, portal (138); jbwarranties, com, zone (136); claims, labor, plumbing (134); claude, skills, code (133); dealer, dealers, website (131); wsl, windows, port (131); http, test, upgrade (130); rust, mib, cap (130); rollback, switch, evidence (119); prefix, jbf, jbu (113); rehearsal, box, local (110); stage, expected-diffs, diff (108); meus, tier, pricelevel (107); git, worktree, worktrees (105); granite, bundle, operation (101); homepage, template, draft (99); paysimple, payment, gateway (92); meus, elite, agreement (83); purchase, locks, lock (80); jb360, invoice, jb-public-api (74); codex, reviews, review (73); sasi, page, bullets (72); marker, charge, reserved (59); hero, photo, jpg (54); stage, playwright, suite (53); scripted, restore, recovery (37).

### Topic labels, largest repository `github.com/risan/context-knowledge` (19 topics)
tool, kill, mib (107); record, version, confirmed (103); consolidation, run, schedule (102); git, repo, include (85); job, jobs, failure (81); export, setup, file (73); search, repo, record (66); extraction, turn, session (60); bench, server, binary (56); judge, finding, self-copy (52); worker, serve, server (49); eval, questions, paraphrased (41); codex, opencode, handoff (40); provider, http, deepseek (36); web, restyle, page (33); claude, cli, install (24); owner, password, interactive (20); cost, extraction, real (15); accents, bert, non-letters (4).

Owner to judge: the labels read as subjects for most topics; singular and plural forms of one word (`sku`/`skus`, `token`/`tokens`, `job`/`jobs`) both appear, and a 4-record topic exists. Label tuning is a follow-up, not a merge gate (plan Risks).

## S6 — demo seed and screenshots (AC8)
No browser tool here, so no screenshots: they are taken at ship time. Demo seeded with `CK_WEB_DEMO_DIR=/tmp/ckdemoJFxl cargo test -j 2 --test web_demo -- --ignored seed_docs_demo` (test-hash config, 45 records in `github.com/acme/api` in three concept groups, plus 2 global, 2 `github.com/acme/web-frontend-monorepo` and 1 `github.com/zed/tool`). Serve it with `/tmp/ckdemoJFxl/serve.sh <ck binary> <port not 7878>`, password in its README.txt. URLs it prints:
- `/docs`, `/docs?with=outdated`
- `/docs/global`
- `/docs/github.com/acme/api`, `/docs/github.com/acme/api?with=archived`
- `/docs/github.com/acme/web-frontend-monorepo`
- `/docs/github.com/zed/tool`

## Deviations
- S9 — the S9 router test was run red first, but the unit tests for the store free functions (`reader_*`) pass on arrival: they are new code, so a missing function is a compile error, not a criterion failure. I added one test beyond the plan, `an_in_memory_store_reads_through_its_own_snapshot`, for the `None` fallback of `run_docs_read`.
- S9 — `serve` still opens `Store` first; `DocsReader::open` is in `run` and fails `ck serve` with "cannot open the docs reader on <path>: ..." (the plan names "cannot open the docs reader …").
- Commits by the caller — the builder's `git commit` waited for an SSH passphrase; the orchestrating session committed S1–S8 signed (see Steps).
- Test-first for compiled units — S2 to S5 tests and code were written in one edit, so I did not run a red state for them (a missing function is a compile error, not a criterion failure). Behavior tests that can fail on their own (S1 markdown, S5 docs pages) were written with the code and pass.
- `tests/web.rs` existing test `content_pages_mark_their_section_in_the_top_bar` — its two exact `<nav>` strings now include the new `Docs` link, a direct consequence of R1; no behavior of the records or consolidation pages changed.
- `src/web/topics.rs` — `SMALL_SCOPE` is `pub` (the view and kind-grouping reuse the same 30); `Topic.label` is empty for a small scope.
- The topic labels of the integration test include filler words (`aa00x`) because the seeded titles are unique; the assertion only needs a subject word in the label.
- Two transient failures in full runs, both passing on rerun with no change: `post_from_another_origin_is_refused` (tests/web.rs) and `descendant_holding_stdin_is_stopped_after_the_answer` (tests/providers.rs, process-group timing) while the machine was loaded.
- S7 first-run cold-file read of 2.0 s (above) is reported, not fixed: AC6 asks for a repeat load and the first load after a record change, both far under 1 s.
