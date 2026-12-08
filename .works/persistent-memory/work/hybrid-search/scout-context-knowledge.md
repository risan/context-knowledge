# Scout: hybrid-search in `context-knowledge`

Written 2026-12-08 by the plan drafter. Code facts are from `main` @ `15e7553` unless marked otherwise. Extraction-worker facts are from `feat/extraction-worker` @ `889ff1d` (S1–S5 committed; its worktree is `.claude/worktrees/extraction-worker/`) and its final plan (`.claude/worktrees/extraction-worker/.works/persistent-memory/work/extraction-worker/plan.md`, Status ready). Markdown-export-import facts are from its final plan (`.works/persistent-memory/work/markdown-export-import/plan.md`, Status ready). Probe scripts and model files were kept in a session scratch directory only; every number they produced is recorded here.

## 1. Code facts (main @ 15e7553)

### Search (`src/store/search.rs`)
- `pub struct SearchParams { query, repo: Option<String>, all_repos, history, limit }`.
- Consts: `REPO_BOOST = 1.5`, `SNIPPET_CHARS = 160`, `FILTER = "(r.scope = 'global' OR r.scope = ?2 OR ?3) AND (?4 OR r.status <> 'archived')"`, `SCOPE_RANK = "CASE WHEN r.scope = ?2 THEN 0 WHEN r.scope = 'global' THEN 1 ELSE 2 END"`. Private: `RowTuple`, `enum ExactGroup { Id, Title, Alias }`, `fn row_tuple`, `fn build_hit`, `fn clean_snippet`, `fn search_terms` (extraction-worker makes it `pub(crate)`).
- `impl Store { pub fn search(&self, params: &SearchParams) -> Result<Vec<SearchHit>, StoreError> }`: exact ID (`ids::is_valid_id` of the lowercased query), then exact title (`title_norm = normalize_key(query)`), then exact alias (`record_aliases.alias_norm`), each `ORDER BY SCOPE_RANK, updated_at DESC`; then `keyword_group` with the AND expression (`terms.join(" ")`, row limit = limit), then, when fewer than `limit` and `terms.len() >= 2`, the OR expression (row limit = 2 × limit). Keyword order: `bm25(records_fts, 10.0, 8.0, 1.0) * (CASE WHEN r.scope = ?2 THEN REPO_BOOST ELSE 1.0 END), SCOPE_RANK, r.updated_at DESC`.
- `exact_group` selects `fts.body` (body start) as the snippet; `keyword_group` selects `snippet(records_fts, 2, '', '', '…', 16)` in the same query as `ORDER BY bm25 … LIMIT`.
- `search_terms`: split on non-alphanumeric chars, at most 16 terms, each lowercased and double-quoted. Stop words are not removed.
- Unit tests in the same file pin the core ranking: `exact_id_ranks_first`, `exact_alias_ranks_first`, `exact_title_ranks_before_keyword_matches`, `equally_relevant_repo_record_ranks_first`, `other_repo_records_need_all_repos`, `records_outside_a_repo_search_global_only`, `archived_needs_history`, `global_all_terms_match_outranks_repo_one_term_match`, `repo_boost_lifts_a_slightly_weaker_repo_record`, `strong_global_match_outranks_weak_repo_match`, `all_terms_rank_before_any_term`, `query_syntax_is_inert`, `limit_caps_results`, `snippet_is_one_line`, `stemming_and_diacritics_match`.

### Store (`src/store/mod.rs`, `schema.rs`, `records.rs`)
- `pub struct Store { conn: Connection }`; `Store::open(path)` and `Store::open_in_memory()` (lines 116, 123) run migrations. `configure`: busy timeout 2 s, WAL, `foreign_keys = ON`, transaction behavior `Immediate`. No `synchronous` or cache pragma.
- `schema::MIGRATIONS = &[MIGRATION_1, MIGRATION_2]` (extraction-worker appends `MIGRATION_3`). Tables are `STRICT`. `records (seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, version, kind, title, title_norm, scope, status CHECK (...5 statuses...), valid_from, valid_until, created_at, updated_at)`. `records_fts` is FTS5 `(title, aliases, body)`, tokenizer `porter unicode61 remove_diacritics 2`, rowid = `records.seq`; `insert_fts` stores `aliases.join("\n")`.
- Record content limits (`model.rs` `normalize`): title ≤ 300 chars, body ≤ 100 000 bytes, ≤ 50 aliases of ≤ 200 chars.
- Records are never deleted by core-server code (archive is a status). Every version write updates the `records` head row.

### API, server, client, CLI
- `src/api.rs`: `MatchKind { Id, Title, Alias, Keyword }` (snake_case serde, line 88); `SearchHit { id, version, status, scope, kind, title, snippet, #[serde(rename = "match")] match_kind, valid_from, valid_until }`; `SearchQuery { q, repo, #[serde(default)] all_repos, #[serde(default)] history, limit }`; `SearchResponse { query, repo, all_repos, history, results }`; `StatusResponse { server_version, device, records, #[serde(default)] collection }`; `RelatedItem { direction, type, id, title, status, scope, valid_from, valid_until }`.
- `src/server/mod.rs`: `#[derive(Clone)] AppState { store: Arc<Mutex<Store>>, owner_gate }` (line 20; constructed only in `run`, line 206); `run_store` locks with `unwrap_or_else(PoisonError::into_inner)` inside `spawn_blocking` and maps a `JoinError` to 500 `store_error`; `router()` lists routes from line 160 then `.layer(require_device)`; `serve()` builds a 2-worker tokio runtime; `run()` binds listeners, prints `listening on http://<addr>`, and shuts down gracefully on SIGINT/SIGTERM.
- `src/server/routes.rs`: `status` (line 22) runs three `run_store` calls; `search` (line 151) has extractors `State`, `Query<SearchQuery>` only (no `Device`), validates `q` (1–1000 chars after trim), canonicalizes `repo`, `limit` 1..=50 (default 5), calls `store.search`; `get_record` (line 315) takes `Query<VersionQuery { version }>`; `related` (line 335).
- `src/client.rs`: `Client::search` (line 59) sends `q`, `repo`, `all_repos`, `history`, `limit`; `get_record(id, version)` (line 77) is also used internally by `ck edit` (`src/cli/edit.rs:157`) and by `confirm`/`restore`/`link` (`src/cli/write_commands.rs:96, 126, 149, 157`). Only `src/cli/read_commands.rs:124` (`ck get`) is a retrieval. `related` is called only by `ck related` (`read_commands.rs:142`); `search` only by `ck search` (`read_commands.rs:98`).
- `src/cli/read_commands.rs`: `search` builds `SearchQuery` with a struct literal (line ~91), prints `output::search_line` per hit (text) or the response plus `repo_note` (`--json`), exits 1 on no result. `status` builds its `--json` by hand with `json!` (keys `server`, `reachable`, `server_version`, `client_version`, `device`, `records`, `collection`).
- `src/cli/output.rs`: `search_line` = `id [status …] scope title — snippet` (no match kind); `status_text`; `collection_text`.
- `src/config.rs`: `ServerConfig { listen, db }`; private `FileConfig { listen, db }` (no `deny_unknown_fields`); `load_server_config(ServerConfigInput)`; `resolve_db_path`; `server_config_path` (`$XDG_CONFIG_HOME/ck/server.toml`, else `~/.config/ck/server.toml`); `default_db_path` (`$XDG_DATA_HOME/ck/ck.db`, else `~/.local/share/ck/ck.db`).
- `docs/json.md` line 86: "`match` — `id`, `title`, `alias` or `keyword`." Line 5: "Later versions of `ck` only add fields".

### Tests that pin shapes
- `tests/cli_read.rs`: `search_json_has_documented_shape` (line 260) asserts the exact sorted top-level key list `all_repos, history, query, repo, repo_note, results` and the exact hit key set; `status_text_and_json` (line 609); `documented_json_fields_appear_in_docs` (line 717) requires every key of `status`, `search`, `get`, `related` `--json` to appear in `docs/json.md` as `` `key` ``. CLI ranking tests: `search_exact_id_and_alias_rank_first` (148), `search_ranks_by_relevance_with_repo_boost` (190), `search_with_no_hit_exits_1` (333), `archived_record_needs_history` (343).
- `tests/common/mod.rs`: `base_command` uses `env_clear()` plus `HOME`, `XDG_CONFIG_HOME = <root>/config`, `XDG_DATA_HOME = <root>/data`, `TMPDIR`; so a test server never sees a model installed in the developer's data directory. `TestServer::start()`, `stop()`, `restart()`, `store()`, `ck(cwd, args)`, `api(...)`; private `spawn_server(root, db)` passes `--db` and `--listen 127.0.0.1:0` and reads the `listening on` line; `seed_record`; `kill_group` (libc `killpg`, group ≤ 1 refused).

## 2. Interfaces from merged-before children

### extraction-worker (final plan; branch @ 889ff1d)
- `MIGRATION_3`: `jobs`, `session_summaries` (plan C3).
- `src/store/similar.rs` (committed in S2): `CandidateQuery { title, aliases, body }`, `CandidateQuery::of(&RecordContent)`; `pub fn candidates(conn: &Connection, scope: &str, query: &CandidateQuery, limit: usize) -> Result<Vec<StoredRecord>, StoreError>` — exact title/alias keys first (`ORDER BY updated_at DESC`), then FTS5 `OR` of `search_terms(title aliases body)` with `LIMIT 16` ordered by bm25, status in `unverified, confirmed, conflict`, scope exact, `ids.truncate(limit)` then `load_ids`. Plan C6: "`hybrid-search` replaces this function (its R4)". `fill_job_findings` (temp FTS5 table `temp.job_findings`), `job_candidates(conn, findings, index, limit) -> Vec<usize>` (earlier findings: equal keys first, then the same OR query on the temp table).
- `src/store/jobs.rs` call graph @ 889ff1d: `candidate_records(conn, findings, scope)` (line 245) is the only caller of `candidates`; it is called from `build_judge_items` (386), `decide` (575), `final_check` (626), `submit_judge` (1551). `job_candidates` is called at lines 412 and 584. `decide`/`final_check`/`build_judge_items` are called from `claim_attempt` (925–992) and `submit_extract` (1528–1529); `claim_attempt` from `Store::claim_step` (1218); `submit_extract`/`submit_judge` from `Store::submit_step` (1256–1266). `CANDIDATE_LIMIT = 5`, `MAX_REJUDGES = 3`.
- D4: decisions keep their store candidate set as `(id, version)` pairs; Final check recomputes every set and re-judges a changed one; more than 3 re-judges fail the job, which auto-retries with backoff.
- Job API: `POST /api/v1/jobs/claim|{id}/result|{id}/fail|{id}/retry`; `Client::claim_step(&ClaimRequest)`, `submit_step(job, &StepResult)`, `fail_step`, `retry_job`; `ProviderOffer { name, max_input_chars }` with `max_input_chars` in 32 000..=1 000 000; `ClaimedStep { job, lease, job_type, step, provider, timeout_secs, system, prompt }`; `StepResult { lease, output }`.
- `StatusResponse` gains `#[serde(default)] jobs: JobsStatus` (`counts { pending, running, failed, done }`, `running: Vec<JobView>`).
- `ServerConfig` gains `jobs: JobSettings { routes, settle_minutes, poll_secs, step_timeout_secs }` and `providers`; `FileConfig` keeps raw `providers`/`jobs` `toml::Table`s so `ck device add` does not validate them (plan C8). The server runs `job_tick` every `poll_secs` in a tokio task and starts the built-in worker only when providers are configured.
- An extract answer `{"summary": "...", "findings": []}` is valid (plan C5 `parse_extract`; "`findings: []` is a valid answer").
- Test harness (plan C11): `TestServer::start_with_config(server_toml)` (writes `<temp>/config/ck/server.toml`, kept by `restart`), `wait_until(secs, what, check)`, `tests/common/provider.rs` with `FakeProvider` (`on`, `on_with`, `requests`), `seed_session`, `extract_json`, `judge_json`, `deepseek_config(fake, extra)` (sets `[jobs] settle_minutes = 0`, `poll_secs = 1`). `EXTRACT_MARKER`/`JUDGE_MARKER` are the first lines of the system prompts. Judge answer: `{"decisions": [{"finding": 0, "relation": "same", "record": "R1"}]}`; judge user message lists each finding's candidates with handles `R1..` (records) and `F<j>`.
- Suite command (plan Tests): `timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'`.
- Dependencies after it: `ureq` with `["json", "rustls"]`, `libc` in `[dependencies]`. `sha2 0.11.3` and `regex` are already dependencies on main.

### markdown-export-import (final plan)
- No migration, no route. `src/store/portable.rs`: `pub const RECORD_TABLES: &[&str] = &["links", "record_aliases", "records_fts", "record_versions", "records"]`. D11: per-record derived data ("aliases, links, FTS, usage counts or vectors") goes in `RECORD_TABLES`; inputs and operational state are kept; "a kept table with an FK to `records` stays kept: the deferred FK check then refuses a replace that would orphan its rows". Its S2 test `every_table_is_classified` fails on any table that is in neither `RECORD_TABLES` nor its test-local `KEPT_TABLES`. Its Approach: "`hybrid-search` (#5) must classify its vector table in `store::portable::RECORD_TABLES` … and rebuild vectors after an import (R6)".
- `Store::import_histories(histories, replace)`: one IMMEDIATE transaction with `defer_foreign_keys = ON`; with `replace`, `DELETE FROM <t>` for each `RECORD_TABLES` entry in order, then inserts heads with explicit IDs and timestamps, versions, derived rows and FTS; then `reset_record_work` (re-runs extraction-worker's Decide inside the transaction). `RecordHistory { id, created_at, versions: Vec<StoredRecord> }`; refuses a non-empty store without `replace`.

### web-view (parallel plan, needs-review)
- D8: the web search "calls the handler that serves `GET /api/v1/search` (on `15e7553`: `server::routes::search`) with an `api::SearchQuery`", built as a struct literal `SearchQuery { q, repo, all_repos, history, limit: Some(50) }`; its test `search_ranks_like_ck_search` compares with `GET /api/v1/search`. It expects hybrid-search may change that handler's extractors or count usage in it (its Open items).

## 3. Model research

### Crates checked with `cargo info` (2026-12-08)
ort 2.0.0-rc.15 (downloads ONNX Runtime binaries by default), fastembed 7.8.0 (ort + onig), tract-onnx 0.23.11, candle 0.11.1, tokenizers 1.0.0-rc.5, model2vec-rs 0.6.0 (onig, hf-hub), safetensors 0.8.0, hf-hub 1.0.0, sqlite-vec 0.1.10-alpha.4, half 2.7.1, unicode-normalization 0.1.26 (MIT/Apache-2.0 + Unicode-3.0), unicode_categories 0.1.1 (MIT/Apache-2.0). HF `tokenizers` itself depends on `unicode_categories@0.1` and `unicode-normalization-alignments@0.1` (`cargo info tokenizers@0.21.4 -v`).

### Rejected
- `intfloat/multilingual-e5-small` (and other small transformers): 470 MB f32 (118 MB int8 ONNX), needs ONNX Runtime (C++) or tract/candle; with the runtime about 250 MB+ resident, which leaves little of the 300 MB budget; embedding 50k records of up to 2 KB takes hours on a CPU.
- `minishlab/potion-multilingual-128M`: 512 MB f32 (500k vocab × 256 dims), MTEB multilingual retrieval 37.86 (its README table) versus 41.21 for the chosen model.

### Chosen: `sentence-transformers/static-similarity-mrl-multilingual-v1`
- Revision `b68f4122911bcffcd6e1f695f2d99cd6788972d8`, license `apache-2.0` (HF API). A static embedding: the sentence vector is the mean of the token rows (`add_special_tokens=False`), compared by cosine; trained with Matryoshka loss, so a prefix of the 1024 dims is itself an embedding. About 50 languages, Indonesian included. Its README says it is "not intended for retrieval"; on the MTEB multilingual table (potion README) its retrieval score is 41.21 (LaBSE 33.17).
- Files (both verified by downloading and `sha256sum`):
  - `0_StaticEmbedding/model.safetensors`: 433 680 480 bytes, sha256 `8245ab78ee71dded845a82d2270fcb9e785b29dad0e1619f69d5390c47d9ba00`. Header length (first 8 bytes, LE) 88; header `{"embedding.weight":{"dtype":"F32","shape":[105879,1024],"data_offsets":[0,433680384]}}`; data starts at byte 96; rows are 1024 little-endian f32 (4 096 bytes).
  - `0_StaticEmbedding/tokenizer.json`: 2 563 370 bytes, sha256 `11aaf894a4ccf3d95e8830e27c0f8152791fbbff2b988e29a265580b86edd216`.
- URLs: `https://huggingface.co/sentence-transformers/static-similarity-mrl-multilingual-v1/resolve/b68f4122911bcffcd6e1f695f2d99cd6788972d8/0_StaticEmbedding/<file>`. `model.safetensors` answers `302` with an absolute CDN `location` (`x-linked-size: 433680480`, `x-linked-etag` = the sha256); `tokenizer.json` answers `307` with a RELATIVE `location` (`/api/resolve-cache/...`). A downloader must follow both kinds of redirect.
- `tokenizer.json`: normalizer `BertNormalizer { clean_text: true, handle_chinese_chars: true, strip_accents: null, lowercase: true }`; pre-tokenizer `BertPreTokenizer`; model `WordPiece { unk_token: "[UNK]" (id 100), continuing_subword_prefix: "##", max_input_chars_per_word: 100 }`, vocab 105 879 entries.

### Reference tokenizer behavior (HF `tokenizers`, Rust source of the Python package)
- BertNormalizer, in this order: clean text (drop `\0`, U+FFFD and chars for which `unicode_categories` `is_other()` is true, except `\t \n \r`; map whitespace — `\t \n \r` or `char::is_whitespace` — to a space); pad CJK ideographs with spaces (ranges U+4E00–9FFF, 3400–4DBF, 20000–2A6DF, 2A700–2B73F, 2B740–2B81F, 2B920–2CEAF, F900–FAFF, 2F800–2FA1F); strip accents (`strip_accents` null follows `lowercase`, so on: NFD, then drop `is_mark_nonspacing` chars); lowercase per char with `char::to_lowercase` (so a final capital sigma becomes `σ`, not `ς`).
- BertPreTokenizer: split on whitespace (removed), and isolate every char that is `is_ascii_punctuation` or Unicode punctuation (`is_punctuation`) as its own word.
- WordPiece per word: more than 100 chars → `[UNK]`; else greedy longest-prefix match, continuation pieces looked up with `##`; any position with no match → the whole word is one `[UNK]`.
- Golden ids (Python `tokenizers` 0.23.3, `encode(text, add_special_tokens=False).ids`):

| text (JSON escapes) | ids |
|---|---|
| "Widgets deploys run on Mondays, not Fridays." | [19078, 27690, 10870, 10102, 86115, 10107, 12793, 10125, 39618, 10107, 117, 10497, 30318, 10107, 119] |
| "Server staging dimatikan setiap akhir pekan" | [19362, 15173, 14094, 26248, 92932, 22334, 25489, 70504] |
| "café déjà-vu naïve 東京 ck_test-v2.0!" | [18427, 17644, 118, 12310, 43786, 10598, 4501, 1755, 81895, 142, 14084, 118, 71788, 119, 121, 106] |
| "¿Con qué frecuencia se hacen las copias de seguridad?" | [200, 10173, 10126, 40234, 10128, 47137, 10265, 36659, 10102, 31105, 136] |
| "Wie lange bleiben Nachrichten im Kafka-Thema?" | [11005, 13405, 51391, 60583, 10205, 65650, 118, 25279, 136] |
| "orders-ro.internal port 7878 \t\n tabs" | [25401, 118, 17675, 119, 24408, 12730, 49959, 11544, 56107, 10107] |
| "x" repeated 101 times | [100] |
| "Привет мир, 日本語のテキスト" | [10842, 42573, 22740, 117, 4316, 4465, 7852, 1537, 43323, 26468, 20894] |
| "emoji 🚀 and control\u0007char" | [10252, 29654, 100, 10110, 12212, 44342] |
| "İstanbul ǅ ß ﬁ" | [15814, 100, 202, 100] |
| "ΟΔΥΣΣΕΥΣ ΣΟΦΟΣ" | [295, 52620, 12036, 62591, 13975, 12036, 62591, 299, 13367, 40445, 62591] |
| "été CAFÉ" | [10951, 18427] |
| "y" repeated 100 times | 51 ids: 167, then 32919 forty-nine times, then 10158 |
| "don't stop—now…" | [11530, 112, 162, 16292, 100, 11628, 100] |
| "ﾃｽﾄ ＡＢＣ" | [100, 10057, 105835, 105836] |
| "مرحبا بالعالم" | [476, 46624, 29628, 11045, 10975, 38657, 22757] |
| "สวัสดีครับ" | [1041, 97001, 97002, 96990, 96987, 96999, 96994] |
| "" and "   " | [] |
| "​zero width" | [17209, 58918] |

## 4. Probes (numpy over the real files; FTS5 through Python `sqlite3`)

Data: 40 records (section 6) and two question sets: 28 paraphrased questions with no distinctive shared keyword (3 of them Indonesian, Spanish, German) and 24 direct questions. Record text = `title \n aliases \n body`. Vectors = mean of token rows (first `d` dims), L2-normalized.

- Vector only, by dims (hit@1 / hit@5 of 28 paraphrased): 128 → 16/21; 256 → 17/23; 512 → 18/24; 1024 → 17/24. Int8 quantization of each token row (scale = max|x| / 127) changed nothing at any size.
- Hybrid at 512 dims, keyword side = a replica of core-server's search (exact groups, AND tier, OR tier, bm25 10/8/1), hit@5 paraphrased / direct: keyword 20/24 of 28/24; vector 24/24; RRF k=60 24/24; RRF k=20 24/24; RRF k=5 23/24; RRF k=60 with vector weight 1.5 23/24; convex α = 0.85 25/24. The misses need world knowledge (React → SPA, christmas → holiday freeze, "cloud credentials for live systems").
- Hit@1 (paraphrased): keyword 16/28, RRF (k = 60, 20 or 10, floor 0.10) 15/28; direct 24/24 for both. So RRF lifts hit@5 (20 → 24) but loses one hit@1 on this set.
- Vector-only floor on the hybrid (vector candidates below the cosine floor dropped unless the keyword side also has them), paraphrased hit@5: floor 0.0 → 24/28, 0.10 → 24/28, 0.15 → 23/28, 0.20 → 22/28, 0.25 → 22/28. Ten absent-topic queries with no vector candidate left: 0, 2, 3, 6, 7 of 10; keyword side empty for 4 of 10 at every floor.
- Cosines: unrelated record pairs mean 0.103, p95 0.238, p99 0.340, max 0.437. Record-like paraphrases of a record (as an extraction finding would be worded) score 0.52–0.82 against their record, rank 1 in all 8 cases; an Indonesian paraphrase scored 0.314 (best other 0.306). Question → target: paraphrased min 0.00, p10 0.12, median 0.32; direct min 0.44, median 0.61; best non-target median 0.25. Absent-topic questions' best cosine: 0.06–0.31.
- Variants that did not help (vector-only hit@1/hit@5 paraphrased, baseline 18/24): stop words removed from queries 18/23; from both sides 19/23; title vector + body vector 17/25; title + full 17/24; max(title, full) 18/25.
- FTS5 cost at 50 000 rows (synthetic bodies of 30–300 words drawn from a small vocabulary with very common function words; Python `sqlite3`, in memory): a 10-term OR question with function words, ranked by bm25 `LIMIT 100`: 95 ms with `snippet()` in the select list, 63–74 ms without; FTS-only (no join) 58 ms; ranking inside a subquery and computing snippets outside 378–405 ms (worse); the same question as AND: 0.2 ms; OR of the 5 non-function words 23.7 ms; OR of 2 rarer words 13.4 ms; a capped term count `SELECT count(*) FROM (SELECT 1 FROM records_fts WHERE records_fts MATCH '"the"' LIMIT 2501)` 0.16 ms; `snippet()` for 5 given rowids (`MATCH ? AND rowid = ?`) 0.5 ms total. Matching rows for the OR question: 49 928 of 50 000. Conclusion: at 50k records, the OR tier's cost is driven by very common terms and by per-row work before the `LIMIT`.

## 5. Origin of "a topic absent from the examples" (R5)
- `.works/persistent-memory/research.md:9`: repository dependencies, design and stack preferences, production setup, AWS account aliases, two Cloudflare profiles, DB query procedures and change-freeze windows are **examples**; "the system must discover relevant knowledge across real sessions, including topics we did not predict".
- `research.md:54`: suggested comparison questions include "a topic discovered from sessions that never appeared in the original brief". So the question type is a positive question about a stored fact whose topic is outside that example list, not a question with no answer.

## 6. Probe dataset (seed for the eval fixture)
Records, by index (title — aliases — body); all global in the probe:
0 Widgets deploys run on Mondays — deploy day — Production deploys of the widgets service run on Mondays, not Fridays, because the Friday window collided with the billing batch.
1 ck server listens on port 7878 — — The ck knowledge server binds to port 7878 on the Tailscale address.
2 Billing API consumes the invoices queue — billing-api — The billing-api service reads messages from the invoices SQS queue and writes receipts to Postgres.
3 AWS account alias for production is jb-prod — jb-prod — Use the AWS profile jb-prod (account 123456789012) for production; staging is jb-staging.
4 Two Cloudflare profiles: personal and work — — Wrangler uses CLOUDFLARE_PROFILE=work for company zones and personal for the blog; never mix them.
5 Holiday change freeze — deploy freeze — No production changes between 2026-12-20 and 2027-01-05 except security fixes approved by the lead.
6 Prefer server-rendered pages over SPA — — The owner prefers server-rendered HTML with minimal JavaScript; avoid adding a frontend build step.
7 Query the orders table through the read replica — — Run ad-hoc reporting queries against the read replica orders-ro.internal, never the primary, to avoid locking.
8 Rust edition 2024 and stable 1.100 — — All Rust crates use edition 2024 on the stable 1.100 toolchain; nightly features are not allowed.
9 Tests must cap workers at 2 — — Test runners must use at most two workers because the WSL machine has 24 GB shared with about forty containers.
10 Start the sqlserver container after reboot — — After a reboot only the monitoring stack runs; start the sqlserver container manually before running the PHP tests.
11 Warranty app sends mail through Postmark — — Transactional email in the warranty app goes through Postmark; the SMTP fallback is disabled.
12 Feature flags live in LaunchDarkly — — Runtime feature toggles for the storefront are managed in LaunchDarkly, not in environment variables.
13 Use squash merges for pull requests — — Pull requests are merged with squash and the branch is deleted afterwards.
14 Sentry project per environment — — Each environment has its own Sentry project; the DSN comes from the SENTRY_DSN env variable.
15 Kafka retention is 7 days — retention — Topics on the event bus keep messages for seven days; replay older events from the S3 archive.
16 Owner password uses Argon2id — — Owner passwords are stored as Argon2id hashes with default parameters.
17 Redis session TTL is 2 hours — — User sessions in Redis expire after two hours of inactivity.
18 Storefront consumes public API v2 — — The storefront frontend calls the public API v2 endpoints; v1 is deprecated.
19 Nightly backups at 02:00 UTC — — Database backups are taken every night at 02:00 UTC and kept for 30 days in the cold bucket.
20 Server staging dimatikan setiap akhir pekan — — Server staging dimatikan setiap hari Sabtu dan Minggu untuk menghemat biaya, lalu dinyalakan lagi Senin pagi.
21 Cron jobs are defined in UTC — — All scheduled cron jobs are defined in UTC, not local time.
22 Code review needs one approval — — A pull request needs one approving review before merge; the author cannot approve their own change.
23 Desktop GPU is an RTX 5070 Ti — — The desktop machine has an RTX 5070 Ti used for local model experiments.
24 Invoice numbers restart every year — — Invoice numbers restart at 1 every January and are prefixed with the year.
25 Logs ship to Loki — — Application logs are shipped by Promtail to Loki and kept for 14 days.
26 Node version is 22 LTS — — Frontend builds use Node 22 LTS via nvm; the CI image pins the same version.
27 PHP 8.4 on production — — The Laravel apps run PHP 8.4 in production with opcache enabled.
28 Terraform state in S3 — — Terraform state is stored in the S3 bucket tf-state with DynamoDB locking.
29 Image uploads go to R2 — — User image uploads are stored in Cloudflare R2 and served through the CDN.
30 Monorepo uses pnpm workspaces — — The web monorepo uses pnpm workspaces; do not commit package-lock.json files.
31 Rate limit is 60 requests per minute — — The public API allows 60 requests per minute per token; bursts return 429.
32 Migrations run before deploy — — Database migrations run in a separate step before the new containers start.
33 Search uses SQLite FTS5 — — Keyword search in ck uses SQLite FTS5 with the porter tokenizer.
34 Payments go through Stripe — — Card payments are processed by Stripe; webhooks land on /hooks/stripe.
35 Homelab runs Proxmox — — The homelab host runs Proxmox with three VMs: media, ck and monitoring.
36 Tailscale for remote access — — Remote machines reach internal services only through Tailscale; no ports are open to the internet.
37 Vendor support contract renews in March — — The Acme support contract renews every March and needs the finance approval two weeks earlier.
38 Use conventional commit messages — — Commit messages follow the conventional commits format with a scope.
39 Staging database refreshed weekly — — The staging database is refreshed from an anonymized production dump every Sunday night.

Paraphrased questions (→ record index): which weekday do we ship the gadget app to prod (0); what TCP port does the memory daemon use (1); where does the payments backend get its work items (2); which cloud credentials do I use for live systems (3); how do I keep company DNS separate from my personal site (4); can I release something during christmas (5); should I add React to the UI (6); where should I run analytics SQL without hurting the main database (7); which compiler version and language edition are required (8); how many parallel test processes are allowed (9); database container is down after restarting the PC (10); which service delivers outgoing emails to customers (11); how long are events kept on the message broker (15); how are admin secrets stored (16); when do logged-in users get signed out (17); what time do database dumps happen (19); are scheduled tasks in local time (21); is the test environment turned off on weekends (20); pada hari apa rilis ke produksi (0); con que frecuencia se hacen las copias de seguridad (19); wie lange bleiben Nachrichten im Kafka (15); where do uploaded pictures get stored (29); how many calls per minute can a client make (31); which package manager does the web repo use (30); when does the vendor agreement come up for renewal (37); how do I reach internal services from my laptop (36); how is the infrastructure state locked (28); who processes credit cards (34).

Direct questions (→ record index): widgets deploy day (0); ck server port (1); billing api invoices queue (2); aws profile for production (3); cloudflare profile (4); change freeze dates (5); read replica for reporting queries (7); rust toolchain version (8); test workers limit (9); sqlserver container reboot (10); postmark email (11); feature flags (12); squash merge (13); sentry dsn (14); kafka retention (15); argon2 password hashing (16); redis session expiry (17); public api version (18); backup schedule (19); staging server weekend (20); cron timezone (21); node version (26); terraform state bucket (28); stripe webhooks (34).

## 9. After the S11 stop — ranking and model probe (orchestrator, 2026-12-08)

The S11 real-model eval failed only G3: hybrid paraphrased hit@5 0.73 (22/30). The owner chose: first try to fix the fusion with an overfitting guard; if that fails, find a stronger model.

Guard: the 30 paraphrased questions of `eval/questions.toml`, in file order, split before any run: positions 0, 2, 4, … = TUNE (15), 1, 3, 5, … = HOLD (15). List: `scratchpad/diag-hybrid/split.txt`. A variant is chosen on TUNE only and must not lose on any other type; HOLD is the honest estimate.

Fusion variants with the current static model (Rust `ck eval`, release, temporary env switches, reverted; paraphrased TUNE/HOLD):
- base RRF_K 60: 10/15, 12/15 (0.73). RRF_K 20 or 10, or vector weight 2: 11/15, 12/15 (0.77). Keyword list capped at 20: 10/15, 12/15; at 10: 10/15, 11/15. No OR tier: 10/15, 12/15 (superseded drops to 0.90). Vector weight 100 (vector-dominated): 10/15, 12/15 (0.73).
- Conclusion: the static model's own recall is the limit; no fusion change improves HOLD.

Model probe (Python replica, `scratchpad/models2/probe.py` and `hybrid.py`; the replica reproduces the Rust numbers for the static model: vector-only 22/30, hybrid 22/30):

| Model | vector-only paraphrased@5 | hybrid RRF_K 60 | notes |
|---|---|---|---|
| static-similarity-mrl-multilingual-v1 (current) | 22/30 | 22/30 | 0.1 ms/query |
| minishlab/potion-multilingual-128M (static) | 20/30 | — | worse |
| sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2 (int8 ONNX, Xenova export) | 25/30 | 24/30 | 2.4 ms/query |
| intfloat/multilingual-e5-small (int8 ONNX, Xenova export; "query: " / "passage: " prefixes, mean pooling) | 26/30 | 24/30 | 6.8 ms/query |

e5-small hybrid fusion variants (TUNE/HOLD): K 60 VW 1: 13/11 (24/30); K 20 VW 1: 14/12 (26/30); K 60 VW 2: 14/12 (26/30); **K 20 VW 2: 15/12 (27/30 = 0.90)**; K 10 VW 1: 14/11. Other types unchanged in every variant (relationship 8/10, direct 14/15, superseded 10/10, unseen_topic 10/10; the replica does not model time-scoped logic). Chosen on TUNE: K 20, vector weight 2 → overall 0.90 passes G3; HOLD alone 12/15 = 0.80 is the honest estimate.

e5-small resource probe (Python, onnxruntime 1.32 CPU, 1 thread, `scratchpad/models2/rss2.py`): HF `tokenizers` for its 250k-piece XLM-R Unigram tokenizer: 282 MB resident (too much — an own compact Unigram implementation is needed, as for WordPiece); ONNX session for `onnx/model_quantized.onnx` (int8, ~118 MB file): 139 MB; disabling prepacking saves ~20 MB but doubles long-input latency. Single-thread latency: 13 tokens 3.7 ms, 69 tokens 14.4 ms, 512 tokens 161 ms. Estimated server total with e5: ~122 MB today − 55 MB static token table − 7 MB (384-dim vectors) + ~139 MB session + ~20 MB compact tokenizer ≈ 220 MB (to be verified in Rust). Indexing 50k filler records (200–2 000 bytes) ≈ 50–100 min single-threaded.

Files: e5-small and MiniLM ONNX + tokenizer.json in `scratchpad/models2/<name>/` (from `Xenova/*`), potion in `scratchpad/models2/potion-multilingual-128M/`. The bench rerun on the current code at 50k: p95 23.6 ms, peak 122 MB, R8 conditions met (the S11 278 ms was machine load during the build).

## 10. Amendment 1 probes — multilingual-e5-small in Rust (plan drafter, 2026-12-08)

All probes ran on the dev machine (AMD Ryzen 9 5900X, AVX2, shared with other sessions: load average 6–8), release builds, `-j 2`, in `scratchpad/e5probe/` (`scratchpad` = `/home/risan/.cache/claude-tmp/claude-1000/s/825253802737/scratchpad`). Model files: `scratchpad/models2/multilingual-e5-small/` (Xenova export). References: Python `tokenizers` 0.23.3 and `onnxruntime` 1.32.0 (`scripts/make_ref.py`, outputs in `ref/`).

### 10.1 Model files (pinned source)
- Repo `Xenova/multilingual-e5-small`, revision `761b726dd34fb83930e26aab4e9ac3899aa1fa78` (HF API `sha`, 2026-12-08). Card: "https://huggingface.co/intfloat/multilingual-e5-small with ONNX weights"; `base_model: intfloat/multilingual-e5-small`; no license field of its own. Base model `intfloat/multilingual-e5-small`: license `mit` (HF API `cardData.license`).
- `onnx/model_quantized.onnx`: 118 308 185 bytes, sha256 `f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193`.
- `tokenizer.json`: 17 082 730 bytes, sha256 `0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39`.
- Both `https://huggingface.co/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78/<path>` answer `302` with an absolute CDN `location`; `x-linked-size` and `x-linked-etag` equal the size and sha256 above (`curl -I`, 2026-12-08).
- Other files in that revision (not used): `onnx/model.onnx` f32 470 268 533 bytes; `model_fp16` 235 MB; `model_int8`/`model_uint8` 118 MB; `model_q4`/`bnb4` ~398 MB. The official intfloat repo has `onnx/model.onnx` (f32) and `onnx/model_qint8_avx512_vnni.onnx`; only the Xenova `model_quantized.onnx` was measured on the eval (scout §9).
- `config.json`: BertModel, hidden 384, 12 layers, 12 heads, intermediate 1536, max positions 512, vocab 250 037 (the tokenizer has 250 002 pieces), `type_vocab_size` 2.
- ONNX IO (onnxruntime): inputs `input_ids`, `attention_mask`, `token_type_ids`, all `int64 [batch_size, sequence_length]`; output `last_hidden_state` `float [batch_size, sequence_length, 384]`.

### 10.2 Runtimes (Rust)
| | ort 2.0.0-rc.15 (ONNX Runtime 1.31.0, static) | tract-onnx 0.23.11 | candle 0.11.1 |
|---|---|---|---|
| Runs the int8 file | yes; 21 reference vectors, worst cosine vs Python onnxruntime 1.000000 | yes; worst cosine 0.99794 | no: candle-onnx `eval.rs` has no `MatMulInteger`, `DynamicQuantizeLinear` or `DequantizeLinear`; candle-transformers' `bert.rs` needs f32/f16 safetensors (470/235 MB) and there is no quantized BERT |
| Latency, 1 thread (13 / 69 / 205 / 512 tokens) | 3.5 / 15.3 / 50.4 / 177 ms | 341 / 1663 / 4437 / 10 715 ms (batch fixed to 1, value-info ignored; symbolic batch: 394 / 1522 / 4504 / 11 068 ms) | — |
| Latency, 2 intra-op threads | 4.7 / 13.8 / 34.8–41.1 / 97–132 ms | — | — |
| Resident, model only | session 158–160 MB | 165–167 MB | — |
| Process peak at load (probe base ~3 MB + tokenizer 22 MB) | 258 MB; 236 MB when the session loads before the tokenizer | 306 MB | — |
| After a 512-token input | +50 MB with the CPU arena; +25 MB with the arena off (same speed) | +8 MB | — |
- Intra-op spinning (2 threads, arena off, session first; 13 / 69 / 205 / 512 tokens, median of 9): on 3.7 / 11.4 / 36.2 / 104.9 ms; off (`with_intra_op_spinning(false)`) 5.4 / 16.4 / 39.8 / 105.4 ms. Process: rss 207 MB, peak 235 MB in both (base ~3 MB).
- ONNX Runtime settings measured: graph optimization `All` = `Level2` (Level1 and Disable are slower and use more memory: 512 tokens 274/240 ms, peak 374/287 MB). Prepacking off: session −9 MB, 512 tokens 216 vs 177 ms. Memory pattern off: no difference.
- `ort` API facts (crate source): `Session::run(&mut self, …)` (`src/session/run.rs:48`), so one session is used by one caller at a time. `ort::init().with_name(..).with_telemetry(false).build()` returns the `Environment` that `Session::builder(&environment)` takes; `build()` fails with "only one environment is allowed per process" once one was built (`src/environment.rs:515`, a `OnceLock`). `Tensor::from_array(([1, n], Vec<i64>))`, `ort::inputs!["input_ids" => t, ..]`, `outputs[0].try_extract_tensor::<f32>() -> (&Shape, &[f32])`, `Session::inputs()/outputs()` with names and `dtype()` (the real model reports `[-1, -1, 384]`). `ep::CPU::default().with_arena_allocator(false)` turns the arena off; `with_intra_threads`, `with_inter_threads`, `with_optimization_level`. `EnvironmentBuilder::new` prints a warning, nothing more, when the CPU lacks AVX2 ("required by ort's prebuilt ONNX Runtime binaries … will likely crash with an illegal instruction").
- Build: `ort-sys` with `download-binaries` fetches `https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/x86_64-unknown-linux-gnu.tar.lzma2` (sha256 `02aac0d3b4927026292088986d7a377c657c88761b1c068be217a67b35447678`, pinned in the crate's `build/download/dist.tsv`) once and extracts one static `libonnxruntime.a` (111 701 892 bytes) into `$ORT_CACHE_DIR/dfbin/x86_64-unknown-linux-gnu/<hash>/`, default `~/.cache/ort.pyke.io/…` (with `XDG_CACHE_HOME` set: `$XDG_CACHE_HOME/dfbin/…`). Then `cargo:rustc-link-lib=static=onnxruntime` and `stdc++`. `CARGO_NET_OFFLINE`, `ORT_SKIP_DOWNLOAD` or `ORT_OFFLINE` skip the download and the build fails at link unless `ORT_LIB_LOCATION=<dir with libonnxruntime.a>` is set: an offline build (`--offline`, `CARGO_NET_OFFLINE=true`, `ORT_LIB_LOCATION=<cache dir>`) linked in 31 s. Feature `tls-rustls` builds `aws-lc-sys` for the build script's downloader (compiled with the system C compiler; no OpenSSL headers needed). The `ort` crate's default features add `tls-native` (OpenSSL), `ndarray`, `tracing`, `copy-dylibs`.
- Binary: probe `ortp` 24.8 MB stripped (`ck` release today 13.9 MB). `ldd`: adds `libstdc++.so.6` to `ck`'s `libgcc_s`, `libm`, `libc`. Symbol versions: GLIBC ≤ 2.38, GLIBCXX_3.4.31 (today's `ck` already needs GLIBC_2.39, i.e. Ubuntu 24.04 / Debian 13 class hosts, which ship GLIBCXX ≥ 3.4.33). License: ONNX Runtime MIT; `ort`/`ort-sys` MIT OR Apache-2.0; tract and candle MIT OR Apache-2.0.

### 10.3 Tokenizer (XLM-R SentencePiece Unigram)
- `tokenizer.json`: `normalizer` = `Sequence[Precompiled{precompiled_charsmap: <316 720 base64 chars>}, Replace{pattern: {Regex: " {2,}"}, content: " "}]`; `pre_tokenizer` = `Metaspace{replacement: "▁", add_prefix_space: true}` (legacy form; no `split`, no `prepend_scheme`); `post_processor` = `TemplateProcessing` single `<s> $A </s>`; `model` = `Unigram{unk_id: 3}` (no `byte_fallback`), vocab 250 002 `[piece, score]` pairs (ids 0–3 `<s> <pad> </s> <unk>` score 0.0, last `<mask>` 250001 score 0.0; others −3.46 … −20.36); pieces ≤ 16 chars, 2 581 345 bytes in total; `added_tokens`: `<s>` 0, `<pad>` 1, `</s>` 2, `<unk>` 3, `<mask>` 250001, all `special: true, normalized: false`, no lstrip/rstrip/single_word.
- Prototype `scratchpad/e5probe/tok/src/unigram.rs` (≈ 330 lines, deps `serde`, `serde_json`, `unicode-segmentation` 1.13.3) reproduces HF `tokenizers` exactly: **3 284 of 3 284** texts give the reference ids — the 33 golden texts of §10.9, 251 eval texts (146 fixture records as `passage: <title>\n<aliases>\n<body>`, 105 questions as `query: <text>`) and 3 000 seeded random multi-script strings (`scripts/make_stress.py`: Latin, combining marks, Greek, Cyrillic, Hebrew, Arabic, Devanagari, Thai, Hangul, kana, CJK, half/full width, letterlike and number forms, math alphanumerics, emoji, ZWJ, variation selectors, C0 controls, special-token text). Its one fix during the probe: a segment that normalizes to the empty string emits nothing (no `▁`).
- Algorithm as verified: (1) split the raw text on the five added tokens (leftmost, longest first), each match emits its id; (2) per other segment, the Precompiled normalizer: for each extended grapheme cluster (`unicode-segmentation` `graphemes(true)`), when it is shorter than 6 bytes and the charsmap trie finds a prefix of it, the whole grapheme becomes that prefix's replacement (the first, i.e. shortest, match — `spm_precompiled`'s `transform`, which never checks that the match covers the grapheme); otherwise each char is replaced the same way or kept; a NUL byte ends the trie walk; (3) runs of two or more ASCII spaces become one; (4) an empty result emits nothing; (5) `' '` → `'▁'`, a `'▁'` is prepended unless the segment starts with one; split before every `'▁'`; (6) Viterbi per word over the pieces that start at each char boundary (HashMap lookups of every prefix up to the longest piece's byte length), scores in f64, a candidate replaces a node's best only when strictly greater, a char without a single-char piece gets an `<unk>` edge with score `min(all scores) − 10`; backtrack; consecutive `<unk>` pieces are fused into one token whose id is the vocab id of the fused text or `<unk>`; (7) keep the first `max − 2` tokens, then `<s>` … `</s>`.
- Charsmap format (`spm_precompiled` 0.1.4 `src/lib.rs`, Apache-2.0): little-endian `u32` trie byte length, then that many bytes of `u32` Darts units, then NUL-terminated replacement strings. Unit fields: `has_leaf = (u >> 8) & 1`, `value = u & 0x7fff_ffff`, `label = u & 0x8000_00ff`, `offset = (u >> 10) << ((u & 0x200) >> 6)`. Walk: `node = offset(units[0])`; per byte `c`: `node ^= c`; `u = units[node]`; `label(u) != c` → stop; `node ^= offset(u)`; when `has_leaf(u)` the match value is `value(units[node])`.
- Resident memory (Rust): 22 MB after load (`HashMap<Box<str>, u32>` + `Vec<f64>` scores + charsmap), peak during load +44 MB (the 17 MB file string and the parse; the vocab is deserialized into one `String` arena by a serde visitor, never as 250 002 `String`s). Encode: 0.25–0.29 ms for 2 080 chars.
- HF `tokenizers` (Python) takes 282 MB for this tokenizer (§9).
- Test-helper recipe (verified, `tok` crate test `tiny_charsmap_transforms`): a double array where trie node `k` (root 0) has base `512 × k`; a child for byte `c` of node `k` sits at `512k + c` with `label c | has_leaf << 8 | (index ^ base(child)) << 10`; a node's leaf value unit at `base(node)` is `0x8000_0000 | offset into the replacement block`; `units[0] = 0`; `units.len() = 512 × (nodes + 1)`. It reproduced: single-byte and multi-byte keys, no match, the shortest-prefix quirk (`"ab"` with keys `a` and `ab` → `a`'s replacement), and a leading NUL kept.

### 10.4 Tiny ONNX test model (verified with ORT 1.31 in `scratchpad/e5probe/onnxtiny`)
- A hand-encoded protobuf `ModelProto { ir_version 8, opset_import [{domain "", version 13}], graph { node [Gather(inputs "table", "input_ids") → "last_hidden_state"], initializer [TensorProto { dims [V, D], data_type 1 (FLOAT), name "table", raw_data f32 LE }], input [input_ids, attention_mask, token_type_ids: int64 (elem_type 7) dims [dim_param "batch", dim_param "sequence"]], output [last_hidden_state: float [batch, sequence, D]] } }` loads; the unused `attention_mask`/`token_type_ids` inputs are accepted and listed; output shape `[1, 3, 4]` with the table rows of the ids. Field numbers: ModelProto ir_version 1, graph 7, opset_import 8; OperatorSetId domain 1, version 2; GraphProto node 1, name 2, initializer 5, input 11, output 12; NodeProto input 1, output 2, op_type 4; TensorProto dims 1, data_type 2, name 8, raw_data 9; ValueInfoProto name 1, type 2; TypeProto tensor_type 1; Tensor elem_type 1, shape 2; TensorShape dim 1; Dimension dim_value 1, dim_param 2. ~70 lines.
- A file that is not ONNX fails at `commit_from_file` with `Load model from <path> failed:Protobuf parsing failed.` (no panic). A sparse all-zero file of the pinned size (118 308 185 bytes, `File::set_len`) fails the same way in 0.01 s with the process peak at 31 MB, so a test can use one.
- A token id outside the table makes `Session::run` return `Err`: `Non-zero status code returned while running Gather node. Name:'' Status Message: indices element out of data bounds, idx=9 must be within the inclusive range [-4,3]` (no panic). The session's output description reads `Float32, shape [-1, -1, 4]` for the tiny model.

### 10.5 Memory budget pieces (Rust)
- Server with embeddings off at 50 000 bench records (`ck bench prepare` 10 s release, `model = "none"`, four searches): `server memory: 13.2 MB resident, peak 13.8 MB`.
- With the static model the S11 bench peaked at 121.7 MB: 105 879 × 512 int8 rows (54 MB), WordPiece map (~7 MB), 50k × 512-byte vectors (26 MB) plus metadata.
- e5 pieces: session 158–160 MB; tokenizer 22 MB; 50k × 384-byte vectors 19 MB plus ids/metadata ~6 MB; a 512-token inference +25 MB (arena off). The probe process with session, tokenizer and a 512-token run: rss 207 MB, peak 235 MB (base ~3 MB).
- Server base under the S11 bench: 121.7 MB peak − 54.6 MB token table − ~7 MB WordPiece map − 25.6 MB vectors − ~6 MB index ids ≈ 29 MB (SQLite caches on two connections, HTTP, jobs). Estimate with e5: 29 + 204 + 19 + 6 ≈ 258 MB steady, the highest point while records are embedded; the load peak (session, then the tokenizer's +44 MB parse transient) comes before any vector is loaded, ≈ 245 MB. Margin to 300 MB ≈ 40 MB. `ck bench run` reads VmHWM, so the indexing phase counts.

### 10.6 Indexing time (bench filler)
- 600 random records of the 50k bench store (`scripts/sample_texts.py`): e5 tokens with the `passage: ` prefix p10 137, median 367, p90 512, mean 350; 26% reach 512 (filler pseudo-words split into many pieces); body bytes median 1 093, max 1 995.
- Rust ORT, arena off, one record at a time: 1 thread 114 ms/record (50k ≈ 95 min); 2 threads 79 ms (≈ 66 min); 4 threads 59 ms (≈ 50 min).

### 10.7 Cosine scale and the vector floor (`scripts/floor.py`; TUNE/HOLD from `scratchpad/diag-hybrid/split.txt`)
- query → target, TUNE paraphrased: min 0.812, median 0.843, max 0.890; HOLD: min 0.788, median 0.838, max 0.915.
- 20 absent-topic queries written for this probe, not in the eval (10 near-topic: kubernetes certificates, elasticsearch heap, android store listing, graphql deprecation, CDN for the marketing site, laptop request, figma files, data on-call, chat transcript retention, SMS 2FA vendor; 10 off-topic incl. Indonesian, Spanish, German): best fixture cosine min 0.724, median 0.814, max 0.862; best of 200 filler records 0.746–0.824.
- Fixture record pairs: min 0.703, p10 0.766, median 0.796, p90 0.833.
- Floor sweep (targets kept TUNE / HOLD; absent queries with no vector neighbor): 0.70 → 15/15, 15/15, 0/20; 0.75 → 15, 15, 1/20; **0.78 → 15, 15, 5/20**; 0.80 → 15, 13, 9/20; 0.82 → 14, 13, 10/20; 0.84 → 8, 6, 17/20.
- Python replica (`scripts/hybrid_floor.py`, K 20, VW 2) per type at floors 0.10, 0.75, 0.78, 0.80: identical — relationship 8/10, direct 14/15, paraphrased 27/30 (TUNE 15/15, HOLD 12/15), superseded 10/10, unseen_topic 10/10 (time_scoped is not modelled by the replica).

### 10.8 Findings against records (`scripts/merge.py`)
- 10 finding-like rewordings of fixture records (one Indonesian) as `title\n\nbody`: with `passage: ` on both sides every finding ranks its own record first (10/10), own cosine min 0.897, median 0.960, best other median 0.885, max 0.939; with `query: ` on the finding: 10/10, own median 0.926, best other median 0.860.

### 10.9 Reference values for the ignored real-model tests
- Golden ids (`Tokenizer.from_file(..).encode(text).ids`, truncation 512, Python `tokenizers` 0.23.3; JSON escapes):

| text | ids |
|---|---|
| "passage: Widgets deploys run on Mondays, not Fridays." | [0, 46692, 12, 58302, 3794, 7, 8, 13158, 4778, 11675, 98, 68318, 7, 4, 959, 41626, 7, 5, 2] |
| "query: which weekday do we ship the gadget app to prod" | [0, 41, 1294, 12, 3129, 5895, 5636, 54, 642, 109923, 70, 88100, 4027, 47, 502, 71, 2] |
| "Server staging dimatikan setiap akhir pekan" | [0, 22687, 1924, 9966, 45, 43551, 66, 7028, 27259, 280, 331, 2] |
| "café déjà-vu naïve 東京 ck_test-v2.0!" | [0, 26216, 15154, 9, 1783, 24, 9392, 272, 6, 22888, 6, 2594, 454, 6954, 9, 334, 73011, 38, 2] |
| "¿Con qué frecuencia se hacen las copias de seguridad?" | [0, 3936, 11935, 13042, 135588, 40, 58165, 576, 41625, 7, 8, 28759, 32, 2] |
| "Wie lange bleiben Nachrichten im Kafka-Thema? Straße" | [0, 4887, 9614, 44066, 148479, 566, 176518, 9, 3957, 192, 32, 90515, 2] |
| "orders-ro.internal port 7878 \t\n tabs" | [0, 12989, 7, 9, 516, 5, 10433, 6236, 11469, 361, 200439, 20928, 7, 2] |
| "x" repeated 101 times | [0, 20112, 52219, then 43883 ×32, then 2] (36 ids) |
| "Привет мир, 日本語のテキスト" | [0, 1813, 18454, 11373, 4, 6, 98449, 154, 193508, 2] |
| "emoji 🚀 and control\u0007char" | [0, 28, 121505, 6, 247206, 136, 6226, 9254, 2] |
| "family 👨‍👩‍👧 flag 🇮🇩 skin 👍🏽" | [0, 14449, 6, 244314, 6, 244785, 6, 245719, 49938, 6, 246026, 247289, 21722, 6, 118280, 245164, 2] |
| "İstanbul ǅ ß ﬁ" | [0, 10621, 391, 869, 6, 20036, 809, 2] |
| "ΟΔΥΣΣΕΥΣ ΣΟΦΟΣ" | [0, 2108, 12623, 162395, 75427, 162395, 5127, 10350, 33393, 49021, 2] |
| "été CAFÉ é" | [0, 5325, 6, 166566, 6642, 393, 2] |
| "don't stop—now…" | [0, 2301, 25, 18, 7279, 2451, 35613, 27, 2] |
| "ﾃｽﾄ ＡＢＣ ① ² Ⅻ ㎏" | [0, 6, 120256, 47457, 106, 116, 39198, 5279, 2] |
| "مرحبا بالعالم" | [0, 665, 193478, 258, 1705, 77796, 2] |
| "สวัสดีครับ" | [0, 6, 92185, 36955, 3641, 5242, 2] |
| "नमस्ते दुनिया" | [0, 68700, 97883, 29405, 2] |
| "שלום עולם" | [0, 56976, 71107, 2] |
| "" | [0, 2] |
| "   " | [0, 6, 2] |
| "​zero width nbsp" | [0, 45234, 6, 146984, 6, 82678, 2] |
| "  leading and   trailing  " | [0, 105207, 136, 141037, 214, 6, 2] |
| "line one\nline two\r\nline three" | [0, 13315, 1632, 13315, 6626, 13315, 17262, 2] |
| "special <s> and </s> and <mask> and <unk> <pad>" | [0, 5361, 6, 0, 136, 6, 2, 136, 6, 250001, 136, 6, 3, 6, 1, 2] |
| "a<s>b" | [0, 10, 0, 876, 2] |
| "한국어 텍스트" | [0, 193751, 239355, 2] |
| "Tiếng Việt có dấu" | [0, 116721, 3763, 524, 39973, 2] |
| "pada hari apa rilis ke produksi" | [0, 843, 2651, 2241, 1427, 4086, 311, 65906, 2] |
| "﻿bom and � replacement and \u0000 nul" | [0, 8634, 136, 91995, 674, 136, 6, 3, 87610, 2] |
| "𝐁𝐨𝐥𝐝 math 𝔣𝔯𝔞𝔨" | [0, 147424, 48909, 588, 92, 2] |
| "word " repeated 600 times | 512 ids: 0, then 2565 ×510, then 2 |

- Reference cosines (Python onnxruntime f32, mean pooling, L2; `scripts/refcos.py`), with the int8 storage of C4 in brackets: q1 = `query: which weekday do we ship the gadget app to prod`, q2 = `query: pada hari apa rilis ke produksi`, p1 = `passage: Widgets deploys run on Mondays\n\nProduction deploys of the widgets service run on Mondays, not Fridays.`, p2 = `passage: Kafka retention is 7 days\n\nTopics on the event bus keep messages for seven days.` → q1·p1 0.8330 (0.8337), q1·p2 0.7776 (0.7776), q2·p1 0.8128 (0.8145), q2·p2 0.7532 (0.7541).

### 10.10 Fusion weights against the built suite (`scratchpad/e5probe/fusecheck`, `git archive` of `feat/hybrid-search` @ `ea4c84a`)
- `RRF_K = 20.0` and a vector weight of 2 in `fuse` (nothing else changed), `cargo test -j 2 --no-fail-fast -- --test-threads=2` under `unshare -Urpf --mount-proc`: 758 passed, 1 failed, 1 ignored. The only failure is `store::hybrid::tests::fusion_is_rrf` (`src/store/hybrid.rs:1023`), whose expectations encode equal weights (`fuse([a, b], [b, c]) == [b, a, c]`, `fuse([a], [b]) == [a, b]`). No other unit, S6 search, S8 merge or binary test depends on the weights (log: `scratchpad/e5probe/fusecheck2.log`).

### 10.11 Long-run memory and session variants (plan drafter, Amendment 1 rerun, 2026-12-08)
Probe `scratchpad/e5probe/ortp` (ORT 1.31 static, release, the real int8 model and tokenizer, session loaded before the tokenizer, arena off, spinning off), fed the 600 bench-filler texts of §10.6 (`passage: ` prefix, truncation 512) one at a time; RSS and VmHWM read from `/proc/self/status` every 200 records. Machine load average 8–12 during the runs (other sessions).

| Variant | records | ms/record (50k) | RSS after records | process peak |
|---|---|---|---|---|
| 2 intra-op threads | 1 800 (3 rounds) | 77.3 (64 min) | 218 MB at 200, 220 MB from 600 to 1 800 (flat) | 235 MB, reached while the session loads |
| 2 threads, `MALLOC_ARENA_MAX=2` | 600 | 86.1 | 225 MB | 234 MB |
| 2 threads, prepacking off | 600 | 87.6 | 215 MB | 244 MB (at a 512-token input) |
| 1 thread | 600 | 124.0 (103 min) | 219 MB | 235 MB |

- The process base before loading is about 3 MB, so the session plus tokenizer settle at about 217 MB and the load transient peaks at about 232 MB (before any vector exists).
- No growth over 1 800 sequential embeddings: glibc malloc does not accumulate with the arena off.
- `MALLOC_ARENA_MAX` and prepacking off do not lower the peak; prepacking off raises it. The thread count does not change memory.
- 21 reference vectors match Python onnxruntime (worst cosine 1.000000) in every variant.
- Latency under this load (2 threads, median of 9): 13 tokens 5.2–6.0 ms, 69 tokens 17.8–17.9 ms, 205 tokens 44.8–46.9 ms, 512 tokens 123–148 ms. One thread: 3.7 / 17.2 / 59.3 / 223.9 ms.
- Process start cost of linking ONNX Runtime (every `ck` command, `ck search` included, would carry it): a release binary that links ORT statically and exits at once (`ortp` without arguments) takes 2.42–2.53 ms per run against 1.26–1.37 ms for a plain Rust binary doing the same (`startp`; 3 × 300 runs each, same machine and load). So about +1.2 ms per process (C++ static initializers, `libstdc++` loading, a larger binary).
