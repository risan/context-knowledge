# Hybrid search, evaluation and usage signals — plan

Status: ready
Contract: brief.md
Scout: .works/persistent-memory/scout-context-knowledge.md, .works/persistent-memory/work/hybrid-search/scout-context-knowledge.md
Review: converged — Amendment 1 converged in its round 4 (round 10 overall, Codex `sol` high, no finding): "Verdict: Amendment 1 is safe to implement as-is, with completion contingent on its stated validation gates." The pre-amendment plan converged in rounds 1–6 ("Verdict: Safe to implement").

## Approach
Add local embeddings, hybrid ranking, `ck eval`, usage signals and a benchmark to the `ck` crate. Branch `feat/hybrid-search` from `main` after extraction-worker (roadmap row 3) and markdown-export-import (row 4) have merged. Their final plans are the interface (scout §2): extraction-worker's `MIGRATION_3`, `store::similar`, job API, `JobSettings`, `TestServer::start_with_config`, `FakeProvider`; markdown-export-import's `RECORD_TABLES` rule (D11) and `Store::import_histories`. Nothing they define is redefined here.

The model is a static multilingual embedding: a token table whose rows are averaged. So inference is a pure-Rust tokenizer plus table lookups: about 55 MB resident at 512 dims in int8, and 50k records embed in seconds on a CPU (D1). Every change to `records` lands in a queue table through SQLite triggers, in the writer's own transaction (D7). A background thread on its own connection embeds queued records outside any transaction, stores the vectors in the same database, and keeps an in-memory index for brute-force search (D6, D8).

`Store::search_hybrid` keeps core-server's exact ID, title and alias groups first. It then fuses a keyword candidate list with a vector candidate list by reciprocal rank fusion (RRF). Every fused candidate is re-checked against the scope and status filter in SQL (D10). When the model is not ready, it answers with the unchanged `Store::search` and says why (D13). The extraction merge gets its candidates from the same fusion (D18).

`ck eval` runs a versioned fixture and question set compiled into the binary, in both modes (D20). `ck bench` reproduces the R8 measurement (D21). Retrievals are counted in the API handlers that `ck search`, `ck get` and `ck related` call, buffered in memory, and flushed in short transactions (D16). Tests use a deterministic `test-hash` embedder chosen in the server config. No test downloads a model (D4, D22).

Build order is bottom-up: tokenizer, embedder, configuration and install, store, engine lifecycle, search, usage, merge, eval, bench, docs. One commit per Step.

Amended by Amendment 1 (D24–D37, S12–S16, after the Open items): S11's real-model eval missed R6's paraphrased gate, and the owner chose a stronger model. The static model of the second paragraph is replaced by multilingual-e5-small (int8 ONNX) run by ONNX Runtime with an own SentencePiece Unigram tokenizer, and RRF weighs the vector list 2 with k 20. S1–S11 stay built; S12–S16 build the change on top.

## Decisions
- D1 — Model: `sentence-transformers/static-similarity-mrl-multilingual-v1` at revision `b68f4122911bcffcd6e1f695f2d99cd6788972d8` (Apache-2.0). Only the first 512 of its 1024 dims are used (it is Matryoshka-trained). Token rows are stored as int8 with one f32 scale per row.
  - Why: pure Rust (no C++ runtime), about 55 MB resident, multilingual (about 50 languages, Indonesian included), and 50k records embed in seconds, so re-embedding after a model change finishes quickly.
  - Probe (scout §4): hybrid hit@5 on hard paraphrases was 24/28, against 20/28 for keyword only. The cross-language questions were found. Int8 rows changed nothing. 1024 dims gave no gain over 512; 256 lost one hit.
  - Rejected: small transformers such as multilingual-e5-small through ONNX Runtime, tract or candle: a C++ runtime or slow pure-Rust inference, about 250 MB+ resident with the runtime, and hours to embed 50k records. Also rejected: potion-multilingual-128M (lower retrieval score, 128 MB even at int8).
  - Amended by D24 and D25 (Amendment 1): the static model missed R6 in S11; the model is now multilingual-e5-small on ONNX Runtime.
- D2 — Tokenizer: an own BERT WordPiece implementation of about 200 lines, over `unicode-normalization` (NFD) and `unicode_categories` (the category crate HF `tokenizers` itself uses). It reproduces BertNormalizer, BertPreTokenizer and WordPiece exactly as in scout §3, and a golden test pins it against the reference ids.
  - Rejected: the `tokenizers` crate (1.0.0-rc.5, a release candidate with a large dependency tree, onig/regex included); `model2vec-rs` (pulls `hf-hub` and onig, built for the model2vec format).
  - Amended by D27 and D33: an own SentencePiece Unigram tokenizer replaces WordPiece, and `wordpiece.rs` is removed.
- D3 — The model loads from the two original files (`tokenizer.json`, `model.safetensors`). Rows are streamed one at a time: read 1024 f32, keep the first 512, quantize. So nothing near 433 MB is ever allocated or mapped. The loader checks the safetensors header (one `F32` tensor `[105879, 1024]`, exact file length) and the tokenizer configuration. Anything else is `Failed` with the reason.
  - Rejected: converting to a custom format at install (one more format to version); mmap of the f32 file (touched pages count as resident).
  - Amended by D24, D31 and D33: e5 loads an ONNX file and a `tokenizer.json`; the safetensors loader is removed.
- D4 — One-time explicit install: `ck model install` downloads the two pinned files over HTTPS, or `--from <dir>` copies them from a directory. Each file is streamed to `<name>.part` while it is hashed, then size and sha256 are checked, then it is renamed. A mismatch leaves nothing behind. The server never downloads; it reports `missing` until the files are installed and it is restarted.
  - Tests never fetch the real model. Download code is tested against a loopback server with a test manifest. Model loading is tested with tiny files the test writes. Everything else uses `test-hash` (D22).
  - Amended by D32: e5's two pinned files, read from the repository layout with `--from`.
- D5 — What is embedded: the current version of every record, in every status. Search and FTS index only the current version; earlier versions are history (`ck get --version`), and `--history` search can return archived records. That is R1's "every record version that is searchable".
  - Text: `title \n aliases joined by \n \n body`, the same fields and joins as `records_fts`, cut to `MAX_EMBED_CHARS = 20 000` chars (bodies may be up to 100 000 bytes).
- D6 — Storage: `record_vectors`, one row per record (model id, dims, scale, int8 blob), in the same SQLite file (R1). Search scans an in-memory `VectorIndex` (id, interned scope, status, int8 vector) by brute force: 50k × 512 bytes ≈ 26 MB, and a few ms per query.
  - Rejected: `sqlite-vec` (alpha; an extension to load; no gain at 50k), and HNSW (memory and code for a scale brute force handles).
- D7 — Change capture through `AFTER INSERT/UPDATE/DELETE ON records` triggers that put the record id into `embed_queue` once (C3: `WHERE NOT EXISTS`, which no outer conflict policy can turn into a failure). Every write path is covered in the writer's own transaction, without a hook in each writer: core writes, extraction's apply, markdown import (including `--replace`), later consolidation. Every version write updates the `records` head row (scout §1).
  - Rejected: hooks in `create_record_tx`/`write_version_tx` (import inserts heads directly, and a new writer could miss the hook); polling `updated_at` (misses deletes and same-second rewrites).
- D8 — Embedding never blocks writes (R1). A background thread with its own `Store::open` connection reads a batch of up to 256 queued records, embeds them outside any transaction, then applies the batch in one short IMMEDIATE transaction.
  - The apply re-reads each record. When the text differs from what was embedded, it leaves the queue row, so the next batch embeds the new text. A replace-import with equal versions is caught the same way, because text is compared, not version numbers.
  - When the record is gone, the apply removes its vector and queue row.
  - It then updates the index. A busy database is retried after 1 s.
  - An embedder panic is a failure, never "no tokens": the batch applies nothing, so queue rows and stored vectors stay, the engine goes to `failed` (search falls back, R3) and the thread ends. A restart retries.
  - At startup, the thread queues every record without a vector of the current model (this covers a model change), loads the current model's vectors into the index, and drains the queue.
- D9 — Engine states: `disabled` (`model = "none"`), `missing` (files not installed), `loading`, `indexing` (the startup backlog: from load until a batch reads fewer than `EMBED_BATCH` queued records and keeps none of them for a text that changed meanwhile, so every record queued at startup is in the index), `ready`, `failed` (error text).
  - Search and merge candidates use vectors only when `ready`. Otherwise they are keyword-only, and search reports why. During `indexing` the index is partial, so a hybrid list would rank half the records on one signal only.
  - Re-embedding after a model change therefore runs in `indexing`, while keyword search answers (edge case).
  - Installing a model requires a restart of `ck serve`, so there is no file watching.
- D10 — Hybrid ranking (R2). The pipeline:
  1. Exact ID, title and alias groups exactly as core-server's (the same private functions, made `pub(super)`).
  2. Freshness groups: a record is current when its status is `unverified`, `confirmed` or `conflict` and its `valid_until` is not before now; otherwise it is stale. Steps 3–6 run for the current group, then for the stale group only when the current one leaves room under the limit. Each group has its own candidate budgets, so stale records cannot use up the room a current match needs.
  3. A keyword candidate list: core's AND tier then OR tier, core's order, up to 50 ids of the group.
  4. A vector candidate list: up to 50 ids of the group, cosine ≥ `VECTOR_MIN_COSINE`, filtered by scope, status and `valid_until` on the index's metadata.
  5. RRF fuses the two lists: score = Σ 1/(60 + rank), equal weights. Ties go to the better keyword rank, then the id.
  6. Every fused candidate is re-checked by one SQL query with core's `FILTER`. That check is authoritative: the index's metadata may lag a write by a batch, so a lag can only cause a miss, never a wrong-scope or archived hit. A candidate whose fetched row belongs to the other group moves to the end of that group.
  7. Result: exact groups, then current candidates, then stale ones. A superseded or expired fact never outranks its current form, and stale records are still returned, as core-server returns them.
  - Rejected: a convex combination of scores (bm25 and cosine would need normalization; the probe's one-question gain is noise); excluding stale records (core-server shows `outdated` by default, a product behavior).
  - Amended by D30: step 5 uses k 20 and a vector weight of 2. The query embedding uses e5's `query: ` prefix (D28).
- D11 — Keyword list cost at 50k (scout §4: a common-word OR query computes `snippet()` and bm25 for about 50k rows before its `LIMIT`).
  - The hybrid keyword query selects only ids.
  - Snippets are computed for the final hits only, one row each (`MATCH ? AND rowid = ?`).
  - The OR tier leaves out terms that match more than `OR_TERM_MAX_DOCS = 1 000` records, found with a capped count (0.16 ms each). The AND tier keeps every term, and at fixture scale no term is left out.
  - `Store::search` is not changed: it stays the fallback and the keyword-only baseline (D13), and web-view and core tests rely on it.
  - Rejected: ranking in a subquery and computing snippets outside it (probe: 4× slower).
- D12 — `VECTOR_MIN_COSINE = 0.10` for vector candidates, in search and in the merge. In the probe it cost no recall at 0.10 and one question at 0.15. It drops the weakest vector neighbors, so a query on an absent topic can still return nothing, which R7's zero-result log needs. It is a constant and is not tuned against the eval (D20).
  - Amended by D29: the floor belongs to the embedder; e5's is 0.78, and 0.10 stays the default (`test-hash`).
- D13 — Fallback answers with `Store::search` unchanged: core-server's ranking and output, byte for byte. `ck eval`'s keyword-only mode is the same function. So AC2's "every exact-ID question still passes" is checked on exactly what users get when the model is off.
- D14 — Wire compatibility (Must not change):
  - `SearchResponse` gains `fallback: bool` and `fallback_reason: Option<String>`. Their serde defaults are `true` and `"the server predates hybrid search"`, so a new client reading an old server reports correctly.
  - New `MatchKind::Semantic` (`"semantic"`) marks hits that only the vector side found. The server emits it only when the request carries `semantic=true`, which this version's client always sends. Otherwise such hits say `keyword`, so an older `ck`, whose `MatchKind` cannot parse `semantic`, keeps working.
  - Text output is unchanged; no stderr note.
  - Rejected: always sending `semantic` (an older client would fail with exit 2); calling vector hits `keyword` for everyone (wrong for new consumers).
- D15 — `server::routes::search_response(&AppState, SearchQuery) -> Result<SearchResponse, ApiError>` is the ranking part of the search handler: validation, `search_hybrid` and the kind mapping. The `search` handler is `search_response` plus usage counting. web-view calls `search_response` to rank exactly like `ck search` without counting owner browsing as retrievals (Open items).
- D16 — Usage signals (R7):
  - What is counted: each record in the results of `GET /api/v1/search`; the record of `GET /api/v1/records/{id}`, only when the request carries `usage=true` (sent by `ck get`, not by the internal reads of `ck edit`, `confirm`, `restore`, `link`, scout §1); each record listed by `GET /api/v1/records/{id}/related`. A search with no result is logged with its query, scope, flags, device and time.
  - Counts collect in a `UsageBuffer` in `AppState`. They are flushed in one short transaction every 5 s, before `status` reads them, and at graceful shutdown. A failed flush puts them back.
  - Shutdown never cancels a flush: the flush task checks the server's shutdown signal only between flushes, like extraction-worker's job ticker. The server awaits the task, so a running flush finishes and restores its counts on failure. Then a final flush runs, tried up to 3 times 1 s apart.
  - Flushes run one at a time (an async lock held from `take` to the end of the write), so `status` waits for a periodic flush that has already taken the counts.
  - A replace-import resets the counts even when the server holds unflushed ones: the store keeps a usage generation that `import_histories` with `replace` bumps in its transaction. Each count carries the generation read before its retrieval, and a flush writes only counts of the current generation. Counts read before a replace are dropped; counts after it are kept. `ck import` is another process, so the generation lives in the database.
  - `zero_result_queries` keeps the newest 10 000 rows.
  - Rejected: a write transaction inside every search (a write lock and fsync per search, which contends with extraction applies and hurts R8); counting inside `search_hybrid` (web-view and eval would count).
- D17 — `StatusResponse` gains `embedding` (R3), `usage` (R7) and `process` (`VmRSS`/`VmHWM` of the server from `/proc/self/status`). `process` lets `ck bench run` read the server's peak resident memory from a client over the LAN (R8).
- D18 — Merge candidates (R4):
  - `similar::candidates` and `similar::job_candidates` gain `semantic: Option<&Semantic>`. Beside the keyword list (unchanged), they take vector neighbors: exact scope, status `unverified`/`confirmed`/`conflict`, cosine ≥ the floor, top 16. Both lists are fused by the same RRF. The equal-key group stays first, and the limit stays 5.
  - Without vectors the order is exactly today's, since `fuse(list, [])` keeps `list`.
  - `fill_job_findings` also embeds each finding once into a temp table, so `job_candidates` compares vectors without re-embedding.
  - The parameter is passed explicitly along the jobs.rs call path. markdown-export-import's `reset_record_work` passes `None`; on the server, extraction-worker's Final check then re-judges any finding whose hybrid set differs (D4 there).
  - Final check compares both candidate sets a decision was made against. Today it compares only the stored-record set, which is enough while earlier-finding candidates come from fixed findings. With vectors they also depend on the engine state: a Decide run without vectors (`reset_record_work`, or the engine not yet `ready`) can decide two reworded findings `New`, and a later Final check with vectors would not notice. So `Progress` also keeps, per finding, the earlier-finding candidates of its decision (`judged_earlier`), and Final check and the judge submit compare them like `judged_against`. With the engine in one state throughout, the sets are equal and nothing changes.
  - Rejected: a SQLite user function capturing the engine (hidden coupling); a process-global engine (tests run several stores in one process).
  - Amended by D28, D29, D30, D34 and D38: findings embed as passages, prepared per job outside the store lock; the floor comes from the embedder, and the fusion is D30's.
- D19 — Table classification (markdown-export-import D11):
  - `record_vectors` and `record_usage` are per-record derived data: they go in `RECORD_TABLES`, with FK `ON DELETE CASCADE`.
  - `embed_queue`, `zero_result_queries`, `usage_state` and `job_failure_events` are operational state, kept, with no FK.
- D23 — Job failure events (R8 certification): extraction-worker's per-job `failures` is a retry counter. It resets to 0 when an extract part succeeds and when the job completes, and the status lists are capped at 20 and leave out done jobs. So neither can tell `ck bench run` whether a job failed during the measurement. A separate server-wide counter, `job_failure_events.count`, grows by one in the same transaction as every job failure. `set_failed` is the single place a job becomes `failed` (every failure path calls it, including claim-time failures that the claimant never sees), so the increment goes there. Status exposes it as `jobs.failure_events`; the bench compares it before and after the searches. The retry counter is unchanged.
  - So `ck import --replace` clears vectors and usage counts, and the triggers queue every replaced and imported record; the server then re-embeds them (that plan's R6).
- D20 — Eval (R5, R6):
  - `eval/fixture.toml` and `eval/questions.toml` are versioned files in the repo, compiled into the binary.
  - The fixture loads into an in-memory store through `import_histories` (fixed IDs, statuses, scopes, windows, links and times) and is judged at its fixed `now`.
  - Both modes run: keyword-only is `Store::search`, hybrid is `Store::search_hybrid`.
  - Scoring: a question hits at k when its expected record is within the top k and no stale or wrong-scope record ranks above it.
  - The gate is R6, with "no worse" judged on hit@5 (the metric of parent AC8, where the gate comes from); hit@1 is reported.
  - The questions are fixed before the real model ever runs them. No ranking constant is tuned against them.
  - Amended by D29 and D30: after S11's stop, under the owner's decision, `RRF_K`, `VECTOR_WEIGHT` and e5's floor were chosen on TUNE with a HOLD guard. Nothing else is tuned and no question changed.
- D21 — Bench (R8, AC6):
  - `ck bench prepare` runs on the server host. It builds a separate bench database (the fixture plus seeded filler up to 50k records, bodies up to 2 KB, one long session) and a bench `server.toml` with no `[providers]`, so no real provider is ever called. It adds a `bench` device.
  - `ck bench run` runs on a client. It waits until embedding is `ready`, runs a canned extraction worker through the job API, times 200 sequential `ck search --json` processes drawn from the eval questions, and reads the server's peak resident memory from status. It reports p50, p95, max and memory, and whether the target was met.
  - Each search runs in a local directory whose Git remote gives the question's repo (or no remote for a global question), so the scope is the eval's, not the caller's. Timing starts only after the worker has claimed an extraction step.
  - The report separates the measurement from R8's conditions. "R8 conditions: met" needs at least 50 000 records, at least 200 searches, the pinned static model, no search error or keyword fallback, no worker error, at least one step submitted while timing, no failed job, and a job still pending or running when the searches end. A small or `test-hash` run is a smoke run: it measures and reports, but never certifies.
  - Amended by D35 and D32: the pinned model is multilingual-e5-small, and `bench run` waits up to 3 h for indexing.
- D22 — `test-hash` embedder, selected with `[embedding] model = "test-hash"`: a deterministic hashed bag of words (1024 dims), with optional `concepts` synonym groups that map words to one key. Library tests, binary tests and end-to-end use it; the real model is never needed in tests.

## Contracts

### C1 — Module layout
| Path | Holds |
|---|---|
| `Cargo.toml` (changed) | `unicode-normalization = "0.1.26"`, `unicode_categories = "0.1.1"` (C2) |
| `src/lib.rs` (changed) | `pub mod bench; pub mod embedding; pub mod eval;` |
| `src/embedding/mod.rs` (new) | `Embedding`, `Embedder`, `record_text`, `MAX_EMBED_CHARS`, `VECTOR_MIN_COSINE`, `EngineState`, `QueryVector`, `Semantic` (C4) |
| `src/embedding/wordpiece.rs` (new) | `WordPiece`, `normalize`, `pre_tokenize` (C4) |
| `src/embedding/static_model.rs` (new) | `StaticSpec`, `STATIC_MULTILINGUAL`, `StaticModel` (C4) |
| `src/embedding/test_hash.rs` (new) | `TestHash`, `TEST_HASH_DIMS` (C4) |
| `src/embedding/index.rs` (new) | `VectorIndex`, `IndexChange` (C4) |
| `src/embedding/install.rs` (new) | `ModelFile`, `STATIC_MULTILINGUAL_FILES`, `HF_BASE`, `installed`, `install_from_dir`, `download` (C4) |
| `src/embedding/sync.rs` (new) | `EMBED_BATCH`, `start` (the embedding thread), `drain`, `indexing_done` (C4) |
| `src/store/mod.rs` (changed) | `Store` gains `semantic: Option<Arc<Semantic>>`, `set_semantic`, `semantic()`; `pub mod hybrid; pub mod usage; pub mod vectors;` |
| `src/store/schema.rs` (changed) | the next migration appended (C3) |
| `src/store/search.rs` (changed, visibility only) | `REPO_BOOST`, `FILTER`, `SCOPE_RANK`, `RowTuple`, `ExactGroup`, `exact_group`, `row_tuple`, `build_hit`, `clean_snippet` become `pub(super)`; no body changes |
| `src/store/hybrid.rs` (new) | `SearchOutcome`, `Store::search_hybrid`, `fuse`, `RRF_K`, `FUSED_CANDIDATES`, `OR_TERM_MAX_DOCS` (C5) |
| `src/store/vectors.rs` (new) | `EmbedItem`, `Applied`, `EmbedRun`, `Store::{queue_missing_vectors, load_vectors, read_embed_batch, apply_embedded, embed_pending, embedding_pending}` (C5) |
| `src/store/usage.rs` (new) | `UsageDelta`, `ZeroResult`, `ZERO_RESULT_KEEP`, `Store::{usage_generation, record_usage, usage_status}` (C5) |
| `src/store/similar.rs` (changed) | `candidates`, `fill_job_findings`, `job_candidates` gain `semantic` (C5) |
| `src/store/jobs.rs` (changed) | `semantic` passed along the candidate path; `set_failed` counts a failure event; `jobs_status` fills `failure_events` (C5, D23) |
| `src/store/portable.rs` (changed) | `RECORD_TABLES` gains `"record_vectors", "record_usage"`; `reset_record_work`'s Decide call passes `None` and it clears `judged_earlier`; `import_histories` with `replace` bumps the usage generation (C5) |
| `src/extract/mod.rs` (changed) | `Progress.judged_earlier`, `Listed.earlier`, both serde-defaulted (C5) |
| `src/config.rs` (changed) | `EmbeddingModel`, `EmbeddingConfig`, `parse_embedding`, `load_embedding_config`, `default_model_dir`; `FileConfig` gains raw `embedding`; `ServerConfig` gains `embedding` (C6) |
| `src/api.rs` (changed) | `MatchKind::Semantic`; `SearchQuery.semantic`; `SearchResponse.{fallback, fallback_reason}`; `JobsStatus.failure_events`; `EmbeddingState`, `EmbeddingStatus`, `UsageItem`, `ZeroResultQuery`, `UsageStatus`, `ProcessStatus`; `StatusResponse.{embedding, usage, process}` (C7) |
| `src/server/mod.rs` (changed) | `AppState` gains `semantic: Arc<Semantic>`, `usage: Arc<UsageBuffer>`; `run` sets the store's engine, starts the embedding thread and the flush task, flushes at shutdown (C7) |
| `src/server/usage.rs` (new) | `UsageBuffer`, `UseKind`, `PendingUsage`, `FLUSH_EVERY`, `flush`, `spawn_flusher`, `final_flush` (C7) |
| `src/server/memory.rs` (new) | `process_memory() -> Option<ProcessStatus>` (C7) |
| `src/server/routes.rs` (changed) | `search_response` (new), `search` counts usage, `get_record` and `related` count usage, `status` adds `embedding`, `usage`, `process` (C7) |
| `src/client.rs` (changed) | `search` sends `semantic=true` when set; `retrieve_record` (new) (C7) |
| `src/cli/mod.rs` (changed) | `Command::Model`, `Command::Eval`, `Command::Bench` (C8) |
| `src/cli/eval_commands.rs` (new) | `model_install`, `eval`, `bench_prepare`, `bench_run` (C8) |
| `src/cli/read_commands.rs` (changed) | `search` sets `semantic: true`; `get` calls `retrieve_record`; `status` prints and serializes the new sections (C8) |
| `src/cli/output.rs` (changed) | `embedding_text`, `usage_text`, `process_text` (C8) |
| `src/eval/mod.rs` (new) | fixture and question parsing, `load_fixture`, `questions`, scoring, gate, `run`, `render` (C9) |
| `eval/fixture.toml`, `eval/questions.toml` (new) | the versioned eval data (C9) |
| `src/bench.rs` (new) | filler generator, `prepare`, `ScopeDirs`, `run`, `WorkerTally`, `tally`, percentiles, `r8_shortfalls`, `render` (C10) |
| `tests/common/mod.rs` (changed) | `spawn_serve`, `TestServer::terminate` (C11) |
| `tests/common/embedding.rs` (new) | `test_hash_config`, `wait_embedded` (C11) |
| `tests/embedding_cli.rs`, `tests/embedding_server.rs`, `tests/hybrid_search.rs`, `tests/usage.rs`, `tests/extraction_hybrid.rs`, `tests/eval_cli.rs`, `tests/bench_cli.rs` (new) | integration tests |
| `docs/json.md`, `README.md` (changed) | new JSON fields; model install, `[embedding]`, eval, bench, usage |

Amended by C12: `wordpiece.rs` and `static_model.rs` are removed; `unigram.rs` and `e5.rs` are added.

### C2 — Dependencies
| Crate | Spec | Step |
|---|---|---|
| unicode-normalization | `"0.1.26"` | S1 |
| unicode_categories | `"0.1.1"` | S1 |

No other new crate: `sha2` (already a dependency) hashes downloads; `ureq` with `rustls` (from extraction-worker) downloads; `serde_json` parses the safetensors header and `tokenizer.json`; `toml` parses the eval files.

Amended by C12: `ort` and `unicode-segmentation` are added; `unicode-normalization` and `unicode_categories` are removed.

### C3 — Schema (`MIGRATION_<next>`)
Appended to `schema::MIGRATIONS` after every migration on the branch (`MIGRATION_4` when extraction-worker's `MIGRATION_3` is the last). Earlier migrations are unchanged.

```sql
CREATE TABLE record_vectors (
    record_id TEXT PRIMARY KEY REFERENCES records (id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    dims INTEGER NOT NULL,
    scale REAL NOT NULL,
    vector BLOB NOT NULL,
    embedded_at TEXT NOT NULL
) STRICT;

CREATE TABLE embed_queue (
    record_id TEXT PRIMARY KEY
) STRICT, WITHOUT ROWID;

CREATE TRIGGER records_embed_insert AFTER INSERT ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT NEW.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = NEW.id); END;
CREATE TRIGGER records_embed_update AFTER UPDATE ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT NEW.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = NEW.id); END;
CREATE TRIGGER records_embed_delete AFTER DELETE ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT OLD.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = OLD.id); END;

INSERT OR IGNORE INTO embed_queue (record_id) SELECT id FROM records;

CREATE TABLE record_usage (
    record_id TEXT PRIMARY KEY REFERENCES records (id) ON DELETE CASCADE,
    search_hits INTEGER NOT NULL DEFAULT 0,
    gets INTEGER NOT NULL DEFAULT 0,
    related_hits INTEGER NOT NULL DEFAULT 0,
    first_used_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL
) STRICT;

CREATE TABLE zero_result_queries (
    seq INTEGER PRIMARY KEY,
    query TEXT NOT NULL,
    repo TEXT,
    all_repos INTEGER NOT NULL,
    history INTEGER NOT NULL,
    device TEXT NOT NULL,
    at TEXT NOT NULL
) STRICT;

CREATE TABLE usage_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL
) STRICT;
INSERT INTO usage_state (id, generation) VALUES (1, 0);

CREATE TABLE job_failure_events (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    count INTEGER NOT NULL
) STRICT;
INSERT INTO job_failure_events (id, count) VALUES (1, 0);
```
- `job_failure_events.count` only grows: one per job failure, server-wide (D23). It is never reset, also not by `ck import --replace`.
- The triggers insert with `WHERE NOT EXISTS`, never `INSERT OR IGNORE`. An outer statement's conflict policy overrides a trigger's: `UPDATE OR ROLLBACK records …` turns the trigger's `OR IGNORE` into a failing insert (checked with SQLite 3.45). The `NOT EXISTS` form never conflicts, so no current or future writer of `records` can fail on the queue.
- `vector` holds `dims` bytes of `i8` (two's complement). The unit vector ≈ `values × scale`. Times are RFC 3339 strings of a second-rounded `Timestamp`, as everywhere in the store.
- Classification (D19): `store::portable::RECORD_TABLES` becomes `&["links", "record_aliases", "records_fts", "record_versions", "records", "record_vectors", "record_usage"]`. The `every_table_is_classified` test's `KEPT_TABLES` gains `embed_queue`, `zero_result_queries`, `usage_state` and `job_failure_events`.
- Consolidation (roadmap row 7) may rely on `record_usage` and `zero_result_queries` as defined here. `seq` only grows, so "processed since the last run" is a `seq` watermark. `last_used_at` and `records.created_at` give "unused for N days".

### C4 — Embedding engine (`src/embedding/`)
Amended by C12: `Embedder` gains `embed_query` and `min_cosine`, `Semantic` gains `passage` and `min_cosine`, `wordpiece.rs` and `static_model.rs` are removed, and `install.rs` pins e5's files.

`mod.rs`:
- `pub const MAX_EMBED_CHARS: usize = 20_000; pub const VECTOR_MIN_COSINE: f32 = 0.10;`
- `#[derive(Clone, Debug, PartialEq)] pub struct Embedding { pub values: Vec<i8>, pub scale: f32 }`.
  - `from_f32(values: &[f32]) -> Option<Embedding>`: L2-normalize. `None` when the norm is 0 or not finite. Then `scale = max|x| / 127` and `values = round(x / scale)` clamped to ±127.
  - `cosine(&self, other) -> f32`: the dot product of the `i8` values accumulated in `i32`, times both scales. Written as a plain zip-map-sum over slices so LLVM vectorizes it. `0.0` when the lengths differ.
  - `to_blob(&self) -> Vec<u8>` and `from_blob(blob: &[u8], scale: f32, dims: usize) -> Option<Embedding>` (`None` on a length mismatch).
- `pub trait Embedder: Send + Sync { fn model_id(&self) -> &str; fn dims(&self) -> usize; fn embed(&self, text: &str) -> Option<Embedding>; }`. `None` means the text has no token.
- `pub fn record_text(title: &str, aliases: &str, body: &str) -> String` = `format!("{title}\n{aliases}\n{body}")` cut to `MAX_EMBED_CHARS` chars on a char boundary. `aliases` is the `\n`-joined list (`records_fts.aliases`).
- `#[derive(Clone, Debug, PartialEq)] pub enum EngineState { Disabled, Missing, Loading, Indexing, Ready, Failed(String) }`.
- `pub enum QueryVector { Vector(Embedding), NoTokens, NotReady(String) }`.
- `pub struct Semantic { model: String /* configured name */, state: Mutex<EngineState>, engine: RwLock<Option<Engine>> }`; `struct Engine { embedder: Arc<dyn Embedder>, index: VectorIndex }`. Locks recover from poisoning (`PoisonError::into_inner`). The embedding thread takes the index write lock only after its SQL transaction has committed, and never while holding the store's `Mutex`. Search takes the read lock inside `run_store`. So no lock order can cycle.
  - `new(model: &str, state: EngineState) -> Arc<Semantic>`; `with_embedder(embedder: Arc<dyn Embedder>) -> Arc<Semantic>`: state `Ready` with an empty index (eval and tests fill it with `Store::embed_pending`).
  - `install(&self, embedder, index: VectorIndex)`; `set_state(&self, EngineState)`; `state(&self) -> EngineState`; `embedder(&self) -> Option<Arc<dyn Embedder>>` (any state once installed); `indexed(&self) -> i64`.
  - `query(&self, text: &str) -> QueryVector`: `NotReady(self.reason())` unless `Ready`. Embedding runs inside `catch_unwind(AssertUnwindSafe(..))`. A panic sets `Failed("embedding panicked: <payload>")` and returns `NotReady`. `None` → `NoTokens`.
  - `nearest(&self, query: &Embedding, k: usize, accept: &dyn Fn(&str, Status, Option<Timestamp>) -> bool) -> Vec<(String, f32)>`: `index.nearest(query, k, VECTOR_MIN_COSINE, accept)`; empty when no engine. `accept` gets the scope, status and `valid_until` from the index.
  - `apply(&self, changes: &[IndexChange])`.
  - `reason(&self) -> String`, the fallback reasons:
    - `Disabled` → `embeddings are turned off (embedding model "none")`
    - `Missing` → `embedding model <name> is not installed; run ck model install on the server host`
    - `Loading` → `embedding model <name> is loading`
    - `Indexing` → `the embedding index is being built`
    - `Failed(e)` → `embedding model failed: <e>`
    - `Ready` → `` (unused)
  - `NoTokens` maps to `the query has no words the embedding model knows`.
  - `status(&self, pending: i64) -> api::EmbeddingStatus`: `model` is the installed embedder's `model_id`, else the configured name; `dims` is `Some` once an embedder is installed; `error` is `Some(e)` for `Failed(e)`.

`wordpiece.rs` (D2, scout §3):
- `pub fn normalize(text: &str) -> String`, in order:
  1. Drop `\0`, U+FFFD and chars whose `UnicodeCategories::is_other()` is true, except `\t \n \r`.
  2. Map `\t \n \r` and `char::is_whitespace` chars to `' '`.
  3. Surround each CJK ideograph (the eight ranges in scout §3) with spaces.
  4. NFD (`unicode_normalization::UnicodeNormalization::nfd`), then drop `is_mark_nonspacing` chars.
  5. Lowercase each char with `char::to_lowercase`. Never `str::to_lowercase`: its final-sigma rule differs from the reference.
- `pub fn pre_tokenize(normalized: &str) -> Vec<String>`: split on whitespace, which is removed. Each char that is `is_ascii_punctuation()` or `UnicodeCategories::is_punctuation()` becomes its own word.
- `pub struct WordPiece { vocab: HashMap<String, u32>, unk_id: u32, prefix: String, max_chars: usize }`.
  - `pub fn new(vocab: HashMap<String, u32>, unk_token: &str, prefix: &str, max_chars: usize) -> Result<WordPiece, String>`.
  - `pub fn from_tokenizer_json(text: &str, expected_vocab: usize) -> Result<WordPiece, String>` checks `normalizer.type == "BertNormalizer"` with `clean_text` true, `handle_chinese_chars` true, `strip_accents` null or true, and `lowercase` true; `pre_tokenizer.type == "BertPreTokenizer"`; and `model.type == "WordPiece"` with `unk_token` present in the vocab, `continuing_subword_prefix == "##"`, `max_input_chars_per_word == 100`, and `vocab` holding `expected_vocab` entries. Otherwise it fails with `unsupported tokenizer.json: <path> is <value>, expected <x>`. Text that is not JSON gives `tokenizer.json is not JSON: <error>`.
  - `pub fn ids(&self, text: &str) -> Vec<u32>`: normalize, pre-tokenize, then per word: more than `max_chars` chars → `unk_id`. Otherwise greedy longest prefix, with continuation pieces looked up as `prefix + piece`; any position without a match → one `unk_id` for the whole word.

`static_model.rs` (D1, D3):
- `pub struct StaticSpec { pub name: &'static str, pub revision: &'static str, pub rows: usize, pub full_dims: usize, pub dims: usize }`.
- `pub const STATIC_MULTILINGUAL: StaticSpec = StaticSpec { name: "static-similarity-mrl-multilingual-v1", revision: "b68f4122911bcffcd6e1f695f2d99cd6788972d8", rows: 105_879, full_dims: 1024, dims: 512 };`
- `pub struct StaticModel { model_id: String, tokenizer: WordPiece, dims: usize, row_scales: Vec<f32>, rows: Vec<i8> }`.
- `StaticModel::load(dir: &Path, spec: &StaticSpec) -> Result<StaticModel, String>`:
  - `tokenizer.json` → `WordPiece::from_tokenizer_json(text, spec.rows)`.
  - `model.safetensors`: an 8-byte little-endian header length `n` (at most 1 MiB), then `n` bytes of JSON. Besides an optional `__metadata__`, the JSON must hold exactly one tensor, `embedding.weight`, with `dtype "F32"`, `shape [rows, full_dims]` and `data_offsets [0, rows × full_dims × 4]`. The file length must be `8 + n + data`.
  - Rows are read through a 1 MiB `BufReader`, `full_dims × 4` bytes each. Per row, the first `dims` little-endian f32 values are kept: `scale = max|x| / 127`, or 0 with all-zero values when the row is all zeros.
  - Errors: `cannot read <path>: <io error>`; `<path>: unexpected safetensors header: <what>`.
- `model_id` = `"<name>@<first 7 chars of revision>/<dims>"`, e.g. `static-similarity-mrl-multilingual-v1@b68f412/512`.
- `embed`: `ids = tokenizer.ids(text)`; empty → `None`. Otherwise sum `rows[id × dims + d] as f32 × row_scales[id]` into an f32 accumulator, divide by the count, then `Embedding::from_f32`. `[UNK]` rows are included, as in the reference (sentence-transformers `StaticEmbedding`).

`test_hash.rs` (D22):
- `pub const TEST_HASH_DIMS: usize = 1024;` `pub struct TestHash { model_id: String, concept_of: HashMap<String, String> }`.
- `TestHash::new(concepts: &[Vec<String>])`: every word of a group maps to the group's first word, all lowercased. `model_id = format!("test-hash/{:016x}", fnv1a64(<groups' words joined by U+001F, groups joined by U+001E>))`.
- `embed`: words = split on non-alphanumeric chars, lowercased, non-empty; none → `None`. Each word's key = its concept or itself. `h = fnv1a64(key)`; add `+1.0` to slot `h % 1024`, or `-1.0` when `h >> 63 == 1`. Then `Embedding::from_f32` (`None` if every slot cancels).

`index.rs`:
- `pub enum IndexChange { Upsert { id: String, scope: String, status: Status, valid_until: Option<Timestamp>, embedding: Embedding }, Remove(String) }`.
- `pub struct VectorIndex { dims, ids: Vec<String>, slots: HashMap<String, usize>, scopes: Vec<u32>, scope_names: Vec<String>, scope_ids: HashMap<String, u32>, statuses: Vec<Status>, valid_untils: Vec<Option<Timestamp>>, scales: Vec<f32>, values: Vec<i8> /* slot × dims */ }`.
  - `new(dims)`; `upsert(&mut self, id, scope, status, valid_until, &Embedding)`: replace in place, or push. An embedding of the wrong length is ignored.
  - `remove(&mut self, id)`: swap-remove, fixing the moved slot.
  - `len()`; `apply(&mut self, &[IndexChange])`.
  - `nearest(&self, query, k, min_cosine, accept: &dyn Fn(&str, Status, Option<Timestamp>) -> bool) -> Vec<(String, f32)>`: scan every slot that `accept`s and has cosine ≥ `min_cosine`; return the top k by cosine descending, then id ascending.

`install.rs` (D4):
- `pub struct ModelFile { pub name: &'static str, pub url_path: &'static str, pub size: u64, pub sha256: &'static str }`; `pub const HF_BASE: &str = "https://huggingface.co";`.
- `pub const STATIC_MULTILINGUAL_FILES: [ModelFile; 2]`, from scout §3:
  - `tokenizer.json`: 2 563 370 bytes, `11aaf894…6edd216`.
  - `model.safetensors`: 433 680 480 bytes, `8245ab78…d9ba00`.
  - Each `url_path` is `/sentence-transformers/static-similarity-mrl-multilingual-v1/resolve/b68f4122911bcffcd6e1f695f2d99cd6788972d8/0_StaticEmbedding/<name>`.
- `pub fn installed(dir: &Path, files: &[ModelFile]) -> bool`: every file exists with its size.
- `pub fn install_from_dir(source: &Path, dir: &Path, files: &[ModelFile], report: &mut dyn FnMut(String)) -> Result<(), String>` and `pub fn download(base_url: &str, dir: &Path, files: &[ModelFile], report: &mut dyn FnMut(String)) -> Result<(), String>`.
  - Both create `dir` (recursive).
  - Per file: when `<dir>/<name>` already has the right size and sha256, report `<name>: already installed` and skip it. Otherwise stream into `<dir>/<name>.part` while hashing with `sha2::Sha256`, stopping as soon as more than `size` bytes arrive. Wrong size or hash: remove the `.part` and fail with `<name>: <got size/sha> does not match the pinned <size/sha>; nothing was installed for this file`. Then `fs::rename` it into place and report `<name>: installed (<MB>, sha256 verified)`.
- `download` uses its own `ureq` agent: rustls, redirects followed (the model answers `302` with an absolute URL and the tokenizer `307` with a relative one; scout §3), `timeout_connect` 30 s, `timeout_recv_response` 60 s, and `User-Agent: ck/<version>`. It reads the body with the size limit raised to `size + 1`, since ureq's default 10 MiB limit would stop the 434 MB file. A non-200 status fails with `<name>: HTTP <status> from <url>`.

`sync.rs` (D8, D9):
- `pub const EMBED_BATCH: usize = 256;`
- `pub fn start(db: PathBuf, config: EmbeddingConfig, semantic: Arc<Semantic>, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()>`, a thread named `ck-embedding`:
  1. Choose the embedder:
     - `None` → state `Disabled`, the thread ends.
     - `TestHash { concepts }` → `TestHash::new`.
     - `StaticMultilingual`, when `!installed(dir, &STATIC_MULTILINGUAL_FILES)` → state `Missing`; stderr `ck serve: embedding model <name> is not installed in <dir>; run ck model install`; the thread ends.
     - Otherwise state `Loading`, then `StaticModel::load` (an `Err` → `Failed(e)` plus a stderr line; the thread ends).
  2. `Store::open(&db)`, then `queue_missing_vectors(model_id)`, then `load_vectors(model_id, dims)` → `semantic.install(embedder, index)`, then state `Indexing`. A store error → `Failed("cannot open the store for embedding: <e>")`.
  3. `drain(&mut store, &semantic, &stop)`.
- `pub fn drain(store: &mut Store, semantic: &Semantic, stop: &AtomicBool)`, the loop, until `stop`: `run = store.embed_pending(semantic, EMBED_BATCH)`.
  - `Ok(EmbedRun::Panicked(e))` → `embed_pending` has set `Failed`; stderr `ck serve: embedding: <e>`; return (the thread ends).
  - `Ok(EmbedRun::Applied { read, kept })`: when the state is `Indexing` and `indexing_done(read, kept, EMBED_BATCH)` → state `Ready`. When `read == 0` → sleep 500 ms (in 100 ms slices checking `stop`).
  - `Ok(EmbedRun::NoEmbedder)` → return.
  - `Err(StoreError::Busy)` → sleep 1 s.
  - Any other `Err` → stderr `ck serve: embedding: <e>`, sleep 5 s.
- `pub fn indexing_done(read: usize, kept: usize, batch: usize) -> bool` = `read < batch && kept == 0`. A short batch alone does not prove the backlog is in the index: a record whose text changed during embedding stays queued (`kept`), and the next pass embeds it before `Ready`. Records written after that read are ordinary write lag, which D10's re-check keeps safe.
- `start` and the tests call `drain`, so tests can drive it with their own embedder on a file store.
- The thread is not joined at shutdown: `stop` is set, and a half-done batch leaves its queue rows for the next start.

### C5 — Store API
`src/store/mod.rs`: `Store { conn, semantic: Option<Arc<Semantic>> }`. `open`/`open_in_memory` set `None`. `pub fn set_semantic(&mut self, semantic: Arc<Semantic>)`; `pub fn semantic(&self) -> Option<&Arc<Semantic>>`.

`src/store/vectors.rs`, `impl Store`:
- `queue_missing_vectors(&mut self, model_id: &str) -> Result<i64, StoreError>` runs `INSERT OR IGNORE INTO embed_queue (record_id) SELECT r.id FROM records r WHERE NOT EXISTS (SELECT 1 FROM record_vectors v WHERE v.record_id = r.id AND v.model = ?1)` and returns the rows inserted.
- `load_vectors(&mut self, model_id: &str, dims: usize) -> Result<VectorIndex, StoreError>` reads `SELECT v.record_id, r.scope, r.status, r.valid_until, v.scale, v.vector FROM record_vectors v JOIN records r ON r.id = v.record_id WHERE v.model = ?1 AND v.dims = ?2`. A blob of the wrong length is skipped and its id queued.
- `pub struct EmbedItem { pub id: String, pub text: Option<String> /* None: no such record */ }`.
- `read_embed_batch(&self, limit: usize) -> Result<Vec<EmbedItem>, StoreError>` reads `SELECT q.record_id, f.title, f.aliases, f.body FROM embed_queue q LEFT JOIN records r ON r.id = q.record_id LEFT JOIN records_fts f ON f.rowid = r.seq ORDER BY q.record_id LIMIT ?1`. The text is `record_text(..)` when the record exists.
- `pub struct Applied { pub changes: Vec<IndexChange>, pub kept: usize }`.
- `apply_embedded(&mut self, model_id: &str, dims: usize, items: &[(EmbedItem, Option<Embedding>)], now: Timestamp) -> Result<Applied, StoreError>`: one transaction. In `items`, `None` means the text has no token (never a failure: a failed batch is never applied). Per item, it re-reads the record's scope, status, `valid_until` and `record_text`:
  - The record is gone → `DELETE` its `record_vectors` and `embed_queue` rows; `Remove(id)`.
  - The record exists, but the item's text is `None` (an import re-created it after the read) or differs from the current text → leave everything and count it in `kept`; the next batch takes it again.
  - The text is equal and there is an embedding → upsert `record_vectors` (`ON CONFLICT(record_id) DO UPDATE` of model, dims, scale, vector, `embedded_at`) and delete the queue row; `Upsert { id, scope, status, valid_until, embedding }`.
  - The text is equal and there is no embedding (no token) → delete the vector and queue rows; `Remove(id)`.
- `pub enum EmbedRun { NoEmbedder, Applied { read: usize, kept: usize }, Panicked(String) }`.
- `embed_pending(&mut self, semantic: &Semantic, limit: usize) -> Result<EmbedRun, StoreError>`:
  1. No embedder installed → `NoEmbedder`. Otherwise read the batch.
  2. Embed each text outside any transaction, each call inside `catch_unwind(AssertUnwindSafe(..))`. On the first panic: `semantic.set_state(Failed("embedding panicked: <payload>"))` and return `Panicked(<that text>)` without applying anything. Queue rows and stored vectors stay as they were.
  3. `apply_embedded` with the embedder's id and dims, then `semantic.apply(&applied.changes)`.
  4. Return `Applied { read: <items read>, kept: applied.kept }`.
- `embedding_pending(&self) -> Result<i64, StoreError>`: `SELECT COUNT(*) FROM embed_queue`.

`src/store/hybrid.rs`:
- `pub const RRF_K: f64 = 60.0; pub const FUSED_CANDIDATES: usize = 50; pub const OR_TERM_MAX_DOCS: i64 = 1_000;` (Amended by D30: `RRF_K = 20.0` and `VECTOR_WEIGHT = 2.0`.)
- `pub struct SearchOutcome { pub hits: Vec<SearchHit>, pub fallback: Option<String> }`.
- `pub fn fuse<T: Clone + Eq + Hash + Ord>(keyword: &[T], vector: &[T]) -> Vec<T>`: RRF with `RRF_K` and 1-based ranks; order by score descending, then keyword rank (absent last), then the item.
- `impl Store { pub fn search_hybrid(&self, params: &SearchParams, now: Timestamp) -> Result<SearchOutcome, StoreError> }`:
  1. `let _snapshot = self.read_snapshot()?` (markdown-export-import's deferred read transaction), held to the end of the call. Every SQL read below, the fallback's included, sees one snapshot. A replace-import commits from another process, and `records.seq` values are reused after its delete, so without the snapshot a later per-hit query could read another record under an accepted hit's `seq`.
  2. Exact groups: the same calls and limits as `Store::search` (`exact_group` for Id, Title, Alias with `seen`). Their reads fix the snapshot (SQLite fixes it at the first read after `BEGIN DEFERRED`).
     - Then the fallback check: no engine (reason `no embedding engine is attached to this store`), or `semantic.query(trimmed query)` is `NotReady(reason)` or `NoTokens` → return `SearchOutcome { hits: self.search(params)?, fallback: Some(reason) }`. `Store::search` opens no transaction, so it runs inside the snapshot and its output is core's.
     - When the exact groups fill `limit`, return them with `fallback: None`. `room = limit − exact hits`.
  3. `enum Freshness { Current, Stale }` (private). Its SQL condition, with `?now` bound to `now.to_string()`:
     - Current: `r.status IN ('unverified', 'confirmed', 'conflict') AND (r.valid_until IS NULL OR julianday(r.valid_until) >= julianday(?now))`.
     - Stale: `NOT (<current>)`.
     - `julianday` compares instants, not text, so the order holds for any RFC 3339 form a writer stores (a `Z` suffix, an offset or sub-second digits).
     - Its Rust test on index metadata and fetched rows is the same rule: `matches!(status, Unverified | Confirmed | Conflict) && valid_until.is_none_or(|until| until >= now)`.
  4. `group_candidates(params, &terms, freshness, now, OR_TERM_MAX_DOCS) -> Vec<Candidate>` (private; the max is a parameter so tests can lower it), for one group:
     - Keyword list: the AND expression is ranked with core's `ORDER BY`, but `SELECT r.id` only, with `{FILTER} AND <freshness condition>`, `LIMIT 50`. Then, when it found fewer than 50 and `terms.len() >= 2`: drop every term for which `SELECT COUNT(*) FROM (SELECT 1 FROM records_fts WHERE records_fts MATCH ?1 LIMIT ?2)` with `?2 = max + 1` returns more than `max` (counted once per search, shared by both groups). When any term is left, rank the OR of the rest the same way, `LIMIT 50`, appending unseen ids. Each id remembers the expression that found it.
     - Vector list: `semantic.nearest(&q, 50, accept)`, where `accept(scope, status, valid_until) = (scope == "global" || Some(scope) == params.repo.as_deref() || params.all_repos) && (params.history || status != Archived) && <freshness test>`.
     - Exact ids are excluded from both lists. `fuse(keyword ids, vector ids)`.
     - Fetch each fused id with one prepared statement: `SELECT r.id, r.version, r.status, r.scope, r.kind, r.title, fts.body, r.valid_from, r.valid_until, r.seq FROM records r JOIN records_fts fts ON fts.rowid = r.seq WHERE r.id = ?1 AND {FILTER}` (params id, repo, all_repos, history). No row → dropped (D10). A row of the other group is set aside for that group.
  5. Run the current pass. When its current rows are fewer than `room`, run the stale pass. Order: the current pass's current rows, then the stale pass's current rows (index metadata that lagged a restore), then the stale pass's stale rows, then the current pass's stale rows (metadata that lagged a supersede or expiry).
     - Every id appears once. `seen` holds the exact ids and every id the current pass fused (set-aside rows included). The stale pass leaves `seen` ids out of both its lists before fusing, so its budgets go to new records.
     - When the stale keyword list finds an id that the current pass found only by vector, that candidate takes the keyword expression, so it reports `keyword` with an FTS snippet, as it would without the lag. (A keyword list always uses the authoritative freshness, so this happens only when the index lags.)
     - `room` counts unique candidates.
  6. Take `room` candidates.
     - A hit from the keyword list gets `MatchKind::Keyword` and the snippet `SELECT snippet(records_fts, 2, '', '', '…', 16) FROM records_fts WHERE records_fts MATCH ?1 AND rowid = ?2` with its expression, then `clean_snippet`.
     - A vector-only hit gets `MatchKind::Semantic` and `clean_snippet(body)`, as the exact groups do.
  7. Return `SearchOutcome { hits: exact ++ taken, fallback: None }`.
  - Cost: with a full current group (the usual case at 50k) one group runs: the same queries as before, plus the freshness condition. A stale pass adds one more id-only query per tier and one more index scan (a few ms at 50k).

`src/store/usage.rs`:
- `pub fn usage_generation(&self) -> Result<i64, StoreError>`: `SELECT generation FROM usage_state WHERE id = 1`.
- `pub struct UsageDelta { pub generation: i64, pub search_hits: i64, pub gets: i64, pub related_hits: i64, pub last_used_at: Timestamp }`; `pub struct ZeroResult { pub query: String, pub repo: Option<String>, pub all_repos: bool, pub history: bool, pub device: String, pub at: Timestamp }`; `pub const ZERO_RESULT_KEEP: i64 = 10_000;`.
- `record_usage(&mut self, records: &BTreeMap<String, UsageDelta>, zero: &[ZeroResult]) -> Result<(), StoreError>`, one IMMEDIATE transaction:
  - Read the generation first; a delta of another generation is skipped (it was counted before a replace-import).
- `import_histories` with `replace` (markdown-export-import, `src/store/portable.rs`) runs `UPDATE usage_state SET generation = generation + 1` in its transaction, right after clearing `RECORD_TABLES`.
  - Per record: `INSERT INTO record_usage (record_id, search_hits, gets, related_hits, first_used_at, last_used_at) SELECT ?1, ?2, ?3, ?4, ?5, ?5 WHERE EXISTS (SELECT 1 FROM records WHERE id = ?1) ON CONFLICT(record_id) DO UPDATE SET search_hits = search_hits + excluded.search_hits, gets = gets + excluded.gets, related_hits = related_hits + excluded.related_hits, last_used_at = max(last_used_at, excluded.last_used_at)`. A record deleted meanwhile is skipped.
  - Insert the zero-result rows, then `DELETE FROM zero_result_queries WHERE seq <= (SELECT MAX(seq) FROM zero_result_queries) - 10000`.
- `usage_status(&self, limit: usize) -> Result<UsageStatus, StoreError>`:
  - `most_used`: `record_usage` joined with `records`, by `search_hits + gets + related_hits` descending, then `last_used_at` descending, then id.
  - `unused`: records with status `unverified`, `confirmed` or `conflict`, left-joined with `record_usage`, by `COALESCE(last_used_at, created_at)` ascending, then id. So never-used old records come first.
  - `zero_result_queries`: the newest `limit` rows by `seq` descending.

`src/store/similar.rs` (D18):
- `candidates(conn: &Connection, semantic: Option<&Semantic>, scope: &str, query: &CandidateQuery, limit: usize)`:
  1. The exact group, unchanged.
  2. The keyword ids from the existing FTS query (`LIMIT 16`), without exact ids.
  3. When `semantic` gives `QueryVector::Vector(q)` for `record_text(title, aliases.join("\n"), body)`: `nearest(&q, 16, |s, status, _| s == scope && status is Unverified | Confirmed | Conflict)`, without exact ids.
  4. Order = exact ++ `fuse(keyword, vector)`.
  5. Load in that order, keeping only records whose loaded scope equals `scope` and whose status is one of the three; stop at `limit`.
- `fill_job_findings(conn, semantic: Option<&Semantic>, findings)` also runs `CREATE TEMP TABLE IF NOT EXISTS job_finding_vectors (idx INTEGER PRIMARY KEY, scale REAL NOT NULL, vector BLOB NOT NULL)` and `DELETE FROM temp.job_finding_vectors`. When `semantic` is ready, it inserts one row per finding that has an embedding.
- `job_candidates(conn, semantic: Option<&Semantic>, findings, index, limit)`:
  1. The equal-key group and the keyword list, unchanged.
  2. When `semantic` is ready and finding `index` has a row, the vector list is the earlier rows (`idx < index`) with cosine ≥ `VECTOR_MIN_COSINE`, by cosine descending then `idx`, top 16.
  3. Order = equal-key ++ `fuse(keyword, vector)`, truncated to `limit`.

`src/store/jobs.rs`:
- Every function on the path from `Store::claim_step` and `Store::submit_step` to `candidates`, `fill_job_findings` or `job_candidates` gains `semantic: Option<&Semantic>` as its second parameter and passes it on. On the extraction-worker branch (scout §2 at `889ff1d`, unchanged at `54c87e3`) these are `candidate_records`, `build_judge_items`, `decide`, `final_check`, `claim_attempt`, `submit_extract`, `submit_judge`. The builder follows the merged code's actual path.
- Earlier-finding snapshot (D18), in `src/extract/mod.rs` and `jobs.rs`:
  - `Progress` gains `pub judged_earlier: Vec<Option<Vec<usize>>>` (the struct is already `#[serde(default)]`, so stored progress without it reads as an empty vector).
  - `Progress::align_snapshots(&mut self)`: `judged_earlier.resize(findings.len(), None)`, so progress stored before this version gets one `None` per existing finding. It runs wherever progress is deserialized: `jobs.rs` `progress_of` and `reset_record_work`. Every later index into `judged_earlier` is then in bounds.
  - Wherever a finding is pushed with `judged_against.push(None)`, `judged_earlier.push(None)` follows. Wherever an entry of `judged_against` is set or cleared, the same index of `judged_earlier` is too (Decide, the judge submit, the redo path, `reset_record_work`).
  - `Listed` gains `#[serde(default)] pub earlier: Vec<usize>`: `build_judge_items`' `job_candidates` result for that finding, before retarget offers are added.
  - `decide`: with a decision, `judged_earlier[index] = Some(earlier)` (the `job_candidates` result it used).
  - `submit_judge`: calls `fill_job_findings` first, then `job_candidates` per listed finding. A finding whose result differs from `listed.earlier` stays undecided, like a changed `listed.set`. Otherwise `judged_earlier[index] = Some(listed.earlier)`.
  - `final_check`: after its `fill_job_findings`, per decided finding, `job_candidates(conn, semantic, findings, index, CANDIDATE_LIMIT)` is compared with `judged_earlier[index].unwrap_or_default()`. A difference clears the decision and counts as stale, like a changed record set (same `rejudges` count and limit).
  - An entry missing from progress stored before this version reads as empty, so an in-flight job re-judges a decided finding only when it now has earlier-finding candidates; that happens once.
- `claim_step`/`submit_step` pass `self.semantic.as_deref()`; clone the `Arc` first when the borrow checker needs it.
- Failure events (D23): `set_failed` also runs `UPDATE job_failure_events SET count = count + 1 WHERE id = 1` on the connection it is given, so the increment commits or rolls back with the failure. At `9b76baa` every path that makes a job `failed` goes through `set_failed` (`apply_outcome`, the oversized-output and invalid-output submit paths, the claim-time judge budget check through `apply_outcome`, "no part is planned"); the builder confirms this with `grep -n "state = 'failed'" src/store/jobs.rs` (only `set_failed`'s own `UPDATE` and the retry query that reads failed jobs). `jobs_status` reads the counter into `JobsStatus.failure_events`. The per-job `failures` column and its resets are unchanged.
- Their unit tests pass `None`. Tests that build a decided `Progress` by hand also set `judged_earlier` to the `job_candidates` result, so Final check sees no change; that is a fixture update, not a behavior change.

### C6 — Configuration (`src/config.rs`)
Amended by D32: the default model is `multilingual-e5-small` (`EmbeddingModel::E5Small`).

```toml
# server.toml
[embedding]
model = "static-similarity-mrl-multilingual-v1"   # default; "none" turns embeddings off; "test-hash" is for tests
# dir = "/srv/ck/models/static-similarity-mrl-multilingual-v1"   # default: <data dir>/ck/models/<model>
# concepts = [["ship", "deploy", "release"]]       # test-hash only: words that share one vector key
```
- `pub enum EmbeddingModel { None, StaticMultilingual, TestHash { concepts: Vec<Vec<String>> } }`; `pub struct EmbeddingConfig { pub model: EmbeddingModel, pub dir: PathBuf }` (`dir` is used only by `StaticMultilingual`).
- `pub fn default_model_dir(name: &str, xdg_data_home: Option<&str>, home: Option<&str>) -> Result<PathBuf, String>`: `$XDG_DATA_HOME/ck/models/<name>`, else `~/.local/share/ck/models/<name>`. The error text matches `default_db_path`'s.
- `pub fn parse_embedding(table: Option<&toml::Table>, path: &Path, xdg_data_home, home) -> Result<EmbeddingConfig, String>`:
  - A `deny_unknown_fields` struct `{ model: Option<String>, dir: Option<String>, concepts: Option<Vec<Vec<String>>> }`.
  - Unknown model → `invalid [embedding] in <path>: unknown model "<x>"; use static-similarity-mrl-multilingual-v1, none or test-hash`.
  - `concepts` with another model → `… concepts are only for test-hash`.
  - `dir` must be absolute.
  - No table → the default model with its default dir.
- `FileConfig` gains `#[serde(default)] embedding: Option<toml::Table>`, kept raw so `ck device add` (`resolve_db_path`) does not validate it, as extraction-worker does for `[providers]`/`[jobs]`.
- `load_server_config` validates it. `ServerConfig` gains `pub embedding: EmbeddingConfig`.
- `pub fn load_embedding_config(config_path: Option<&Path>, xdg_config_home, home, xdg_data_home) -> Result<EmbeddingConfig, String>` reads only `[embedding]` from the server config. A missing default file gives the defaults; a missing `--config` file is an error, as for `serve`. Used by `ck model install`, `ck eval` and `ck bench prepare`.

### C7 — Wire types and server
`src/api.rs` (every new field is serde-defaulted; Option serializes as `null`):
- `MatchKind` gains `Semantic` (`"semantic"`).
- `SearchQuery` gains `#[serde(default)] pub semantic: bool`.
- `SearchResponse` gains `#[serde(default = "predates_hybrid")] pub fallback: bool` (default `true`) and `#[serde(default = "predates_hybrid_reason")] pub fallback_reason: Option<String>` (default `Some("the server predates hybrid search")`).
- `#[serde(rename_all = "snake_case")] pub enum EmbeddingState { Disabled, Missing, Loading, Indexing, Ready, Failed }`.
- `pub struct EmbeddingStatus { pub model: String, pub state: EmbeddingState, pub error: Option<String>, pub dims: Option<usize>, pub indexed: i64, pub pending: i64 }`.
- `pub struct UsageItem { pub id: String, pub title: String, pub status: Status, pub scope: String, pub search_hits: i64, pub gets: i64, pub related_hits: i64, pub last_used_at: Option<Timestamp>, pub created_at: Timestamp }`.
- `pub struct ZeroResultQuery { pub query: String, pub repo: Option<String>, pub all_repos: bool, pub history: bool, pub device: String, pub at: Timestamp }`.
- `#[derive(Default)] pub struct UsageStatus { pub most_used: Vec<UsageItem>, pub unused: Vec<UsageItem>, pub zero_result_queries: Vec<ZeroResultQuery> }`.
- `pub struct ProcessStatus { pub rss_bytes: u64, pub peak_rss_bytes: u64 }`.
- extraction-worker's `JobsStatus` gains `#[serde(default)] pub failure_events: i64` (D23; an older server's status reads as 0, and `ck bench run` refuses it, C10 step 2).
- `StatusResponse` gains `#[serde(default)] pub embedding: Option<EmbeddingStatus>`, `#[serde(default)] pub usage: Option<UsageStatus>`, `#[serde(default)] pub process: Option<ProcessStatus>`.

`src/server/usage.rs`:
- `pub enum UseKind { Search, Get, Related }`; `#[derive(Default)] pub struct PendingUsage { pub records: BTreeMap<String, UsageDelta>, pub zero: Vec<ZeroResult> }`.
- `pub struct UsageBuffer { pending: Mutex<PendingUsage> }`:
  - `new()`; `count<'a>(&self, ids: impl IntoIterator<Item = &'a str>, kind: UseKind, at: Timestamp, generation: i64)`. Per id: no pending delta, or one of an older generation → a new delta of this generation; the same generation → add; a pending delta of a newer generation → this count is dropped.
  - `restore` uses the same rule per id.
  - `flushing: tokio::sync::Mutex<()>`, the flush lock.
  - `zero_result(&self, entry: ZeroResult)`: keeps at most 1 000 pending entries, dropping the oldest.
  - `take(&self) -> PendingUsage`; `restore(&self, pending: PendingUsage)`: merges the counts back and puts the zero-result entries in front.
  - `pending_counts(&self) -> (usize, usize)`: records and zero-result entries waiting; used by `final_flush`'s message and by tests.
- `pub const FLUSH_EVERY: Duration = Duration::from_secs(5);`
- `pub async fn flush(state: &AppState) -> Result<(), ApiError>`: lock `flushing` (held to the end), then `take`; an empty take → `Ok`; otherwise `run_store(record_usage)`. On `Err`, `restore`, then return the error.
- `pub fn spawn_flusher(state: AppState, every: Duration, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()>`: `loop { select! { _ = shutdown.changed() => break, _ = sleep(every) => {} }; flush(&state).await }`. The flush is outside the `select!`, so shutdown never cancels one that is running. A failed flush is reported on stderr once per failure streak (`ck serve: usage counts not saved yet: <e>`).
- `pub async fn final_flush(state: &AppState)`: up to 3 tries of `flush`, 1 s apart, while it fails. After the third failure: stderr `ck serve: <n> usage counts and <m> zero-result searches were not saved: <e>`.

`src/server/memory.rs`: `pub fn process_memory() -> Option<ProcessStatus>` parses the `VmRSS:` and `VmHWM:` lines (kB) of `/proc/self/status`, else `None`.

`src/server/mod.rs`:
- `AppState` gains `pub semantic: Arc<Semantic>` and `pub usage: Arc<UsageBuffer>`.
- `run`:
  - Create `Semantic::new(name, initial)` from `config.embedding`, where `initial` is `Disabled` for `model = "none"` and `Loading` otherwise. Call `store.set_semantic(semantic.clone())` before the store goes into its `Mutex`, then `embedding::sync::start(config.db.clone(), config.embedding.clone(), semantic.clone(), stop.clone())`.
  - `let flusher = usage::spawn_flusher(state.clone(), FLUSH_EVERY, shutdown_rx.clone())`, on the server's existing shutdown `watch` channel.
  - After the listener tasks end: set `stop`, `flusher.await` (a running flush finishes, and restores its counts if it failed), then `usage::final_flush(&state).await`.
- No new route; the router's route list is not reordered.

`src/server/routes.rs`:
- `pub async fn search_response(state: &AppState, query: SearchQuery) -> Result<SearchResponse, ApiError>` holds the existing validation (`q`, `repo`, `limit`), then `run_store(move |s| s.search_hybrid(&params, model::now()))`. When `!query.semantic`, each `MatchKind::Semantic` becomes `Keyword`. It returns `SearchResponse { query, repo, all_repos, history, results, fallback: outcome.fallback.is_some(), fallback_reason: outcome.fallback }`.
- Counting handlers read `run_store(usage_generation)` before their read, so a replace committed in between drops the count rather than moving it to the new record.
- `search(State, Extension(device), Query(query))` reads the generation, calls `search_response`, then `state.usage.count(result ids, UseKind::Search, now, generation)`. When the results are empty it calls `state.usage.zero_result(ZeroResult { query: response.query, repo, all_repos, history, device: device.name, at: now })`.
- `VersionQuery` gains `#[serde(default)] usage: bool`. When `usage` is set, `get_record` reads the generation first and counts `UseKind::Get` for the record when it exists.
- `related` reads the generation first and counts `UseKind::Related` for each listed record.
- `status`:
  1. `usage::flush(&state).await` first. A failure only keeps the counts for the next flush; status still answers.
  2. Then the existing reads.
  3. Then `pending = run_store(embedding_pending)`, `embedding: Some(state.semantic.status(pending))`, `usage: Some(run_store(usage_status(5)))`, `process: process_memory()`.

`src/client.rs`:
- `search` adds `("semantic", "true")` when `query.semantic`.
- `pub fn retrieve_record(&self, id: &str, version: Option<i64>) -> Result<RecordView, ClientError>` is `get_record` plus `usage=true`.

### C8 — CLI
```
ck model install [--from <dir>] [--config <server.toml>]
ck eval [--config <server.toml>]
ck bench prepare --dir <dir> --listen <addr> [--records <n>] [--config <server.toml>]
ck bench run [--searches <n>] [--step-secs <s>]
```
- `Command::Model { command: ModelCommand::Install { from: Option<PathBuf>, config: Option<PathBuf> } }`, `Command::Eval { config: Option<PathBuf> }`, `Command::Bench { command: BenchCommand::{Prepare { dir: PathBuf, listen: String, records: usize /* default 50 000 */, config: Option<PathBuf> }, Run { searches: usize /* default 200 */, step_secs: u64 /* default 2 */ }} }`. They are appended to `Command` and to `run()`'s match; existing variants are untouched.
- `model install`:
  - `load_embedding_config`. A model other than `StaticMultilingual` → exit 2 `nothing to install for embedding model <name>`.
  - With `--from`: `install_from_dir`; else `download(HF_BASE, ..)`. Report lines go to stderr.
  - Exit 0 then prints `installed <name> in <dir>; restart ck serve to load it`. Any error → exit 2.
- `eval`:
  - `load_embedding_config`, then build the embedder: static → `StaticModel::load` (missing files → exit 2 `embedding model <name> is not installed in <dir>; run ck model install`); test-hash → `TestHash::new`; none → exit 2 `ck eval needs an embedding model; the server config turns embeddings off`.
  - `eval::run`, then print `eval::render`. Exit 0 when the gate passes, 1 when it fails, 2 on error.
- `bench prepare` and `bench run`: C10. `bench run` uses `client_from_env()`.
- `ck get` calls `client.retrieve_record`. `ck search` builds `SearchQuery { .., semantic: true }`.
- `ck status`:
  - Text: after the lines it prints today (core, collection and extraction-worker's jobs text), it prints `embedding_text`, `usage_text` and `process_text`, each only when the field is `Some`.
  - `--json` adds the keys `embedding`, `usage`, `process` to the hand-built object.
- `output.rs`:
  - `embedding_text(&EmbeddingStatus) -> String`: `embedding: <model> <state>; <indexed> indexed, <pending> pending`. `missing` adds ` — run ck model install on the server host`; `failed` adds `: <error>`.
  - `usage_text(&UsageStatus) -> String`:
    - `most used:` then one line per item, `  <id> <title> — <s> search, <g> get, <r> related; last <last_used_at>`; or `most used: none yet`.
    - `unused:` then one line per item, `  <id> <title> — never used, added <created_at>` or `— last used <last_used_at>`.
    - `zero-result searches:` then one line per entry, `  "<query>" <scope> by <device> at <at>`, where scope is `in <repo>`, `global only` or `all repos`, plus ` with history`; or `zero-result searches: none`.
  - `process_text(&ProcessStatus) -> String`: `server memory: <rss> MB resident, peak <peak> MB` (MiB, one decimal).

### C9 — Eval (`src/eval/mod.rs`, `eval/`)
`eval/fixture.toml`:
```toml
version = 1
now = "2026-12-08T00:00:00Z"            # the eval's clock: validity windows are judged against it

[[records]]
id = "e0dep10y01"                       # 10 chars of the ID alphabet (ids::is_valid_id)
kind = "decision"
title = "Widgets deploys run on Mondays"
body = "Production deploys of the widgets service run on Mondays, not Fridays, ..."
aliases = ["deploy day"]                # optional
scope = "github.com/acme/widgets"       # or "global"
status = "confirmed"                    # unverified | confirmed | outdated | conflict | archived
valid_from = "2026-03-01"               # optional, model::parse_time_input
valid_until = "2027-01-05"              # optional
created_at = "2026-03-01T09:00:00Z"
links = [{ type = "supersedes", to = "e0dep10y00" }]   # optional
```
`eval/questions.toml`:
```toml
version = 1

[[questions]]
type = "paraphrased"   # exact_id | alias | relationship | direct | paraphrased | time_scoped | superseded | unseen_topic
text = "which weekday do we ship the gadget app to prod"
expect = "e0dep10y01"
repo = "github.com/acme/widgets"   # optional: the current repo of the search (SearchParams.repo)
```
- Both files are `include_str!`'d. Unknown keys are errors.
- `pub fn load_fixture(store: &mut Store) -> Result<Fixture, String>` turns each record into a one-version `RecordHistory`: `StoredRecord { id, version: 1, current_version: 1, state: RecordState { content (normalized), status, sources: [Source::Owner { note: Some("ck eval fixture"), added_at: created_at }], links }, created_at, updated_at: created_at, change: Change { action: Action::Add, device: None, restored_from: None } }`, then calls `store.import_histories(.., false)`. `Fixture { version, now, records: BTreeMap<id, FixtureRecord> }`.
- `pub fn questions() -> Result<QuestionSet, String>` (`version`, `Vec<Question { kind: QuestionType, text, expect, repo: Option<String> }>`).
- Validity (checked by `run` and by the S9 test `eval_files_are_valid`):
  - IDs are unique and valid; links name fixture IDs.
  - Every `expect` exists, is current at `now` (status `unverified`/`confirmed`/`conflict`, and no `valid_until < now`), and is in scope (global or the question's repo).
  - An `exact_id` question's text is its expected ID (any case).
  - An `alias` question's text equals an alias of the expected record, and no other in-scope record has that alias or title.
- Contents of v1 (minimums; the builder writes them in S9):
  - At least 100 records, starting from the 40 probe records of scout §6. At least 6 of the probe's 28 paraphrased and 24 direct questions are kept.
  - Two repo scopes, `github.com/acme/widgets` and `github.com/acme/billing`. At least 8 questions carry a `repo` and have a wrong-scope decoy in the other repo that uses the question's words.
  - At least 5 archived decoys.
  - Every `superseded` question has an `outdated` record with a `valid_until`, linked by `supersedes` from the expected record, worded at least as close to the question.
  - Every `time_scoped` question has a decoy whose window ended before `now`, and an expected record whose window contains `now` or starts after it.
  - `relationship` questions ask for one end of a `consumes`, `depends_on` or `deploys_to` link, in either direction; the expected record is the one whose text states the relation.
  - `unseen_topic` questions are about topics outside the example list of `research.md:9` (scout §5).
  - `paraphrased` questions avoid the expected record's title words and aliases (function words allowed), mix difficulty, and at least 6 are in another language than their record (Indonesian, Spanish, German).
  - Per type at least: exact_id 10, alias 10, relationship 10, direct 15, paraphrased 30, time_scoped 10, superseded 10, unseen_topic 10.
- Rules: the question set is committed in S9 before any run with the real model. Later, a question changes only to fix a factual error in it, and each change is listed in the build report. `RRF_K`, `VECTOR_MIN_COSINE`, `OR_TERM_MAX_DOCS` and `REPO_BOOST` are never tuned against it.
- Scoring:
  - `run(embedder: Arc<dyn Embedder>) -> Result<EvalReport, String>` opens `Store::open_in_memory()`, calls `load_fixture`, then `set_semantic(Semantic::with_embedder(embedder))`, and loops `embed_pending` until it returns `Applied { read: 0, .. }`. `Panicked(e)` → `Err("embedding failed: <e>")`.
  - Per question, `params = SearchParams { query: text, repo, all_repos: false, history: false, limit: 5 }`.
  - Keyword mode is `store.search(&params)`. Hybrid mode is `store.search_hybrid(&params, now)`. `run` checks after draining, and again after every hybrid query, that the engine is `Ready`; otherwise it returns `Err("the embedding engine is not ready during eval: <reason>")` (exit 2), so keyword results never fill the hybrid column after a failure. A per-query `NoTokens` fallback is scored as returned, because it is what users get.
  - A record is bad when it is stale at `now` (status `outdated`/`archived`, or `valid_until < now`) or out of scope (not global and not the question's repo).
  - Hit at k: the expected record has rank `r <= k`, and no bad record ranks before `r`.
  - Rates per type and over all questions.
- Gate:
  - G1: every exact_id and alias question hits at 1 in both modes.
  - G2: hybrid hit@5 over all questions ≥ 0.85.
  - G3: hybrid hit@5 on paraphrased ≥ 0.85.
  - G4: for every type, hybrid hit@5 ≥ keyword hit@5.
  - Comparisons use counts (`hits × 100 >= 85 × n`), never floats.
- `render(&EvalReport) -> String`:
```
ck eval: fixture v1 (<n> records), questions v1 (<m>), model <model id>
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id              10       1.00       1.00      1.00      1.00
...
all                  <m>       0.xx       0.xx      0.xx      0.xx
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.xx >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.xx >= 0.85: pass
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  <type> "<question>" expected <id>, got <id> <id> ...
result: pass
```

### C10 — Bench (`src/bench.rs`)
- `pub fn prepare(dir: &Path, listen: &str, records: usize, embedding: &EmbeddingConfig, report: &mut dyn FnMut(String)) -> Result<Prepared { db: PathBuf, config: PathBuf, token: String }, String>`:
  1. `<dir>/ck.db` exists → `Err("<dir>/ck.db exists; ck bench prepare builds a new bench store")`. `listen` goes through the server's listen check (no all-interfaces address).
  2. Open the store and run `import_histories(fixture histories ++ filler, false)`, with the filler as a lazy iterator. The filler adds `records − fixture count` records (`records` ≥ fixture count, else `Err`).
  3. Filler: seeded `splitmix64` (seed 42).
     - Vocabulary: every lowercased word of the fixture and questions, plus 20 000 pseudo-words built from a fixed list of 40 syllables (2–4 syllables each), plus 30 English function words that take the most frequent ranks. The rest of the vocabulary is shuffled once; word rank `i` has Zipf weight `1/(i+1)^1.07`.
     - Body: sentences of 6–18 words until a target length drawn uniformly from 200..=2 000 bytes. Title: 3–8 words. One alias for 20% of records.
     - Scope: 70% global, 30% spread over `github.com/bench/repo1..5`.
     - Status: 80% unverified, 12% confirmed, 5% outdated, 3% archived. `created_at` is spread over the year before now.
     - IDs come from `ids::new_id()`, retried on a clash with a fixture ID.
  4. `add_device("bench")` gives the token (before the session, so the upload names an existing device). Session: `append_turns("bench", &SessionMeta { harness: Harness::Claude, native_id: "ck-bench", parent: None, cwd: "/ck-bench", repo: None, started_at: now − 2 h }, 0, &turns, now − 1 h)`. It has 400 alternating user/assistant turns of 1 200–1 800 chars of filler text, 10 s apart.
  5. Write `<dir>/server.toml`: `listen = ["<listen>"]`, `db = "<dir>/ck.db"`, an `[embedding]` table copied from `embedding` (model; `dir` for static; `concepts` for test-hash), and `[jobs] settle_minutes = 0, poll_secs = 1`. No `[providers]` (D21).
  6. Report `prepared <n> records, 1 session (400 turns) in <dir>`, the token, and the next commands: `ck serve --config <dir>/server.toml`, then on a client `CK_SERVER=http://<listen> CK_TOKEN=<token> ck bench run`.
- `pub struct ScopeDirs { root: PathBuf, dirs: BTreeMap<Option<String>, PathBuf> }` places each search in its question's scope, because `ck search` takes its repo from the working directory (`repo::detect`):
  - `ScopeDirs::create(repos: &BTreeSet<Option<String>>) -> Result<ScopeDirs, String>`: `root = std::env::temp_dir()/ck-bench-<pid>-<unix nanos>` (`create_dir`, never reused). Per repo `Some(r)`: `<root>/<n>` with `git init -q` and `git remote add origin https://<r>.git`. For `None`: `<root>/global` with `git init -q` and no remote (`repo::detect` gives no identity).
  - Each directory is then checked with `repo::detect(dir).identity == repo`; a mismatch → `Err("bench scope dir <dir> resolves to <x>, expected <r>")`.
  - `dir(&self, repo: &Option<String>) -> &Path`. `Drop` removes `root` (`remove_dir_all`, errors ignored).
- `pub fn run(client: &Client, searches: usize, step: Duration, report: &mut dyn FnMut(String)) -> Result<BenchReport, String>`:
  1. (Amended by D35: up to 3 h, with a progress line every 60 s.) Poll status every second, for up to 600 s, until `embedding.state == ready && pending == 0`. `disabled`, `missing` and `failed` cannot recover without a server restart (D9), so they fail at once: `Err("embedding is not ready: <state> (<reason>)")`; so does the 600 s limit. `embedding: None` → `Err("the server predates hybrid search")`.
  2. Poll, for up to 30 s, until `jobs.counts.pending + jobs.counts.running >= 1`; else `Err("no extraction job is waiting; run ck bench prepare")`. Remember `failure_events_before = jobs.failure_events` (D23). Neither each job's `failures` (reset by a successful part and by completion) nor the capped status lists can show every failure; the state counts cannot either, because a failed job returns to `pending` on retry.
  3. Build the search list (the eval questions, cycled to `searches`) and `ScopeDirs::create` for their repos. Untimed.
  4. Start the canned worker thread. It shares `measuring: AtomicBool` (false), `claimed: AtomicBool`, `steps: AtomicUsize`, `worker_errors: AtomicUsize` and the first error text. It loops until stop:
     - `client.claim_step(&ClaimRequest { providers: vec![ProviderOffer { name: "bench".into(), max_input_chars: 32_000 }] })`.
     - `Ok(ClaimResponse { step: None })` → sleep 200 ms.
     - (Amended by D39: extract answers carry `--findings` findings, judge answers decide `new`, and overlap is counted.) `Ok(ClaimResponse { step: Some(claimed) })` → set `claimed`. Wait `step` (100 ms slices; at stop, submit at once), then `submit_step(claimed.job, &StepResult { lease: claimed.lease, output })`. The output is `{"summary":"ck bench extraction step","findings":[]}` for `extract` and `{"decisions":[]}` otherwise. The submit result goes through `tally(&mut WorkerTally, Result<StepOutcome, ClientError>, measuring)`: `Ok` with `state != Failed` adds to `steps`; `Ok` with `state == Failed` (a job failure is a successful HTTP answer) and `Err` add to `worker_errors` with `job <id> failed: <message>` or the client error as the first text. Nothing counts unless `measuring`.
     - `Err(e)` from either call → while `measuring`, add to `worker_errors` and keep the first text; the loop continues.
  5. Wait, for up to 30 s, until `claimed`; else stop the worker and `Err("the bench worker could not claim an extraction step")`. Then set `measuring`.
  6. Searches, in order: `Command::new(current_exe()).current_dir(scope_dirs.dir(&question.repo)).args(["search", "--json", "--", text])` with the inherited environment and captured output. Time is measured from spawn to exit.
     - Exit 0 or 1 is a search; exit 1 also counts in `empty`.
     - The JSON's `repo` must equal the question's repo, else it counts as an error (`search ran in scope <x>, expected <r>`). `fallback: true` counts in `fallbacks`.
     - Exit 2 counts as an error and keeps its first stderr line.
  7. Clear `measuring`. Read status before stopping the worker: `job_active = jobs.counts.pending + jobs.counts.running >= 1`, `jobs_failed = jobs.failure_events − failure_events_before` (every job failure during the measurement, including claim-time ones and ones followed by a retry and a successful part), `records`, the embedding model id, and `process`.
  8. Stop and join the worker.
- `BenchReport { searches, errors, first_error: Option<String>, empty, fallbacks, p50_ms, p95_ms, max_ms, rss_bytes, peak_rss_bytes, records, model, steps, worker_errors, first_worker_error: Option<String>, job_active: bool, jobs_failed: i64 }`. Percentiles use the nearest rank: sorted ascending, index `ceil(q × n) − 1`.
- `pub const R8_RECORDS: i64 = 50_000; pub const R8_SEARCHES: usize = 200;`
- `pub fn r8_shortfalls(report: &BenchReport) -> Vec<String>`, one text per R8 condition not met, in this order:
  - `records < R8_RECORDS` → `the store has <n> records; R8 needs 50000`.
  - `searches < R8_SEARCHES` → `<n> searches; R8 needs 200`.
  - `model` is not `StaticModel`'s id for `STATIC_MULTILINGUAL` → `model <id> is not the pinned static-similarity-mrl-multilingual-v1`. (Amended by D32: the pinned id is `multilingual-e5-small@761b726/384`.)
  - `errors > 0` → `<n> searches failed: <first>`; `fallbacks > 0` → `<n> searches fell back to keywords`.
  - `worker_errors > 0` → `the extraction worker had <n> errors: <first>`; `steps == 0` → `no extraction step was submitted during the searches`; `jobs_failed > 0` → `<n> extraction jobs failed during the run`; `!job_active` → `no extraction job was pending or running when the searches ended`.
- `pub fn target_met(report) -> bool` = `p95_ms < 100.0 && peak_rss_bytes < 300 × 1024 × 1024`.
- `render`:
```
searches: 200 (0 errors, 0 without results, 0 keyword fallbacks); p50 23.1 ms, p95 41.0 ms, max 80.2 ms
server memory: 142.3 MB resident, peak 168.0 MB
store: 50000 records; embedding <model id> ready
extraction: 9 steps during the searches (0 worker errors); job running at the end: yes; failed jobs: 0
target (p95 < 100 ms, peak resident < 300 MB): met
R8 conditions: met
```
  - The last line lists the shortfalls when there are any: `R8 conditions: not met: <shortfall>; <shortfall>`.
- Exit codes: `bench run` exits 0 only when the target is met and `r8_shortfalls` is empty; 1 otherwise (a smoke run, or a miss); 2 on `Err`. `bench prepare` exits 0 or 2.

### C11 — Test harness additions
- `tests/common/mod.rs`:
  - `pub fn spawn_serve(root: &Path, args: &[&str]) -> ServeProcess` runs `ck serve <args>` with `ck_command(root)`, the same session spawning and `listening on` wait as `spawn_server`, and stderr discarded. `pub struct ServeProcess { child: Child, pub url: String }`; its `Drop` calls `kill_group` and `wait`.
  - `TestServer::terminate(&mut self)` sends `libc::kill(pid, libc::SIGTERM)` after a `pid > 1` check, waits up to 10 s for exit, then falls back to `kill_group`; it sets `running = false`. `restart` works after it.
- `tests/common/embedding.rs` (new; `pub mod embedding;` in `mod.rs`):
  - `test_hash_config(concepts: &[&[&str]]) -> String` = `[embedding]\nmodel = "test-hash"\nconcepts = [[..], ..]\n`.
  - `wait_embedded(server: &TestServer)` = `wait_until(30, "embedding ready", ..)` on `ck status --json` showing `embedding.state == "ready"` and `pending == 0`.
- Library tests that need a static model write a tiny one with `fn write_tiny_model(dir: &Path, words: &[&str], rows: &[[f32; 8]])` (a `#[cfg(test)]` helper in `static_model.rs`). It writes a BERT-config `tokenizer.json` with those words plus `[UNK]`, and a `model.safetensors` with the given rows, loaded with a test `StaticSpec { rows: words + 1, full_dims: 8, dims: 4, .. }`.

## Tests
- Suite (all must pass at every Step's Verify), run from the worktree: `timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'`. At most 2 build jobs and 2 test threads; no containers.
- One Step's tests: `timeout 30m unshare -Urpf --mount-proc cargo test -j 2 <filter> -- --test-threads=2`. In the Steps, `…` stands for `timeout 30m unshare -Urpf --mount-proc`.
- Processes: tests stop servers only through the harness's `kill_group` (`libc::killpg`, group ≤ 1 refused) or `TestServer::terminate` (`libc::kill` with SIGTERM, pid ≤ 1 refused). Never shell out to `kill` with a negative pid (procps-ng 4.0.4 turns `kill -KILL -12345` into `kill(-1, SIGKILL)`).
- Side effects, all sandboxed:
  - Server: temp-dir SQLite on loopback.
  - Model: no test downloads or reads the real model. Every `ck` process runs with `XDG_DATA_HOME = <temp>/data` (`base_command`), so the default model dir is empty: `missing`, keyword fallback.
  - Embeddings: tests that need vectors set `model = "test-hash"`. Library model tests write tiny files.
  - Downloads: tested against a loopback HTTP server in the test (S3).
  - Providers: extraction-worker's `FakeProvider` on 127.0.0.1 (S8). The bench uses a canned worker on the job API; no provider at all.
  - Network: loopback only.
- Config probe, before the first test that relies on it: S5 `default_config_reports_missing_model` shows that a test server sees no installed model; S3 `download_follows_redirects_and_verifies` shows that downloads hit the loopback server.
- Manual, not part of the suite (S11): the golden tokenizer test and `ck eval` against the real model after one explicit `ck model install`; the 50k bench on the dev machine.
- Amended by Amendment 1: from S14 on, building links ONNX Runtime; the first build downloads its archive once into the ORT cache (D25). Tests still never download or read the real model: e5 code is tested with a tiny ONNX file and a tiny `tokenizer.json` written by the test (S12, S14), and S16's manual runs replace S11's.

## Steps

### S1 — Preconditions and the WordPiece tokenizer [R1, edge: query in another language, support]
- Check first, on the new branch: each of these finds its symbol.
  - `grep -n "MIGRATION_3" src/store/schema.rs`
  - `grep -n "pub fn candidates\|pub fn fill_job_findings\|pub fn job_candidates\|pub struct CandidateQuery" src/store/similar.rs`
  - `grep -n "fn candidate_records\|fn claim_attempt\|fn decide\|fn final_check\|fn build_judge_items\|fn submit_extract\|fn submit_judge" src/store/jobs.rs`
  - `grep -n "RECORD_TABLES\|fn import_histories\|fn reset_record_work" src/store/portable.rs`
  - `grep -rn "fn every_table_is_classified\|KEPT_TABLES" src tests`
  - `grep -n "fn start_with_config\|fn wait_until" tests/common/mod.rs`
  - `grep -n "struct FakeProvider\|fn on_with\|fn deepseek_config\|fn extract_json\|fn seed_session\|JUDGE_MARKER" tests/common/provider.rs src/extract/prompt.rs`
  - `grep -n "fn claim_step\|fn submit_step" src/client.rs`
  - `grep -n "rustls" Cargo.toml`
  - A missing one stops the build and is reported. Nothing is renamed to fit. Record the last migration's number; this child appends the next.
- Tests first (`src/embedding/wordpiece.rs`, tiny vocabularies built in the test):
  - `normalizes_like_bert`: `\u{7}` and `\u{200b}` dropped; tab, newline and NBSP become spaces; `東京` padded; `café`, `e\u{301}` and `CAFÉ` become `cafe`; `İ` becomes `i`; `ΟΔΟΣ` becomes `οδοσ` (final σ, not ς).
  - `isolates_punctuation`: `ck_test-v2.0!` gives `ck _ test - v2 . 0 !`; `stop—now…` gives `stop — now …`; `$` and `+` are isolated.
  - `greedy_longest_match`: vocab `{un, ##aff, ##able, aff}` on `unaffable` gives `un ##aff ##able`.
  - `unmatchable_word_is_one_unk`; `word_over_max_chars_is_unk` (101 chars) and `word_of_max_chars_is_split` (100 chars).
  - `blank_text_has_no_ids`.
  - `rejects_unsupported_tokenizer_json`: each of these is refused with an error naming the field: a missing WordPiece model, `lowercase: false`, prefix `@@`, an unknown `unk_token`, the wrong vocab size, text that is not JSON.
  - `#[ignore] matches_reference_ids_on_the_real_vocab`: reads `$CK_TEST_MODEL_DIR/tokenizer.json` (returns early with a printed note when unset) and asserts every row of scout §3's golden table.
- Change: `Cargo.toml` (C2); `src/lib.rs` `pub mod embedding;`; `src/embedding/mod.rs` (`pub mod wordpiece;` only, for now); `src/embedding/wordpiece.rs` (C4).
- Verify: `… cargo test -j 2 embedding::wordpiece -- --test-threads=2` → green (one ignored); then the suite.

### S2 — Embeddings, the static model, `test-hash` and the vector index [R1, R2 support]
- Tests first:
  - `src/embedding/mod.rs`:
    - `embedding_is_normalized_and_quantized`: `[3.0, 4.0]` has cosine ≈ 1.0 with itself, and its largest value is ±127.
    - `zero_or_nan_vector_has_no_embedding`.
    - `cosine_matches_f32`: 20 fixed 512-dim vectors; the int8 cosine is within 0.02 of the f32 cosine.
    - `blob_round_trip`, including the wrong length → `None`.
    - `record_text_joins_and_cuts`: 25 000 chars are cut to 20 000 on a char boundary.
  - `src/embedding/static_model.rs`, with `write_tiny_model`:
    - `embeds_the_mean_of_truncated_rows`: `alpha beta` ≈ the normalized mean of the first 4 dims of rows alpha and beta (cosine > 0.99).
    - `unknown_words_use_the_unk_row`; `text_without_tokens_has_no_embedding`.
    - `rejects_bad_files`, one error each, naming the problem: wrong dtype, wrong shape, wrong offsets, a short file, a header length over 1 MiB, two tensors, unsupported tokenizer config.
    - `model_id_names_model_revision_and_dims`.
  - `src/embedding/test_hash.rs`: `same_text_same_vector`; `concept_words_share_a_key` (`ship gadget` versus `deploy widgets` with concepts `[[ship, deploy], [gadget, widgets]]` → cosine > 0.99); `fixed_unrelated_pair_is_below_the_floor`; `model_id_depends_on_concepts`.
  - `src/embedding/index.rs`: `nearest_orders_by_cosine_then_id`; `nearest_applies_floor_and_filter`; `upsert_replaces_in_place`; `remove_swaps_and_keeps_lookups_right`; `scopes_are_interned`.
- Change: `mod.rs` (`Embedding`, `Embedder`, `record_text`, constants), `static_model.rs`, `test_hash.rs`, `index.rs` (C4).
- Verify: `… cargo test -j 2 embedding:: -- --test-threads=2` → green; the suite.

### S3 — Embedding configuration and `ck model install` [R1, R3 support, machine rule: one explicit download]
- Tests first:
  - `src/config.rs`:
    - `embedding_defaults_to_the_static_model_in_the_data_dir`.
    - `embedding_none_and_test_hash_parse`.
    - `embedding_rejects_unknown_model_key_and_relative_dir`.
    - `concepts_only_for_test_hash`.
    - `device_add_ignores_an_invalid_embedding_table` (`resolve_db_path` succeeds where `load_server_config` fails).
  - `src/embedding/install.rs`. A test HTTP server (std `TcpListener` thread on 127.0.0.1:0) serves a test manifest of two small files. `/a` answers `302` with an absolute `Location`; `/b` answers `307` with a relative one. It counts requests and can send extra bytes.
    - `download_follows_redirects_and_verifies`: both files are in place, no `.part` is left, and the report says `sha256 verified`.
    - `sha_mismatch_installs_nothing`: the error names the file and both hashes; neither the file nor a `.part` exists.
    - `oversized_body_stops_the_download`.
    - `install_from_dir_copies_and_verifies`; `install_from_dir_refuses_a_wrong_file`.
    - `already_installed_files_are_not_fetched_again`: no request on the second run.
    - `installed_needs_every_file_with_its_size`.
    - `pinned_manifest_matches_the_scout`: the sizes and sha256 values of scout §3, and URL paths containing the revision.
  - `tests/embedding_cli.rs` (new):
    - `model_install_from_a_wrong_dir_exits_2`: two small files → exit 2, stderr names the sha256 mismatch, and the default model dir under the test's data home holds no model file.
    - `model_install_with_model_none_exits_2`: stderr says `nothing to install`.
- Change: `src/config.rs` (C6); `src/embedding/install.rs` (C4); `Command::Model` and `src/cli/eval_commands.rs::model_install` (C8).
- Verify: `… cargo test -j 2 install -- --test-threads=2`, `… cargo test -j 2 config:: -- --test-threads=2`, `… cargo test -j 2 --test embedding_cli -- --test-threads=2` → green; the suite.

### S4 — Schema, embedding queue, stored vectors and the engine object [R1, edge: re-embedding after a model change]
- Tests first. Library tests (`src/store/vectors.rs`, `Store::open_in_memory` and `TestHash`):
  - `every_record_write_queues_its_record`: create, edit, confirm and archive each leave exactly one queue row per record.
  - `migration_queues_existing_records`: a raw connection migrated to the previous `user_version` with records written, then the full migrations run → each record is queued.
  - `embed_pending_stores_vectors_and_clears_the_queue`: `record_vectors` rows hold the model id and dims; the index holds each record with its scope and status; `embedding_pending()` is 0.
  - `text_changed_while_embedding_keeps_the_row`: `read_embed_batch`, then edit the record, then `apply_embedded` with the old text's embedding → `kept` is 1, no vector for it and the queue row stays; the next `embed_pending` stores the new text's vector.
  - `background_panic_keeps_vectors_and_queue`: records A and B embedded; A is edited so its text contains `boom`; a `Semantic::with_embedder` whose test embedder panics on `boom` → `embed_pending` returns `Panicked`, the state is `Failed("embedding panicked: …")`, A's old `record_vectors` row and its queue row are still there, and the index is unchanged. (S6 checks the search fallback after such a panic.)
  - `previous_binary_refuses_the_migrated_store`: a migrated file database opened with `run_migrations(&conn, &schema::MIGRATIONS[..schema::MIGRATIONS.len() - 1])` fails with `database schema <n> is newer than this ck`. This pins the rollback note below.
  - `status_change_refreshes_index_metadata`: archived → the index says archived after `embed_pending`.
  - `removed_record_leaves_table_and_index`: `import_histories(.., replace = true)` with another set → the old ids' vectors are gone from the table and the index.
  - `replace_import_queues_imported_records` (D19): after a replace, every imported and every deleted id is queued, and no `record_vectors` or `record_usage` row of a replaced record is left.
  - `text_without_tokens_has_no_vector`.
  - `model_change_queues_every_record`: `queue_missing_vectors("other")` queues all; `load_vectors("other", ..)` is empty until they are embedded.
  - `load_vectors_reads_the_current_model_only`.
- Library tests (`src/embedding/mod.rs`, `Semantic`):
  - `query_reasons_per_state`: one reason per state, matching C4's texts.
  - `query_without_tokens_is_no_tokens`.
  - `panicking_embedder_fails_the_engine`: a test embedder that panics → `NotReady("embedding model failed: embedding panicked: …")`, and the state is `Failed`.
- markdown-export-import's `every_table_is_classified` passes once `RECORD_TABLES` and `KEPT_TABLES` gain the four tables (D19). Before that change it fails, naming them.
- Change: the migration (C3); `RECORD_TABLES` and `KEPT_TABLES`; `src/store/vectors.rs` (C5); `Store.semantic`, `set_semantic`, `semantic()`; `Semantic`, `EngineState`, `QueryVector` (C4).
- Data: forward only. The migration backfills `embed_queue` from existing records. The previous binary refuses the migrated database (`run_migrations`: `database schema <n> is newer than this ck`), so replacing the binary alone is no rollback. Rollback is restoring the pre-upgrade copy, which S11's README upgrade note asks for: with `ck serve` stopped, copy the database file together with any `-wal` and `-shm` files beside it, then upgrade. To roll back: stop the new server, run `ck export <dir>` with the new binary (records only, markdown-export-import), put the copy back, start the previous binary, and run `ck import <dir> --replace` to carry over the records written since the upgrade. Sessions, jobs, devices added and usage counts since the upgrade are lost; the README says so.
- Verify: `… cargo test -j 2 store::vectors -- --test-threads=2`, `… cargo test -j 2 every_table_is_classified -- --test-threads=2`, `… cargo test -j 2 embedding:: -- --test-threads=2` → green; the suite.

### S5 — Engine lifecycle in `ck serve` and embedding status [R1, R3, AC2 support, edge: re-embedding after a model change]
- Tests first:
  - `src/embedding/sync.rs`, with a file database in a temp dir:
    - `thread_embeds_the_backlog_then_is_ready`: `TestHash` with 5 records → `Ready`, 5 vectors, queue empty; setting `stop` ends the thread (joined within 2 s).
    - `ready_waits_for_a_record_changed_during_the_startup_batch`: 5 queued records, a `Semantic` with a `GatedEmbedder` installed and state `Indexing`, `drain` on its own thread. `GatedEmbedder` wraps `TestHash`; each `embed` sends its text on a channel and waits for a permit. It and the panicking test embedder are `#[cfg(test)] pub(crate)` helpers in `src/embedding/mod.rs`, shared with S4 and S6. The test edits record X through a second `Store::open` after the first `embed` call arrives, then grants 5 permits. The next call is X's new text: while it waits, the state is still `Indexing`. After its permit, the state becomes `Ready` and the index holds X's new-text embedding.
    - `indexing_done_needs_a_short_batch_with_nothing_kept`: `(5, 0, 256)` true; `(5, 1, 256)` false; `(256, 0, 256)` false; `(0, 0, 256)` true.
    - `background_panic_ends_the_thread_as_failed`: `drain` with an embedder that panics → it returns, the state is `Failed`, and the queue row is still there.
    - `missing_files_set_missing`.
    - `corrupt_files_set_failed`: `tokenizer.json` and `model.safetensors` are created with the pinned sizes via `File::set_len` (sparse, zeros) → `Failed` with the loader's error.
  - `tests/embedding_server.rs` (new):
    - `default_config_reports_missing_model` (config probe): `TestServer::start()` → `ck status --json` gives `embedding.state == "missing"`; the text has `run ck model install on the server host`.
    - `status_shows_ready_and_counts`: `start_with_config(test_hash_config(..))` with 3 seeded records, then `wait_embedded` → `embedding` has `model` starting with `test-hash/`, `ready`, `indexed` 3, `pending` 0, `dims` 1024; the text line is `embedding: test-hash/… ready; 3 indexed, 0 pending`; `process.rss_bytes > 0` and `peak_rss_bytes >= rss_bytes`; the text has `server memory:`.
    - `model_none_reports_disabled`.
    - `corrupt_model_reports_failed_with_error`: `[embedding] dir` points at the sparse files.
    - `model_change_reembeds_in_the_background`: ready with concepts A; stop; rewrite the config with concepts B; restart → `wait_embedded`, the model id is B's, `indexed` equals the record count, and `pending` is 0.
  - `tests/cli_read.rs` `status_text_and_json` and `documented_json_fields_appear_in_docs` stay green. The docs gain every new key (`embedding`, `model`, `state`, `error`, `dims`, `indexed`, `pending`, `process`, `rss_bytes`, `peak_rss_bytes`).
- Change: `src/embedding/sync.rs` (C4); `src/server/memory.rs`; `AppState.semantic`, the `run` wiring (C7); `status` adds `embedding` and `process`; `api` types (C7); `ck status` text and `--json` (C8); `docs/json.md`; `tests/common/embedding.rs` with `test_hash_config` and `wait_embedded` (C11).
- Verify: `… cargo test -j 2 embedding::sync -- --test-threads=2`, `… cargo test -j 2 --test embedding_server -- --test-threads=2`, `… cargo test -j 2 --test cli_read -- --test-threads=2` → green; the suite.

### S6 — Hybrid search with keyword fallback [R2, R3, AC2, AC3, edge: query in another language, Must not change]
- Tests first. Library tests (`src/store/hybrid.rs`, in-memory store, `TestHash` with concepts, `embed_pending` drained):
  - `paraphrase_without_shared_terms_is_found` [AC3]: record `Widgets deploys run on Mondays` and a query built only from concept words of other spellings. `store.search(&params)` returns nothing for it, which proves no shared keyword. `search_hybrid` has the record in its top 5 with `MatchKind::Semantic` and `fallback: None`.
  - `other_repo_record_is_never_returned` [AC3]: the same text in repo B and in global; searching from repo A returns the global record and never B's; with `all_repos`, B's appears.
  - `archived_needs_history`.
  - `lagging_index_metadata_cannot_leak`: archive a record without `embed_pending`; the index still says unverified; a search without history does not return it.
  - `exact_groups_stay_first`: a record nearer by vector exists, yet the ID, title and alias hits come first, in that order, like `Store::search`.
  - `stale_records_follow_current_ones`: an `outdated` record and a record whose `valid_until` has passed, both sharing more words with the query, rank after the current record and are still returned.
  - `current_match_survives_more_stale_matches_than_the_cap`: 30 `outdated` and 30 expired records (61 in total with the current one) share more words with the query, and are nearer by vector, than one current record → the current record is the first result, by keyword and by vector alone (two queries: one sharing a word, one through a concept only).
  - `lagging_freshness_moves_to_its_group`: a record matched only through a concept (the vector side) is set `outdated` without `embed_pending`; the index still says current → it is returned after the current records, not among them.
  - `search_reads_one_snapshot`: a file store; the query embedder is a `GatedEmbedder` (S5). While the search waits inside the query embedding (after the exact groups have read), the test runs `import_histories(.., replace = true)` on a second `Store::open` of the same file. The store holds one record, so the replace's single record (another repo, other text) gets the same `seq`. After the permit, the hit has the old record's ID, scope and snippet, and no field of the new record.
  - `lagging_index_never_duplicates_a_record` (both transitions, limit 10, fewer than 10 unique matches): a record matched by keyword and by vector is (a) restored from `outdated` and (b) set `outdated`, each without `embed_pending` → it appears exactly once, in its actual group, with `MatchKind::Keyword`; the result has no repeated id.
  - `expiry_boundary`: `valid_until == now` is current; `now − 1 s` is stale; the keyword and vector sides agree.
  - `fusion_is_rrf`: a record in both lists outranks one in only one list; a tie goes to the better keyword rank.
  - `weak_vector_neighbors_are_dropped`: below `VECTOR_MIN_COSINE` → no vector-only hit.
  - `common_terms_leave_the_or_tier`: with max docs 2, a term in 3 records is left out of the OR expression, while the AND tier still requires it.
  - `snippets_for_keyword_and_vector_hits`: a keyword hit's snippet comes from FTS; a vector-only hit's snippet is the body start; both are one line of at most 160 chars.
  - `not_ready_falls_back_to_core_search`: for `Disabled`, `Missing`, `Loading`, `Indexing` and `Failed`, the hits equal `store.search(&params)` exactly and the reason is C4's text.
  - `query_without_known_words_falls_back`.
  - `background_panic_makes_search_fall_back`: after S4's panicking `embed_pending`, `search_hybrid` returns `store.search(&params)` with the reason `embedding model failed: embedding panicked: …`.
  - `cross_language_query_matches` (edge): concepts `[[senin, monday], [rilis, deploy, deploys]]`; the query `rilis hari senin` finds `Widgets deploys run on Mondays`.
  - `fuse` tests: an empty vector list keeps the keyword order; ties resolve deterministically.
- Binary tests (`tests/hybrid_search.rs`, new):
  - `search_json_reports_hybrid_and_semantic_match` [AC3]: `start_with_config(test_hash_config(..))`, seeded records, `wait_embedded`; `ck search --json <paraphrase>` → exit 0, `fallback` false, `fallback_reason` null, the record has `match` `semantic`.
  - `requests_without_semantic_get_keyword`: `server.api` `GET /api/v1/search?q=..` without `semantic` → the same record with `match` `keyword`; with `semantic=true` → `semantic`.
  - `model_off_answers_with_the_fallback_flag` [AC2]: `[embedding] model = "none"`; `ck search --json <id>` → the record at rank 1 with `match` `id`, `fallback` true, and a reason containing `turned off`.
  - `fallback_output_equals_core_search` (Must not change): with model `none` and 6 seeded records, the stdout of `ck search <q>` for 4 queries equals the `search_line`s of `Store::search` on the same database.
  - `text_output_format_unchanged` (Must not change): a hybrid-only hit prints as `id [status] scope title — snippet`.
  - `no_result_still_exits_1` (Must not change): hybrid mode, a query with no keyword match and no vector neighbor above the floor → exit 1, no stdout.
- Existing tests: `tests/cli_read.rs` `search_json_has_documented_shape` gets the new top-level keys (`all_repos, fallback, fallback_reason, history, query, repo, repo_note, results`). Every old key is still asserted, and the hit key set is unchanged. Every other core-server search test (`src/store/search.rs` and `tests/cli_read.rs`) passes unchanged, because test servers have no model and answer through `Store::search`.
- Change: `src/store/hybrid.rs` (C5); `src/store/search.rs` visibility only; `search_response` and the `search` handler (without counting yet; S7 adds it); `api` (C7); `Client::search`; `ck search` sets `semantic: true`; `docs/json.md` documents `fallback`, `fallback_reason`, and `match` value `semantic` ("only for clients that send `semantic=true`; others get `keyword`").
- Verify: `… cargo test -j 2 store::hybrid -- --test-threads=2`, `… cargo test -j 2 store::search -- --test-threads=2`, `… cargo test -j 2 --test hybrid_search -- --test-threads=2`, `… cargo test -j 2 --test cli_read -- --test-threads=2` → green; the suite.

### S7 — Usage signals [R7, AC5]
- Tests first. Library tests:
  - `src/store/usage.rs`:
    - `usage_accumulates_and_keeps_the_latest_time`.
    - `usage_of_a_missing_record_is_skipped`.
    - `zero_results_keep_the_newest_10000`: 10 005 rows inserted → 10 000 remain, the 5 oldest gone.
    - `usage_status_orders_most_used_and_unused`: unused lists only `unverified`/`confirmed`/`conflict` records, never-used before used, oldest first.
    - `replace_import_resets_usage` (D19).
  - `src/server/usage.rs`: `buffer_merges_counts`; `restore_keeps_counts_after_a_failed_flush`; `pending_zero_results_are_bounded`; `newer_generation_replaces_pending_counts` (counts of generation 1 then 2 for A → one delta of generation 2; a later count of generation 1 is dropped; `restore` follows the same rule).
  - `src/store/usage.rs`: `counts_from_before_a_replace_are_dropped`: A has generation g; `import_histories(.., replace = true)` with A under the same ID → generation g + 1 and no usage row; `record_usage` with a delta of g writes nothing, with g + 1 writes the row.
  - `src/server/usage.rs`, tokio multi-thread: `flushes_run_one_at_a_time`: the test holds the store's `Mutex` from a blocking thread; count A; start `flush` (it takes A and waits on the store); start a second `flush` → still pending after 200 ms (without the lock it would return at once with an empty take); release → both end and `record_usage` has A once.
  - `src/server/usage.rs`, `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` `shutdown_waits_for_a_running_flush_and_retries_after_busy`:
    - A file store with record A in an `AppState` from a `#[cfg(test)] fn test_state(store: Store) -> AppState` in `src/server/mod.rs`. A second raw connection holds `BEGIN IMMEDIATE`.
    - Count one search of A. `spawn_flusher(state, 10 ms, rx)`; wait until `pending_counts()` is `(0, 0)` (the flush took the counts and waits on the lock).
    - Send shutdown, then run `flusher.await` followed by `final_flush` in a task. After 3 s (past `BUSY_TIMEOUT`, so the running flush has failed and restored), roll back the second connection.
    - The task ends within 10 s, and `record_usage` has A with `search_hits` 1. With an aborted flush task the count would be lost.
- Binary tests (`tests/usage.rs`, new; `TestServer::start()`, keyword fallback):
  - `status_shows_counts_and_the_zero_result_query` [AC5]: records A, B, C, with A linking `consumes` to C. `ck search` matching A and B, twice; `ck get A`; `ck related A`; `ck search zzqqxx` (exit 1). `ck status --json`:
    - `usage.most_used[0]` is A with `search_hits` 2 and `gets` 1; B has `search_hits` 2; C has `related_hits` 1.
    - `zero_result_queries[0]` has `query` `zzqqxx`, `all_repos` false, and `device` the test device.
    - `unused` lists the never-used record D.
    - The text shows `most used:`, A's line, `zero-result searches:` and `"zzqqxx"`.
  - `internal_reads_are_not_counted`: `ck link A consumes B`, which reads A through `get_record` → A's `gets` stays as it was.
  - `old_client_get_is_not_counted`: `GET /api/v1/records/A` without `usage` → no count.
  - `shutdown_flushes_pending_counts`: one search, then `terminate()` before any status, then `restart()` → `ck status --json` shows the count.
  - `replace_import_drops_buffered_counts`: search A; `ck export <dir>` and `ck import <dir> --replace` against the test database (A keeps its ID); search A once more; `ck status --json` → A has `search_hits` 1. (Whether or not a periodic flush ran before the import, only the second search remains.)
- The docs gain `usage`, `most_used`, `unused`, `zero_result_queries`, `search_hits`, `gets`, `related_hits`, `last_used_at`, `created_at`, `device`, `at` (where missing); `documented_json_fields_appear_in_docs` stays green.
- Change: `src/store/usage.rs` (C5); `src/server/usage.rs`, `AppState.usage`, the flush task and the shutdown flush (C7); `TestServer::terminate` (C11); the handlers' counting, with `Extension(device)` added to the `search` handler; `VersionQuery.usage`; `Client::retrieve_record`; `ck get` uses it; `status` adds `usage`; `output::usage_text`; `ck status --json`; `docs/json.md`.
- Verify: `… cargo test -j 2 usage -- --test-threads=2`, `… cargo test -j 2 --test usage -- --test-threads=2`, `… cargo test -j 2 --test cli_read -- --test-threads=2` → green; the suite.

### S8 — Merge candidates from hybrid similarity [R4, AC4]
- Tests first. Library tests:
  - `src/store/similar.rs`, in-memory store with `TestHash` concepts:
    - `vector_neighbor_becomes_a_candidate`: record `Deploy day is Monday` / `Production deploys happen on Monday.`, and a finding `Rilis produksi tiap Senin` / `Rilis ke produksi dilakukan setiap hari Senin.` that shares no FTS term with it. `candidates(conn, None, ..)` does not contain it; `candidates(conn, Some(&semantic), ..)` does.
    - `vector_candidates_keep_scope_and_status`: the same text in another scope, and an `outdated` copy → never candidates.
    - `equal_keys_stay_first`.
    - `limit_holds`.
    - `job_candidates_find_a_reworded_earlier_finding`.
  - `src/store/jobs.rs`: the existing tests pass with `None`. New `reworded_finding_goes_to_judge_with_the_record`: after the last extract submit, the job is at step `judge` (not applied as `New`), and the claimed judge prompt lists the record.
  - `src/store/jobs.rs`, earlier-finding snapshot:
    - `final_check_rejudges_when_earlier_candidates_appear`: two reworded findings that share no FTS term, and no record candidate. `decide(conn, None, ..)` decides both `New`; `final_check(conn, Some(&semantic), ..)` returns `Pending { step: "judge" }` with finding 1 undecided and finding 0 still decided; the next judge item for finding 1 lists `F0`.
    - `import_reset_then_hybrid_final_check_rejudges`: the same job at step `judge`, then `import_histories(.., replace = true)` with a set containing no matching record (its `reset_record_work` runs Decide with `None`), then a claim through a store with `semantic` set → the claimed judge prompt for finding 1 lists `F0`.
    - `judge_submit_with_changed_earlier_candidates_stays_undecided`: build the batch with `None`, then submit through a store with `semantic` → finding 1 stays undecided.
    - `same_engine_state_keeps_decisions`: with `semantic` at Decide and at Final check → no re-judge (`rejudges` 0); with `None` at both → the same as before this change.
    - `old_progress_resumes_to_done`: jobs whose stored progress predates this version (no `judged_earlier`, `Listed` without `earlier`), written as raw JSON into the `jobs` row, resume through completion without a panic: (a) at step `extract` with 2 findings already stored and one more part to extract, then judge and Final check; (b) at step `judge` with a claimed batch, submitted, then Final check. Each ends `done`; Final check re-judges only findings that now have earlier candidates, at most once.
    - `align_snapshots_pads_old_progress`: 3 findings and an empty `judged_earlier` → 3 `None` entries; an aligned progress is unchanged.
- Binary tests (`tests/extraction_hybrid.rs`, new) [AC4]:
  - `reworded_finding_merges_as_the_same_fact`:
    - Setup: `FakeProvider` and `start_with_config(deepseek_config(&fake, &test_hash_config(concepts)))`. Seed the English record plus 3 unrelated records, then `wait_embedded`. `seed_session` with one user turn in Indonesian.
    - The fake's extract answer is one finding quoting that turn, with the Indonesian title and body above. `on_with(JUDGE_MARKER, ..)` answers `same` with the handle of the candidate titled `Deploy day is Monday`; it panics if that candidate is absent.
    - After the job is `done`: the records total is still 4; the English record has a session source for that session; the job stats show `evidence` 1 and `new` 0; the fake saw one judge request.
  - `without_vectors_the_reworded_finding_is_new`: the same setup with `model = "none"` → no judge request, and 5 records. This pins that the vector side makes the difference.
- Change: `similar.rs` (C5); `jobs.rs` (C5, the parameter along the call path, and the earlier-finding snapshot); `src/extract/mod.rs` (`Progress.judged_earlier`, `Listed.earlier`); `Store::claim_step`/`submit_step` pass `self.semantic.as_deref()`; `portable.rs` `reset_record_work` passes `None` and clears `judged_earlier`.
- Verify: `… cargo test -j 2 store::similar -- --test-threads=2`, `… cargo test -j 2 store::jobs -- --test-threads=2`, `… cargo test -j 2 --test extraction_hybrid -- --test-threads=2`, plus extraction-worker's `--test extraction` and markdown-export-import's import tests → green; the suite.

### S9 — Eval fixture, questions and `ck eval` [R5, R6, AC1, AC2]
- Tests first. Library tests (`src/eval/mod.rs`):
  - `eval_files_are_valid`: C9 validity plus the per-type minimums.
  - `fixture_loads_with_fixed_ids`: every fixture record is found by its ID with its status, scope, window, aliases and links.
  - `hits_count_stale_or_wrong_scope_above_as_misses`: synthetic ranked lists cover the expected record at 1, at 3 behind a stale record, behind a wrong-scope record, a stale record after it, and absent.
  - `gate_rules`: each of G1–G4 failing alone flips `passed`; exactly 0.85 passes, computed on counts.
  - `render_shows_both_modes_per_type`.
  - `keyword_mode_passes_exact_ids_and_aliases` [AC2]: every exact_id and alias question hits at 1 in keyword mode on the fixture.
  - `engine_failure_during_eval_is_an_error`: an embedder that embeds every fixture record but panics on one question's text → `run` returns `Err` naming the failure, and no report.
- Binary tests (`tests/eval_cli.rs`, new):
  - `eval_prints_the_table_for_both_modes`: `[embedding] model = "test-hash"` in the test's server config → stdout has the header, one row per type plus `all`, four gate lines and `result: pass` or `result: fail`; the exit code is 0 or 1 to match.
  - `eval_without_an_installed_model_exits_2`: the default config → the stderr names `ck model install`.
  - `exact_id_questions_pass_with_the_model_off` [AC2]: a test server with `model = "none"` gets the fixture through `eval::load_fixture` on `server.store()`. Each exact_id question goes through `server.api` `GET /api/v1/search?q=<text>&repo=<repo>&semantic=true` → `results[0].id` is the expected ID, and `fallback` is true.
- Change: `eval/fixture.toml`, `eval/questions.toml` (C9 contents, starting from scout §6); `src/eval/mod.rs`; `Command::Eval` and `eval_commands::eval`.
- Verify: `… cargo test -j 2 eval -- --test-threads=2`, `… cargo test -j 2 --test eval_cli -- --test-threads=2` → green; the suite. The question files are committed in this Step's commit, before S11 runs the real model.

### S10 — Benchmark [R8, AC6]
- Tests first:
  - Library tests (`src/bench.rs`): `percentiles_use_the_nearest_rank`; `filler_is_deterministic_and_bounded` (same seed → same titles; bodies of 200–2 000 bytes; scope and status shares within 3 points of C10 over 2 000 records); `prepare_refuses_an_existing_store`.
    - `scope_dirs_resolve_each_question_repo`: `ScopeDirs::create` for `None`, `github.com/acme/widgets` and `github.com/acme/billing` → `repo::detect` of each dir gives that identity (none for global); dropping it removes the root.
    - `r8_shortfalls_list_each_unmet_condition`: a report meeting everything → empty; then each condition broken alone → exactly its text; `target_met` at p95 99.9/100.0 ms and peak 300 MiB − 1/300 MiB.
    - `failed_submit_blocks_certification`: `tally` with `Ok(StepOutcome { state: Failed, .. })` adds a worker error and no step; a report with `worker_errors: 1` alone, and one with `jobs_failed: 1` alone, each make `r8_shortfalls` non-empty.
  - Store tests (`src/store/jobs.rs`) [D23]:
    - `failure_events_survive_retry_and_success`: a job's extract submit with invalid output → `jobs_status(..).failure_events == 1` and the job `failed`; tick past its `retry_at` → `pending`; claim and submit a valid extract part → its `failures` is 0 again, `failure_events` still 1; complete the job → still 1.
    - `claim_time_failure_counts_an_event`: a job at the judge step whose judge item exceeds the offered `max_input_chars` → `claim_step` returns no step for it (the claimant sees no error), the job is `failed`, and `failure_events` grew by 1.
    - `failure_event_rolls_back_with_its_transaction`: a `set_failed` inside a transaction that is rolled back leaves `failure_events` unchanged.
  - `tests/jobs_api.rs`: `status_reports_failure_events`: after one failed submit, `ck status --json` has `jobs.failure_events == 1`.
  - Binary tests (`tests/bench_cli.rs`, new) [AC6]:
    - `bench_smoke_run_measures_but_does_not_certify`: write `[embedding] model = "test-hash"` to the temp server config; `ck bench prepare --dir <temp>/bench --listen 127.0.0.1:0 --records 300` → exit 0 with the token in its output. Then `spawn_serve(root, ["--config", "<temp>/bench/server.toml"])`, then `ck bench run --searches <n> --step-secs 1` with `CK_SERVER`/`CK_TOKEN` set, where `n = ck::eval::questions().len()`, so every question and scope runs once.
      - Exit 1. The output has `searches: <n> (0 errors, …`, so every search ran in its question's scope, and `p50`, `p95` and `peak` with numbers.
      - It has `extraction: <k> steps during the searches (0 worker errors)` with k ≥ 1, `job running at the end: yes` and `failed jobs: 0`.
      - The last line is `R8 conditions: not met: ` followed by exactly the records and model shortfalls, plus the searches one when `n < 200`. So the worker, job, scope and fallback conditions held.
    - `bench_run_needs_ready_embeddings`: a server with `model = "none"` → exit 2 `embedding is not ready: disabled` within 5 s (no polling of a terminal state).
- Change: `src/bench.rs` (C10); `MIGRATION_<next>`'s `job_failure_events`, `set_failed`'s increment and `JobsStatus.failure_events` (C3, C5, C7, D23); `Command::Bench`, `eval_commands::{bench_prepare, bench_run}`; `tests/common` `spawn_serve` (C11).
- Verify: `… cargo test -j 2 bench -- --test-threads=2`, `… cargo test -j 2 --test bench_cli -- --test-threads=2` → green; the suite.

### S11 — Docs and real-model runs [AC1, AC6, support]
- `README.md`: `ck model install` (one download of about 436 MB to the server host; `--from` for an offline copy), the `[embedding]` table, `ck eval`, `ck bench prepare/run` (a run certifies R8 only with its stated conditions), and what `ck status` shows. An upgrade note: this version migrates the database and the previous `ck` refuses it afterwards; copy the database (with its `-wal` and `-shm` files) while `ck serve` is stopped before upgrading, and the rollback steps and what they lose (S4 Data). `docs/json.md` is complete from S5–S7; check it once more against `documented_json_fields_appear_in_docs`.
- Real service: one HTTPS download from huggingface.co into the model dir. It has no other side effect, and nothing is sent but the request.
- Manual runs on the dev machine, recorded in the build report:
  1. `ck model install`, the only download. Then `CK_TEST_MODEL_DIR=<model dir> … cargo test -j 2 matches_reference_ids_on_the_real_vocab -- --ignored --test-threads=2` → green.
  2. `ck eval` → exit 0 with the gate passed; paste the table. If the gate fails, stop: report the table and the misses as an open item, and change no question and no constant to pass (D20).
  3. `ck bench prepare --dir <temp dir> --listen 127.0.0.1:7979`; `ck serve --config <temp dir>/server.toml` (in the background, under `timeout`, stopped afterwards); `CK_SERVER=http://127.0.0.1:7979 CK_TOKEN=<token> ck bench run`. Paste the report: p50, p95, peak resident memory at 50k records with the real model, and the `R8 conditions` line. The owner's server host and LAN run is an open item.
- Verify: the suite → green; the three manual results are in the build report.
- Outcome: built; the eval stopped at G3 (`build-report.md`). Amendment 1's S16 reruns these runs with e5.

## Risks
- The R6 gate may fail with the real model. The probe's paraphrase hit@5 was 24/28 = 0.857, just above 0.85, and harder fixture questions could fall below it. S11 stops and reports; no tuning against the eval (D20). A different model or gate is the owner's call (Open items).
- R8 is unmeasured on the owner's host and LAN. The dev-machine bench is a proxy: CPU, disk and network differ.
- The upgrade is one-way: the previous `ck` refuses the migrated database. The README's upgrade note asks for a copy first; a rollback restores it and loses sessions, jobs and usage written since (S4 Data).
- The fallback path is core-server's `Store::search`. At 50k records, a common-word OR query costs about 100 ms (scout §4: snippets computed before the `LIMIT`). It only runs while the model is loading, indexing or off, and it is left unchanged (D11, Must not change). The hybrid path does not have this cost.
- Re-judge churn in extraction: a candidate set can change while records are being embedded (a bulk import during a judge step). Vectors are used only in `ready` (D9), which removes the startup and model-change windows. A job that still hits extraction-worker's 3-re-judge limit fails visibly and auto-retries with backoff (its D4).
- (Amended by Amendment 1's Risks: the Unigram tokenizer replaces this.) Tokenizer drift: `unicode-normalization` 0.1.26 has newer Unicode tables than the reference's fork. The golden test covers Latin, accents, Cyrillic, Greek, CJK, kana, Arabic, Thai, punctuation and control chars; only chars newer than the fork's tables could tokenize differently.
- (Amended by D37.) Memory: about 55 MB token table, 26 MB vectors at 50k, about 10 MB vocabulary map, SQLite caches on two connections, and the runtime. The 300 MB target is checked by `ck bench run` (D17, D21).
- Disk: about 436 MB of model files on the server host; about 0.6 KB per record in `record_vectors`.
- `test-hash` collisions are deterministic, never flaky. Tests that depend on non-similarity assert their own precondition (`Store::search` is empty; the judge was called or not).
- Lock order: the embedding thread uses its own connection and takes the index write lock only after its commit. Searches hold the store `Mutex`, then the index read lock. No path takes them in the other order (C4).

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S9 (table, gate logic, CLI), S11 (real model passes the gate) |
| AC2 | S6 (`model_off_answers_with_the_fallback_flag`), S9 (`keyword_mode_passes_exact_ids_and_aliases`, `exact_id_questions_pass_with_the_model_off`) |
| AC3 | S6 (`paraphrase_without_shared_terms_is_found`, `other_repo_record_is_never_returned`, `search_json_reports_hybrid_and_semantic_match`) |
| AC4 | S8 (`reworded_finding_merges_as_the_same_fact`, control `without_vectors_the_reworded_finding_is_new`) |
| AC5 | S7 (`status_shows_counts_and_the_zero_result_query`) |
| AC6 | S10 (`bench_smoke_run_measures_but_does_not_certify`, `r8_shortfalls_list_each_unmet_condition`), S11 (50k run) |
| R1 vectors in the same SQLite, local multilingual CPU model, writes never blocked | S1, S2, S3, S4, S5 |
| R2 hybrid after scope/status filter, exact matches first | S6 |
| R3 fallback flag, status shows embedding state | S5, S6 |
| R4 merge uses hybrid similarity | S8 |
| R5 versioned question set, both modes, hit@1/hit@5 per type, stale/wrong-scope as failures | S9 |
| R6 gate | S9, S11 |
| R7 usage counts, zero-result log, status | S7 |
| R8 p95 and memory | S10, S11 |
| Edge: query in another language | S1 (golden ids), S6 (`cross_language_query_matches`), S8 (AC4 uses an Indonesian finding), S9/S11 (cross-language paraphrases with the real model) |
| Edge: re-embedding after a model change in the background | S4 (`model_change_queues_every_record`), S5 (`model_change_reembeds_in_the_background`), S6 (`not_ready_falls_back_to_core_search` for `Indexing`) |
| Must not change: search output format | S6 (`text_output_format_unchanged`, `fallback_output_equals_core_search`) |
| Must not change: exit codes | S6 (`no_result_still_exits_1`), existing `search_with_no_hit_exits_1` |
| Must not change: `--json` shape, fields only added | S6 (`search_json_has_documented_shape` with additions only; `requests_without_semantic_get_keyword`), S5/S7 (`status_text_and_json`, `documented_json_fields_appear_in_docs`) |
| Machine: one explicit download, never in tests | S3, Tests (side effects), S11 |
| Machine: server under 300 MB | S10, S11 |

## Open items
- What web-view (row 6) may rely on after this merges:
  - `server::routes::search_response(&AppState, api::SearchQuery) -> Result<api::SearchResponse, ApiError>` ranks exactly like `GET /api/v1/search` and counts nothing. Calling it instead of the `search` handler (its D8) keeps owner browsing out of the usage counts (R7 counts `ck` retrievals).
  - `api::SearchQuery` gains `semantic: bool`. A struct literal must set it; `true` returns `semantic` match kinds.
  - `api::MatchKind::Semantic`; `SearchResponse.fallback` and `fallback_reason`.
  - `Store::search_hybrid(&SearchParams, now) -> SearchOutcome`; `Store::search` unchanged.
  - `AppState` gains the fields `semantic` and `usage`; it is built only in `server::run`.
  - No route is added and the search route line is unchanged.
- Interpretation, R5: "a topic absent from the examples" is read as positive questions about stored facts whose topics are outside the brief's example list (`research.md:9`, `:54`; scout §5), not as questions without an answer.
- Interpretation, R5: a stale or wrong-scope record counts as a failure when it ranks above the expected record. An `outdated` record ranked below its current form is allowed, because core-server shows `outdated` records by default.
- Interpretation, R6: "hybrid no worse than keyword-only on any question type" is judged on hit@5, the metric of parent AC8 where the gate comes from; hit@1 is reported. The probe lost one paraphrased hit@1 to fusion (16 → 15 of 28) while gaining four at hit@5.
- Ranking: hybrid search puts stale records (`outdated`, or past `valid_until`) after current ones but still returns them (D10). Excluding them by default would be a product change.
- Usage counts reset on `ck import --replace`, per markdown-export-import D11's classification of usage counts as record-derived (D19).
- `ck get` from an older client is not counted: it does not send `usage=true` (D16).
- After `ck model install`, `ck serve` must be restarted to load the model (D9).
- The R8 measurement on the owner's server host over the LAN is a manual run with `ck bench` (S11 measures the dev machine).
- If the real-model gate fails in S11, the choice between another model and another gate is the owner's. (Answered: the owner chose a stronger model after a guarded fusion fix; Amendment 1.)

## Amendment 1 — multilingual-e5-small (2026-12-08)

### Why
S1–S11 are built on `feat/hybrid-search` (head `ea4c84a`, base `main` @ `63a829c`; `build-report.md`). S11's real-model `ck eval` failed only G3: hybrid paraphrased hit@5 0.73 (22/30), below 0.85. G1, G2 (0.91) and G4 passed. The 50k bench met R8 on a clean rerun: p95 23.6 ms, peak 122 MB (scout §9).

The owner decided: "Try to fix the merging formula first to fix the ranking guard (option 1), if it's still not working try to find a stronger model". The fusion fix was chosen on a TUNE half of the paraphrased questions and checked on the other (HOLD) half; with the static model no fusion change improved HOLD (scout §9). A model probe then found `intfloat/multilingual-e5-small` (int8 ONNX) at hybrid 27/30 = 0.90, with `RRF_K` 20 and a vector weight of 2 chosen on TUNE only (HOLD 12/15 = 0.80; scout §9). So the owner's decision now means: switch the embedding model to multilingual-e5-small, with that fusion.

### What changes and what does not
- Changes: the static model, its WordPiece tokenizer and its loader are replaced by multilingual-e5-small's int8 ONNX export, run by ONNX Runtime linked statically through the `ort` crate, with an own SentencePiece Unigram tokenizer. Queries and stored texts get e5's `query: ` / `passage: ` prefixes. The vector floor becomes a property of the embedder. RRF uses k 20 and weighs the vector list 2. `ck model install`, `[embedding]`, `ck eval` and `ck bench` follow the new model.
- Unchanged: the brief and R6's gate (0.85); the interfaces web-view relies on (`server::routes::search_response`, `api::SearchQuery.semantic`, `api::MatchKind::Semantic`, `api::SearchResponse.{fallback, fallback_reason}`, `Store::search_hybrid`, `Store::search`); the schema (C3: model and dims are stored per row); the engine states and the queue (D7–D9); usage signals (D16); the eval fixture and questions (v1, not edited); `test-hash` for tests. No test downloads or reads the real model.
- Evidence: scout §9 and §10 (`.works/persistent-memory/work/hybrid-search/scout-context-knowledge.md`). Runtime, tokenizer, memory and latency were measured in Rust (§10.2–§10.6, §10.11); ranking numbers come from the Python replica that reproduced the Rust eval for the static model (§9).
- D1–D23, C1–C11 and S1–S11 stay as the record of what was built. Each item this amendment replaces carries an "Amended by" note. New IDs: D24–D39, C12, S12–S16.

### Decisions (Amendment 1)
- D24 — Model: `intfloat/multilingual-e5-small` (MIT; BERT encoder, 12 layers, 384 dims, 512 positions, the XLM-R vocabulary of 250 002 pieces), as the int8 ONNX export of `Xenova/multilingual-e5-small` at revision `761b726dd34fb83930e26aab4e9ac3899aa1fa78` (scout §10.1):
  - `onnx/model_quantized.onnx`: 118 308 185 bytes, sha256 `f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193`.
  - `tokenizer.json`: 17 082 730 bytes, sha256 `0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39`.
  - Graph IO: inputs `input_ids`, `attention_mask`, `token_type_ids` (int64 `[batch, sequence]`); output `last_hidden_state` (float `[batch, sequence, 384]`).
  - Model id `multilingual-e5-small@761b726/384`, in C4's format (name, 7 chars of the revision, dims).
  - Why: it is the best small model probed on the eval's 30 paraphrased questions: vector-only 26/30 (static 22/30, paraphrase-multilingual-MiniLM-L12-v2 25/30, potion-multilingual-128M 20/30), hybrid 27/30 with D30's fusion (scout §9). Cross-language: the Indonesian query `pada hari apa rilis ke produksi` is nearer its English deploy-day record than an unrelated one (0.8128 vs 0.7532, scout §10.9).
  - Rejected: MiniLM-L12 (25/30 vector-only, 24/30 hybrid); the official intfloat repo's `onnx/model_qint8_avx512_vnni.onnx` (needs AVX-512 VNNI; never run on the eval) and its f32 `onnx/model.onnx` (470 MB, over the memory budget); keeping the static model selectable (D33).
  - Supersedes D1 and D3.
- D25 — Runtime: ONNX Runtime 1.31.0 through `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["std", "download-binaries", "tls-rustls", "api-31"] }`, linked statically (scout §10.2).
  - Linking: `ort-sys`'s build script downloads pyke's prebuilt archive for the target once (`https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/x86_64-unknown-linux-gnu.tar.lzma2`, sha256 pinned in the crate's `build/download/dist.tsv`; `aarch64-unknown-linux-gnu` has its own row). It caches the extracted `libonnxruntime.a` (112 MB) in the ORT cache dir (`~/.cache/ort.pyke.io/…`) and links `static=onnxruntime` plus `stdc++`. So `ck` stays one binary. It gains a dynamic `libstdc++.so.6` (GLIBCXX ≤ 3.4.31) beside `libc`, `libm` and `libgcc_s`; `ck` already needs GLIBC 2.39 hosts, which ship it.
  - Offline build: `CARGO_NET_OFFLINE=true` (or `ORT_SKIP_DOWNLOAD`) with `ORT_LIB_LOCATION=<dir holding libonnxruntime.a>` links without network (probe: 31 s). The README documents both ways.
  - `tls-rustls` makes the build script's downloader use rustls; `ck` already builds `aws-lc-sys` (its `rustls` uses `aws-lc-rs`, `Cargo.lock`), and no OpenSSL headers are needed. The default features (`tls-native`, `ndarray`, `tracing`, `copy-dylibs`) stay off.
  - Size: the probe binary with ONNX Runtime is 24.8 MB stripped and `ck` is 13.9 MB today, so expect about 35–40 MB; S14 records the real size.
  - License: ONNX Runtime MIT; `ort` and `ort-sys` MIT OR Apache-2.0.
  - `ort` 2.0 exists only as release candidates. The exact pin keeps the API fixed, and the API used is small: `ort::init()…build()`, `Session::builder(&Environment)` and its options, `commit_from_file`, `Session::inputs()`/`outputs()`, `Tensor::from_array`, `ort::inputs!`, `Session::run`, `try_extract_tensor::<f32>()`.
  - Rejected: `tract-onnx` 0.23.11 (runs the int8 file, worst cosine 0.998 against ONNX Runtime, but takes 341 ms for a 13-token query and 10.7 s for 512 tokens on one thread: R8's p95 fails and 50k records would take days); `candle` 0.11.1 (candle-onnx lacks `MatMulInteger`, `DynamicQuantizeLinear` and `DequantizeLinear`, and its BERT needs the f32 or f16 weights, 470 or 235 MB); `ort`'s `load-dynamic` (a separate `libonnxruntime.so` to ship and find); building ONNX Runtime from source in `cargo build` (a long C++ build; `ORT_LIB_LOCATION` already accepts a self-built library).
- D26 — One ONNX Runtime session per process (`E5Model`, C12), shared by the embedding thread, search queries and the merge path:
  - `Session::run` takes `&mut self` (`ort` `src/session/run.rs:48`), so the session sits in a `Mutex`. A second session would add about 155 MB.
  - Settings: graph optimization `All`; intra-op threads `min(2, available_parallelism())` (1 when unknown); inter-op threads 1; intra-op spinning off; the CPU arena off; prepacking on; batch size 1 (no padding).
  - Evidence (scout §10.2, §10.11): the arena off saves 25 MB at 512 tokens at the same speed. Spinning off costs 1–5 ms on short inputs and nothing at 512 tokens (105.4 vs 104.9 ms), and an idle server does not spin. Prepacking off shrinks the session by 16 MB but raises the peak at 512 tokens (244 vs 235 MB) and slowed 512-token inputs in §10.2 (216 vs 177 ms). `Level1` and `Disable` optimization are slower and larger. One thread uses the same memory and indexes 60% slower (124 vs 77 ms per record); four threads index a quarter faster (59 ms) but take CPU from searches and the extraction worker on the same host.
  - Lock order: the server never embeds under the store `Mutex` (D38). Where an embedding runs inside a store call (`Store::search_hybrid`, or the merge path without a strict guard, both called directly by eval, the CLI and tests), the order is store `Mutex` → session `Mutex`. `Semantic`'s prepared-passages lock (D34) is a leaf: held only to look up or insert, never while embedding. The embedding thread takes the session `Mutex` without the store's (its own connection, D8) and the index lock only after its commit (C4). No path takes them the other way.
  - Admission (round 3 of the amendment review): queries go first. `E5Model` counts the queries waiting for the session; `embed_query` registers itself, blocks on the session `Mutex` and unregisters once it holds it. `embed` and `embed_until` (records and passages) take the session only by `try_lock` while no query is waiting, polling every 1 ms. So a query waits for at most the one inference in flight (about 15–40 ms for a finding or record of 60–150 tokens, up to about 150 ms at 512 tokens), never behind a queue of record or passage inferences; the 1 ms poll is small against an inference. `embed_until` gives up at its deadline with `Err(Expired)`, so a request's preparation never waits for the session past its budget (D38).
  - Rejected: a session pool (memory).
- D27 — Tokenizer: an own XLM-R SentencePiece Unigram implementation, `src/embedding/unigram.rs` (about 350 lines), from the verified prototype `scratchpad/e5probe/tok/src/unigram.rs` (scout §10.3):
  - It reproduces HF `tokenizers` for this `tokenizer.json`: the added-token split, the `Precompiled` charsmap normalizer (per extended grapheme cluster, shortest-prefix match), `Replace(" {2,}", " ")`, `Metaspace(▁, add_prefix_space)`, Viterbi over the pieces with f64 scores, fused `<unk>` runs, and `<s> … </s>` with truncation.
  - Probe: 3 284 of 3 284 texts give the reference ids: the 33 golden texts of scout §10.9, the 251 eval texts with their prefixes, and 3 000 random multi-script strings.
  - Memory: 22 MB resident after load (one `String` arena for the pieces, `HashMap<Box<str>, u32>`, f64 scores, the charsmap), plus a 44 MB transient while the 17 MB file is parsed. Encoding 2 080 chars takes 0.25–0.29 ms.
  - Dependencies: `unicode-segmentation = "1.13.3"` (new; MIT OR Apache-2.0). The base64 charsmap is decoded by a 25-line function; `serde_json` reads the file, the vocabulary through a streaming visitor.
  - Rejected: the `tokenizers` crate (282 MB resident for this tokenizer in the Python build of the same library, scout §9; a release candidate; onig); `sentencepiece` bindings (a C++ library, and the `.model` file is not in the pinned revision).
  - Supersedes D2.
- D28 — Texts, prefixes, pooling and length:
  - Stored records: `passage: ` + `record_text(..)` (D5 unchanged: title, aliases, body, cut to `MAX_EMBED_CHARS`). Queries: `query: ` + the trimmed query.
  - Merge findings (D18) embed as `passage: `, like the records they are compared with. With `passage: ` on both sides every reworded finding ranked its own record first (10/10; own cosine median 0.960 against 0.885 for the best other record); `query: ` on the finding also gave 10/10 with a smaller gap (0.926 vs 0.860; scout §10.8).
  - `Embedder` gains `fn embed_query(&self, text: &str) -> Option<Embedding>` with the default `self.embed(text)`; `embed` keeps embedding stored texts. `test-hash` and every test embedder keep the default, so their behavior is unchanged. `Semantic::query` calls `embed_query`. A new `Semantic::passage` gives the `embed` vector: outside the server it embeds; in the server's extraction steps it only looks up what was prepared (D34, D38). The two `semantic.query(&text)` calls in `src/store/similar.rs` (lines 103 and 179, the finding texts) become `semantic.passage(&text)`.
  - Pooling: the mean of `last_hidden_state` over every token (`<s>` and `</s>` included; at batch size 1 the attention mask is all ones), then `Embedding::from_f32` (L2-normalized, int8 with one scale). Int8 storage moved the reference cosines by at most 0.0017 (scout §10.9).
  - Length: at most 512 tokens (`<s>`, 510 pieces, `</s>`); longer texts are truncated. Title and aliases come first, so they are always embedded. No chunking: several vectors per record would multiply storage, index memory and embedding time, while the eval records are short and 26% of the bench filler reaches 512 tokens (scout §10.6).
  - `NoTokens` cannot happen with e5, because the prefix always has tokens; it stays for `test-hash`.
- D29 — The vector floor belongs to the embedder: `Embedder` gains `fn min_cosine(&self) -> f32` with the default `VECTOR_MIN_COSINE` (0.10), so `test-hash` and every existing test are unchanged. `E5Model` returns `E5_MIN_COSINE = 0.78`. `Semantic::nearest` (search and `candidates`) and `job_candidates` use it.
  - Why it must change: e5's cosines are compressed. Fixture record pairs score min 0.703, median 0.796, p90 0.833, and the best fixture match of an absent-topic query 0.724–0.862 (scout §10.7). At 0.10 every record would be a vector neighbor, so no search could return nothing (R7's zero-result log) and every merge would get 16 vector candidates.
  - How it was chosen, on TUNE's cosines only (no hit rate, nothing from HOLD): the lowest query → target cosine on TUNE (0.812) minus a 0.03 margin, rounded down to 0.01. Checks, not inputs: HOLD's lowest target is 0.788, above the floor; 5 of 20 absent-topic queries written for the probe (not in the eval) get no vector neighbor; the replica's per-type results are identical at floors 0.10, 0.75, 0.78 and 0.80, so the floor changes no eval result.
  - Amends D12: 0.10 remains the default and `test-hash`'s floor.
- D30 — Fusion: `RRF_K = 20.0` and a new `VECTOR_WEIGHT = 2.0`. Score = 1/(20 + keyword rank) + 2/(20 + vector rank), ranks 1-based; ties as before (the better keyword rank, then the item).
  - Chosen on TUNE only, under the owner's decision to fix the fusion first with an overfitting guard. The 30 paraphrased questions were split before any run: TUNE = even positions, HOLD = odd (`scratchpad/diag-hybrid/split.txt`). e5 variants, TUNE/HOLD: K 60 VW 1 13/11; K 20 VW 1 14/12; K 60 VW 2 14/12; K 20 VW 2 15/12 (27/30 = 0.90); K 10 VW 1 14/11. Other types were unchanged in every variant (scout §9). HOLD 12/15 = 0.80 is the honest estimate for unseen paraphrases (Open items).
  - The same `fuse` serves search (D10) and merge candidates (D18). With these weights a vector-only candidate at vector rank 21 or better outranks a keyword-only rank 1 (2/41 > 1/21; rank 22 ties and the keyword rank wins). In the merge, each reworded finding's own record was vector rank 1 (scout §10.8), so a true duplicate stays in the top 5; a record found only by keyword can drop behind vector neighbors. Separate merge weights would keep two formulas for one similarity, and no probe favors them.
  - Built suite with these weights (scout §10.10): 758 passed, 1 failed, `fusion_is_rrf`, whose expectations encode equal weights. S13 rewrites it.
  - Amends D10 step 5 and D20's rule for these two constants and D29's floor: they were chosen on TUNE with the HOLD guard. No other constant is tuned, no question changes, and R6's thresholds stay.
- D31 — Loading and failure:
  - `E5Model::load(dir, spec)` runs: the CPU check, the ONNX Runtime environment, the session (before the tokenizer: the session's load transient then passes before the tokenizer's, scout §10.2), the IO check, the tokenizer.
  - CPU: pyke's x86_64 build needs AVX2; without it ONNX Runtime dies with SIGILL, and `ort` only prints a warning (`src/environment.rs:418`). A SIGILL would kill `ck serve`. So on x86_64, when `std::arch::is_x86_feature_detected!("avx2")` is false, `load` returns `Err("this CPU lacks AVX2, which the bundled ONNX Runtime needs")` before any ONNX Runtime call, and the engine is `Failed` with keyword fallback (R3).
  - Environment: `ort` allows one per process (`build()` fails with "only one environment is allowed per process", `src/environment.rs:516`). A `static OnceLock<Result<Environment, String>>` builds it once (`with_name("ck")`, telemetry off) for every session.
  - IO check: inputs named `input_ids`, `attention_mask` and `token_type_ids` with int64 elements; an output `last_hidden_state` with f32 elements whose last dim is `spec.dims`. Otherwise `Err("<path>: unexpected model inputs or outputs: <what>")`.
  - Tokenizer check: D27's structure with `spec.vocab` pieces; otherwise `unsupported tokenizer.json: …`.
  - A file that is not ONNX fails with ONNX Runtime's `Load model from <path> failed:Protobuf parsing failed.`, an `Err` without panic (scout §10.4).
  - Runtime: an `Err` from `Session::run` or from the output extraction panics with `onnx runtime: <error>`. The existing `catch_unwind` around every embed (`Semantic::query`, `Semantic::passage`, `embed_pending`; C4, C5) turns it into `Failed("embedding panicked: onnx runtime: …")` with keyword fallback, and the batch applies nothing (D8). Locks recover from poisoning (C4).
  - Rejected: changing `Embedder::embed` to return a `Result` (every embedder and call site changes for the same outcome).
- D32 — Install and configuration:
  - `[embedding] model = "multilingual-e5-small"` is the default (`EmbeddingModel::E5Small` replaces `StaticMultilingual`); `"none"` and `"test-hash"` are unchanged. The default dir is `<data dir>/ck/models/multilingual-e5-small`. The old name `static-similarity-mrl-multilingual-v1` becomes an unknown model (`… unknown model "…"; use multilingual-e5-small, none or test-hash`).
  - `ModelFile` gains `repo_path`, the file's path inside the Hugging Face repository. The download URL is `HF_BASE` + `/Xenova/multilingual-e5-small/resolve/<revision>/` + `repo_path`; both pinned URLs answer `302` with an absolute CDN location whose `x-linked-size` and `x-linked-etag` equal the pins (scout §10.1), which the existing redirect handling follows.
  - `install_from_dir` reads `<from>/<repo_path>`, the repository's own layout (`tokenizer.json`, `onnx/model_quantized.onnx`), so `--from` takes a `git clone` or a `huggingface-cli download` of the repository. Installed files sit flat in the model dir under `name` (`tokenizer.json`, `model_quantized.onnx`).
  - The download is about 135 MB, once (436 MB before).
- D33 — The static model is removed, not kept as an option: `src/embedding/static_model.rs`, `src/embedding/wordpiece.rs`, `install::STATIC_MULTILINGUAL_FILES`, `EmbeddingModel::StaticMultilingual`, the `unicode-normalization` and `unicode_categories` dependencies, and their tests.
  - Consumers on the branch (all changed in S15): `src/embedding/mod.rs` (module lines), `src/embedding/sync.rs`, `src/embedding/install.rs`, `src/config.rs`, `src/cli/eval_commands.rs`, `src/bench.rs`, `tests/embedding_cli.rs`, `tests/embedding_server.rs`, `Cargo.toml`, and `README.md` (S16). S15's deletion check searches every reference form and builds.
  - Why: it fails R6; nobody runs it (hybrid-search is unmerged); keeping it means two tokenizers, two loaders and two manifests to maintain.
- D34 — Prepared passage embeddings, kept per job (round 2 of the amendment review replaced round 1's first-in-first-out cache): `Semantic` holds `prepared`, the passage embeddings of findings keyed by job id, then by the sha256 of the passage text (`sha2`, already a dependency). Only `Semantic::prepare` adds entries, outside the store lock (D38), and adding never removes one. Apart from a model change (below), entries are removed only when the server enters a strict step under the store `Mutex` (`Semantic::strict`, D38): it keeps the jobs the running request prepared plus the most recently prepared other jobs, `PREPARED_JOBS = 64` jobs in all. Entries belong to the embedder that made them (`Prepared.model`): a lookup under another model id is a miss, `prepare` under another model id starts over, and `install` clears them.
  - Why: the merge path embeds the same finding texts again and again: `decide` and `final_check` each call `fill_job_findings` and `candidate_records` (`src/store/jobs.rs:646, 648, 700, 701`), and the judge path fills again (`jobs.rs:1067, 1657`). Both functions embed the same text (`CandidateQuery::of` copies the finding's title, aliases and body). e5 takes about 15 ms for a 60-token finding (the static model under 0.1 ms), so a 10-finding job spent about 1 s in repeats. Prepared once, a finding is embedded once per process, about 150 ms for that job, outside the store lock.
  - Why per job and not a text capacity: findings accumulate across a job's parts without a job-wide limit (`MAX_FINDINGS` = 50 is per part, `src/extract/output.rs:10`). One job can exceed any text capacity, and then the step's own pass evicts what it needs next (round 2: with 4 097 texts in a first-in-first-out cache every lookup misses). Whole jobs are dropped instead, never while a step runs and never one the running request prepared.
  - Memory: about 0.5 KB per finding (384 int8 values, the key, map overhead); 64 jobs of 100 findings is about 3 MB. A job's entries grow with its stored findings, whose text (up to about 4 KB each) its progress already holds.
- D35 — Indexing time and the bench wait:
  - e5 embeds a bench record (350 tokens on average, 26% at 512) in about 77 ms with 2 threads, so 50 000 records take about 64 min (scout §10.11; 1 thread 103 min). Records are applied in batches of `EMBED_BATCH` (256, about 20 s each), and status's `indexed` moves per batch.
  - The engine stays `indexing` until the backlog is done, and search answers from keywords meanwhile (D9 unchanged; the brief's edge case). The owner's real store is far smaller than 50k.
  - Tests run inference only on the tiny test model; the 2-worker test rule is unaffected.
  - `ck bench run` waits up to `READY_WAIT = 3 h` (was 600 s) until embedding is `ready` with nothing pending. Every 60 s it reports `waiting for embeddings: <state>; <indexed> indexed, <pending> pending`. On timeout: `Err("embedding did not become ready within 3 h (<indexed> indexed, <pending> pending); the server keeps indexing, so run ck bench run again")`. `disabled`, `missing` and `failed` still fail at once (C10 step 1).
- D36 — Upgrade of an existing install:
  - hybrid-search is unmerged, so no released `ck` has static vectors, and the merged children store none. Only development stores (the S11 runs) have them.
  - First start with e5 on such a store: `queue_missing_vectors("multilingual-e5-small@761b726/384")` queues every record (their `record_vectors.model` is the static id), `load_vectors(<e5 id>, 384)` loads none, and the engine stays `indexing`, with keyword search, until every record is re-embedded. Each re-embed overwrites the record's single `record_vectors` row (`ON CONFLICT(record_id) DO UPDATE`), so no static vector is loaded or left behind. No migration is needed (C3 stores model and dims per row).
  - The static model's files (`<data dir>/ck/models/static-similarity-mrl-multilingual-v1`, 436 MB) are no longer read. `ck` does not delete them; the README says they can be removed.
  - A `server.toml` that names the static model fails at start with D32's unknown-model error, which names the valid models.
- D37 — R8 budget with e5:
  - Memory (scout §10.5, §10.11): the session plus tokenizer settle at about 217 MB after 1 800 sequential bench records with 2 threads (flat from record 600), and the session load peaks at about 232 MB before any vector exists. The server without a model is 13.2 MB at 50k records; 50k vectors (384 bytes) and their ids add about 25 MB. Estimate: about 255–270 MB at the end of indexing, the load peak lower; a margin of about 30–45 MB under 300 MB. `MALLOC_ARENA_MAX=2`, prepacking off and 1 thread did not lower the peak.
  - Latency: a 13-token query embeds in about 4–6 ms and a 69-token one in about 16–18 ms with 2 threads (load average 6–12). The S11 rerun's p95 was 23.6 ms, so the e5 p95 should land near 40–45 ms, against 100 ms. A search's query embedding can wait for one other embedding on the session (a background record or a finding being prepared, about 100–150 ms at 512 tokens), without holding the store lock (D38); the bench writes no records while timing (its worker returns no findings, C10), and S16 measures a 50-finding preparation separately.
  - Process start: linking ONNX Runtime adds about 1.2 ms to every `ck` process (2.45 vs 1.30 ms for a binary that exits at once, scout §10.11). `ck bench run` times `ck search` processes from spawn to exit, so this cost is inside the measurement.
  - Under extraction (round 3 of the amendment review): R8 measures with "one extraction job running", and with e5 that job's findings and new records are inferred on the same session as the queries. A query then waits for at most the inference in flight (D26 admission): about 15–40 ms for typical findings and records, up to about 150 ms for a 512-token one. Before this amendment the bench's worker submitted no findings (C10), so it never measured that wait; D39 makes the certifying run submit findings.
  - S16's 50k bench is the check, with findings (D39). A peak of 300 MB or more, or a p95 of 100 ms or more, stops S16 and is reported for the owner, like D20. No setting is changed to pass.

- D38 — The server never runs inference while it holds the store `Mutex` or a write transaction (rounds 1 and 2 of the amendment review). With the static model embedding cost under 0.1 ms; with e5 a cold finding costs about 15–150 ms, and the merge path runs inside `run_store` (`src/server/mod.rs:123`) and, for the last extract part, inside `submit_step`'s transaction after its first write (`src/store/jobs.rs:1325, 1598, 1633`). Fifty findings of 512 tokens would hold both for 6–7 s, blocking every API request and making other connections (the embedding thread, `ck import`) hit the 2 s busy timeout. Findings accumulate across parts, so decide's count is unbounded per job.
  - Searches: `routes::search_response` embeds the query first, in `spawn_blocking` without the store lock (`state.semantic.query(trimmed)`; `AppState.semantic` is the store's `Semantic`, C7), then calls the new `Store::search_hybrid_with(&params, now, query: QueryVector)` inside `run_store`. `search_hybrid_with` is `search_hybrid`'s pipeline with the given query in place of `semantic.query(..)`; the state re-check and every fallback are unchanged. `Store::search_hybrid(&params, now)` keeps its signature and embeds inside, for eval, tests and direct callers (web-view calls `search_response`). Its results equal `search_hybrid_with` given the same query (S13 test).
  - Extraction steps run strict, and an unprepared passage aborts the step:
    - `Semantic::strict(&self, keep: &[i64]) -> StrictGuard<'_>` removes prepared entries as D34 says, then, until the guard drops, makes `Semantic::passage` lookup-only: the prepared embedding of the text under any job; `NotReady` when the engine is not `Ready` (keyword-only, as today); `Err(NotPrepared { text })` on a miss. It never embeds. The server takes the guard after locking the store and drops it before unlocking, around one `claim_step` or `submit_step`. The merge path is `passage`'s only caller (`src/store/similar.rs:103, 179`), so in the server every passage lookup runs under a guard. Eval, the CLI and tests that call the store directly take no guard, and `passage` embeds as `query` does today.
    - `src/store/similar.rs` returns a miss as `StoreError::NotPrepared { job: None, text }` through `?`; `claim_attempt` and `submit_step` add their job id (`StoreError::in_job`). The error leaves the step's transaction uncommitted, and rusqlite rolls it back on drop (`unchecked_transaction`, `jobs.rs:1299, 1325`), so the step leaves no lease, progress, record or failure event. `claim_step` commits `job_tick` first (`jobs.rs:1295`); its releases, retries and enqueues are due anyway, and the next attempt repeats them as no-ops. A claim's earlier `Again` attempts (`jobs.rs:1030–1034, 1060–1064`) each finished a job and stay committed.
    - The step is its own revalidation: whatever job it selects and whatever findings that job holds when it runs, an unprepared passage aborts it before anything commits. A failed job that `job_tick` requeues inside the claim (`jobs.rs:1222`) is named by its own miss.
  - `Semantic::prepare(&self, job: i64, texts: &[String], deadline: Option<Instant>) -> Preparation` (`Done`, `OutOfTime { done, total }`, `NotReady`) runs outside the store lock and only when `Ready`. Per text: an entry under any job is copied to `job`; else, if the deadline has passed, it returns `OutOfTime`; else it embeds (`embed_until(text, deadline)` with a deadline, `embed` without; `query`'s `catch_unwind` and `Failed` handling, D31) and inserts. `Err(Expired)` gives `OutOfTime`; a panic gives `NotReady`.
  - `server::jobs::run_prepared` replaces the single locked call of the four callers (the `claim` and `submit` handlers, `ServerHost::claim` and `submit`):
    1. A submit first prepares its own job: lock the store, `list(store, job)`, unlock, `prepare`. So each extract part prepares its new findings, and the last part's `decide` finds the earlier ones ready.
    2. Lock the store. If the request has a deadline and it has passed, unlock and return `Preparing` (step 3's text) without running the step. Else take `strict(&<jobs this request prepared>)`, run the step, drop the guard.
    3. On `Err(NotPrepared { job: Some(j), text })`: `list(store, j)` plus `text`, unlock, `prepare(j, ..)`. `Done` or `NotReady` → step 2 again (after `NotReady` the step runs keyword-only). `OutOfTime { done, total }` → `Err(StoreError::Preparing("the server is still embedding the findings of job <j> (<done> of <total>); send the request again"))`.
    4. Any other result is returned. After `PREPARE_ROUNDS = 8` rounds, the same `Preparing` error.
    - `list` is `Store::submit_passages(job, lease, output)` for a submit's own job and `Store::job_passages(job)` otherwise.
    - `Store::submit_passages(job, lease, output) -> Result<Vec<String>, StoreError>`: read-only (no transaction, no write). For a job at step `extract` with a matching lease: the passage texts of the stored findings plus those of `parse_extract(output, <the current part's turns>, <scope>)`'s findings, built with the same helpers `submit_extract` uses, so the texts are exactly what `decide` embeds. At step `judge`: the stored findings' texts. Any error (unknown job, lease, unparsable output) gives an empty list; `submit_step` reports it as today.
    - `Store::job_passages(job) -> Result<Vec<String>, StoreError>`: read-only; the passage texts of the job's stored findings; an unknown job gives an empty list.
    - Passage text = `record_text(title, aliases.join("\n"), body)` of the finding's content, the text `fill_job_findings` and `candidates` embed.
  - Deadline: the HTTP handlers pass `request start + state.prepare_budget` (`AppState.prepare_budget`, `PREPARE_BUDGET = 15 s` in `serve`; the client's global timeout is 30 s, `src/client.rs:12`). `prepare` embeds with `embed_until`, which gives up waiting for the session at the deadline (D26), and starts no embedding after it; an embedding admitted before the deadline runs to its end (up to about 150 ms). Step 2 checks the deadline after it holds the store lock, so no step starts after the deadline, however long the preparation or the store lock took; a started step takes milliseconds (no inference). A step writes a lease only when it runs with every passage it needs prepared, so a claim answered `preparing` created no lease, and a claim that created one started before the deadline, 15 s inside the client's timeout. (Round 3: a deadline checked only before each embedding did not bound a wait for the session behind other inference.) What a request embedded stays prepared for its job (D34), and the next request continues from there. `ServerHost` runs inside the server with no HTTP timeout and passes no deadline.
  - Claims prepare only the job their step selected (the job that missed). Other active jobs, including ones the worker's providers cannot take, are never embedded for a claim (round 2: warming every active job could take 37–44 s before the claim).
  - `StoreError::Preparing` → HTTP 503, code `preparing`. Client: `error_from_body` (`src/client.rs:277`) gives `ClientError::Preparing(message)` for a 503 whose code is `preparing`; every other 503 (such as `store_busy`) stays `Rejected`, so other commands and their exit codes are unchanged. Worker: `host_error` (`src/worker.rs:26`) maps `Preparing` to `HostError::Retry(String)`. `run_worker` reports the message, waits one poll interval and sends the same request again: a claim in one-shot and follow mode; a submit with the same lease and output, until another answer (`LeaseLost` once the lease has expired, as today) or `stop`. Without this, a `preparing` answer would end a one-shot run and, in follow mode, drop the step's model output.
  - Rejected: round 1's warm-up into a first-in-first-out cache with a miss embedding under the lock (eviction and unwarmed due retries break the guarantee); warming every active job before a claim (unbounded, and mostly jobs the claim never takes); a job step of its own for `decide` (changes extraction-worker's state machine); dropping the vector candidates of a missed passage (silent recall loss and Final check churn); raising the client's 30 s timeout for every endpoint.
- D39 — The bench's extraction job submits findings (round 3 of the amendment review; amends C10's canned worker):
  - `ck bench run --findings <n>` (default 10; 0 to 50, else exit 2). Extract steps answer `{"summary": "ck bench extraction step", "findings": [...]}` with n findings: kind `fact`; title `ck bench finding <job>-<claim>-<i>`; a body of 1 000 chars of eval-question words from a per-finding offset, so every finding text is new and unprepared; no aliases or links; one quote `{"turn": 0, "text": "ck bench filler"}`. Judge steps answer `{"decisions": [...]}` with `{"finding": <i>, "relation": "new"}` for every entry of the prompt's `findings` array (`judge_prompt`, `src/extract/prompt.rs:187`). `n = 0` keeps today's empty answers.
  - `bench_turns` (`src/bench.rs:151`) starts every turn with `ck bench filler. `, so the quote is in every part and `parse_extract` keeps every finding (it searches the part's turns when the named turn lacks the quote, `src/extract/output.rs:150–157`).
  - Load: a 1 000-char body is about 250 tokens, about 60–70 ms of passage inference with 2 threads (scout §10.11: 77 ms for 350-token records), so 10 findings are about 0.7 s per extract step, every `--step-secs` (2 s) plus the submit. A real job's model steps take tens of seconds, so this is denser than one real job. Judge `new` decisions create records, which the embedding thread then infers, as in a real job.
  - The worker resends a claim or submit answered `preparing` (D38) after 200 ms; it is not an error.
  - Overlap: the worker counts `overlapping_submits` and `overlapping_findings`: submits with findings that started after `measuring` was set and got an answer before it was cleared, so their preparation ran while searches ran. The report's extraction line adds them: `extraction: 9 steps during the searches (0 worker errors), 3 submits with 30 findings overlapping; job running at the end: yes; failed jobs: 0`.
  - R8 conditions add, after the worker conditions: `findings == 0` → `the extraction worker submitted no findings (--findings 0 is a baseline)`; `findings > 0 && overlapping_submits == 0` → `no findings were embedded during the searches`. So only a run with findings can certify R8, and `--findings 0` is the baseline that S16 also reports.
  - Rejected: keeping the empty-findings worker as the R8 check (it never measures the query's wait behind finding inference); a separate in-process measurement (not R8's setup over the network).

### C12 — Contracts (Amendment 1)
Layout changes (C1, C2):

| Path | Holds |
|---|---|
| `Cargo.toml` | adds `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["std", "download-binaries", "tls-rustls", "api-31"] }` and `unicode-segmentation = "1.13.3"`; removes `unicode-normalization` and `unicode_categories` |
| `src/embedding/unigram.rs` (new) | `Unigram` (`from_tokenizer_json`, `encode`); private `Charsmap`, `base64_decode`; `#[cfg(test)] pub(crate) fn tiny_tokenizer_json` |
| `src/embedding/e5.rs` (new) | `E5Spec`, `E5_SMALL`, `E5_MIN_COSINE`, `MODEL_FILE`, `TOKENIZER_FILE`, `E5Model`, `check_cpu`; `#[cfg(test)] pub(crate) fn write_tiny_onnx` |
| `src/embedding/mod.rs` | `pub mod e5; pub mod unigram;` (no `static_model`, `wordpiece`); `Embedder::{embed_query, min_cosine}` with defaults; `Semantic::{passage, prepare, strict, min_cosine}`; `Preparation`, `NotPrepared`, `StrictGuard`, `PREPARED_JOBS` |
| `src/embedding/install.rs` | `ModelFile.repo_path`; `E5_SMALL_FILES` replaces `STATIC_MULTILINGUAL_FILES`; `install_from_dir` reads `<from>/<repo_path>` |
| `src/embedding/sync.rs` | an `E5Small` branch replaces `StaticMultilingual` |
| `src/store/hybrid.rs` | `RRF_K = 20.0`, `VECTOR_WEIGHT = 2.0`; `fuse` weighs the vector list; `Store::search_hybrid_with` (new, D38) |
| `src/store/mod.rs` | `StoreError::{NotPrepared, Preparing}`, `StoreError::in_job`, `From<NotPrepared>` (D38) |
| `src/store/jobs.rs` | `Store::submit_passages`, `Store::job_passages` (new, read-only); `claim_attempt` and `submit_step` name their job in `NotPrepared` (D38) |
| `src/server/routes.rs` | `search_response` embeds the query before `run_store` and calls `search_hybrid_with` (signature unchanged) |
| `src/server/jobs.rs` | `run_prepared`, `PREPARE_ROUNDS` (new); the `claim` and `submit` handlers and `ServerHost::claim`/`submit` run their step through it (D38) |
| `src/server/mod.rs` | `AppState.prepare_budget`, `PREPARE_BUDGET`; `ApiError` from `Preparing` and `NotPrepared`; `test_state` uses the store's `Semantic` when it has one (tests only) |
| `src/client.rs` | `ClientError::Preparing` for a 503 `preparing` (D38) |
| `src/cli/mod.rs` | `client_failure` prints `Preparing` like `Rejected` with HTTP 503 |
| `src/worker.rs` | `HostError::Retry`; `host_error` maps `ClientError::Preparing` to it; `run_worker` sends a `Retry`-answered request again (D38) |
| `src/store/similar.rs` | findings through `semantic.passage`; `job_candidates` uses `semantic.min_cosine()` |
| `src/config.rs` | `EmbeddingModel::E5Small`; `DEFAULT_EMBEDDING_MODEL = "multilingual-e5-small"` |
| `src/cli/eval_commands.rs` | `model_install` and `eval` for `E5Small` |
| `src/bench.rs` | `[embedding]` for `E5Small` in the bench config; the pinned model id from `E5_SMALL`; `READY_WAIT`, `waiting_line`; D39's findings, overlap counts and shortfalls |
| `src/cli/mod.rs`, `src/cli/eval_commands.rs` | `bench run --findings` (D39) |
| `README.md` | model, build, install and upgrade notes (S16) |

`unigram.rs` (D27):
- `pub struct Unigram { ids: HashMap<Box<str>, u32>, scores: Vec<f64>, max_piece_bytes: usize, unk_id: u32, unk_score: f64, charsmap: Charsmap, specials: Vec<(String, u32)>, bos_id: u32, eos_id: u32 }`.
- `pub fn from_tokenizer_json(text: &str, expected_vocab: usize) -> Result<Unigram, String>` requires:
  - `model.type == "Unigram"`, an `unk_id`, `byte_fallback` false or absent, and exactly `expected_vocab` `[piece, score]` pairs, `<s>` and `</s>` among them;
  - `normalizer` = `Sequence[Precompiled{precompiled_charsmap}, Replace{pattern: {Regex: " {2,}"}, content: " "}]`;
  - `pre_tokenizer` = `Metaspace` with `replacement` `▁`, `add_prefix_space: true` or `prepend_scheme: "always"`, and `split` absent or true;
  - every `added_tokens` entry `special: true, normalized: false`, without `lstrip`, `rstrip` or `single_word`.
  - Errors: `tokenizer.json is not JSON: <e>`; `unsupported tokenizer.json: <field> is <value>, expected <x>`; `unsupported tokenizer.json: precompiled_charsmap is not valid base64` or `… is truncated`.
- `unk_score = min(scores) − 10`.
- `pub fn encode(&self, text: &str, max_tokens: usize) -> Vec<u32>`: scout §10.3 steps 1–7 (the prototype's algorithm), with the charsmap layout and walk of scout §10.3.

`e5.rs` (D24, D26, D28, D31):
- `pub struct E5Spec { pub name: &'static str, pub revision: &'static str, pub vocab: usize, pub dims: usize, pub max_tokens: usize }`.
- `pub const E5_SMALL: E5Spec = E5Spec { name: "multilingual-e5-small", revision: "761b726dd34fb83930e26aab4e9ac3899aa1fa78", vocab: 250_002, dims: 384, max_tokens: 512 };`
- `pub const E5_MIN_COSINE: f32 = 0.78; pub const MODEL_FILE: &str = "model_quantized.onnx"; pub const TOKENIZER_FILE: &str = "tokenizer.json";`
- `pub struct E5Model { model_id: String, dims: usize, max_tokens: usize, tokenizer: Unigram, session: Mutex<ort::session::Session>, waiting_queries: AtomicUsize }`.
- `pub fn check_cpu(has_avx2: bool) -> Result<(), String>`: `Err` with D31's text when false. `load` calls it with `is_x86_feature_detected!("avx2")` on x86_64 only.
- `pub fn load(dir: &Path, spec: &E5Spec) -> Result<E5Model, String>`: D31's order and checks; D26's settings.
- `fn vector(&self, prefixed: &str, admit: Admission) -> Result<Option<Embedding>, Expired>` with private `enum Admission { Query, Background, Until(Instant) }`: `ids = tokenizer.encode(prefixed, max_tokens)`; `[1, n]` int64 tensors (`input_ids`, an all-ones `attention_mask`, a zero `token_type_ids`); take the session per D26's admission (`Query`: register in `waiting_queries`, `lock`, unregister; `Background`: poll `try_lock` every 1 ms while `waiting_queries == 0`; `Until(d)`: the same, `Err(Expired)` once `d` has passed), recovering from poisoning; `run`, extract `[1, n, dims]` f32 (an `Err` panics, D31); the mean over the n rows; `Embedding::from_f32`.
- `impl Embedder for E5Model`: `model_id` = `"<name>@<revision[..7]>/<dims>"`; `dims`; `embed(text)` = `vector(&format!("passage: {text}"), Background)`; `embed_until(text, d)` = `vector(&format!("passage: {text}"), Until(d))`; `embed_query(text)` = `vector(&format!("query: {text}"), Query)`; `min_cosine` = `E5_MIN_COSINE`. (`Query` and `Background` never give `Expired`.)

`mod.rs` (D28, D29, D34, D38):
- `trait Embedder { …; fn embed_query(&self, text: &str) -> Option<Embedding> { self.embed(text) } fn embed_until(&self, text: &str, deadline: Instant) -> Result<Option<Embedding>, Expired> { Ok(self.embed(text)) } fn min_cosine(&self) -> f32 { VECTOR_MIN_COSINE } }`; `pub struct Expired;`.
- `#[cfg(test)] pub(crate) struct HeldEmbedder { inner: TestHash, pub(crate) session: Mutex<()> }`: `embed` locks `session`; `embed_until` polls `try_lock` every 1 ms and gives `Err(Expired)` at the deadline; a test holds `session` to play another caller.
- `Semantic::query` calls `embed_query`; nothing else in it changes.
- `pub struct NotPrepared { pub text: String }`; `pub enum Preparation { Done, OutOfTime { done: usize, total: usize }, NotReady }`; `pub const PREPARED_JOBS: usize = 64;`.
- New fields: `prepared: Mutex<Prepared>` with `Prepared { model: String, clock: u64, jobs: HashMap<i64, JobPassages> }` and `JobPassages { touched: u64, map: HashMap<[u8; 32], Option<Embedding>> }` (private; `None` = no tokens, `test-hash` only; `touched` is set from `clock` by `prepare`); `strict: AtomicBool`. `install` clears `prepared`.
- `pub fn passage(&self, text: &str) -> Result<QueryVector, NotPrepared>`: not `Ready` → `Ok(NotReady(reason))`. Strict: an entry under any job, when `Prepared.model` is the embedder's id → `Ok(Vector)` (`Ok(NoTokens)` for `None`), else `Err(NotPrepared)`. Not strict: `Ok` of `query`'s handling, calling `embed`.
- `pub fn prepare(&self, job: i64, texts: &[String], deadline: Option<Instant>) -> Preparation`: D38; under another model id it first clears `prepared` and records the new id.
- `pub fn strict(&self, keep: &[i64]) -> StrictGuard<'_>`: under another model id it clears `prepared`; then it drops every job but `keep` and the most recently touched others, `PREPARED_JOBS` jobs in all; then it sets `strict`. `StrictGuard`'s `Drop` clears it. A `debug_assert!` checks that no guard is live.
- `pub fn min_cosine(&self) -> f32`: the installed embedder's, else `VECTOR_MIN_COSINE`. `nearest` passes it instead of the constant.

`install.rs` (D32):
- `pub struct ModelFile { pub name, pub url_path, pub repo_path, pub size, pub sha256 }` (all `&'static str` but `size: u64`).
- `pub const E5_SMALL_FILES: [ModelFile; 2]`:
  - `tokenizer.json`: `repo_path` `tokenizer.json`, 17 082 730 bytes, `0b44a9d7…14ebdf4c39`.
  - `model_quantized.onnx`: `repo_path` `onnx/model_quantized.onnx`, 118 308 185 bytes, `f80102d3…98c193`.
  - `url_path` = `/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78/<repo_path>`.
- `install_from_dir` opens `source.join(file.repo_path)` (today `source.join(file.name)`, `install.rs:56`); its error names that path.

`config.rs` (D32): `pub enum EmbeddingModel { None, E5Small, TestHash { concepts } }`; `name()` gives `E5_SMALL.name` for `E5Small`; `DEFAULT_EMBEDDING_MODEL = "multilingual-e5-small"` (`config.rs:972`).

`sync.rs`: the `E5Small` branch: `!installed(&config.dir, &E5_SMALL_FILES)` → `Missing` with the same stderr line; else `Loading`, then `E5Model::load(&config.dir, &E5_SMALL)` → `Failed(e)` and a stderr line on `Err`.

`eval_commands.rs`: `model_install` accepts `E5Small` with `E5_SMALL_FILES`; `eval` loads `E5Model` (missing files → exit 2 as today).

`bench.rs`:
- The bench `server.toml`'s `[embedding]` table writes `dir` for `E5Small` (`bench.rs:140`).
- `r8_shortfalls`' pinned id is `E5_SMALL`'s model id (`bench.rs:857–864`).
- `pub const READY_WAIT: Duration = Duration::from_secs(3 * 3600);` replaces the 600 s (`bench.rs:584, 604`). `pub fn waiting_line(embedding: &EmbeddingStatus) -> String` gives D35's progress text; `run` reports it every 60 s while it waits.
- D39: `run(client, searches, step, findings, report)`; `pub fn bench_extract_output(findings: usize, job: i64, claim: usize, words: &[String]) -> String` and `pub fn bench_judge_output(prompt: &str) -> Result<String, String>`; `BenchReport` gains `findings: usize`, `overlapping_submits: usize`, `overlapping_findings: usize`; `render` and `r8_shortfalls` per D39; `bench_turns` prefixes `ck bench filler. `.

`hybrid.rs` (D30): `pub const RRF_K: f64 = 20.0; pub const VECTOR_WEIGHT: f64 = 2.0;`; `fuse` adds `VECTOR_WEIGHT / (RRF_K + rank)` per vector item. Its signature and tie rules are unchanged.

Inference outside the store lock (D38):
- `hybrid.rs`: `pub fn search_hybrid_with(&self, params: &SearchParams, now: Timestamp, query: QueryVector) -> Result<SearchOutcome, StoreError>`. `search_hybrid` and `search_hybrid_with` share one private body that takes `Option<QueryVector>` and, when `None`, calls `semantic.query(trimmed)` at today's point (after the exact groups, inside the snapshot).
- `store/mod.rs`: `StoreError::NotPrepared { job: Option<i64>, text: String }` and `StoreError::Preparing(String)`; `impl From<NotPrepared> for StoreError` (`job: None`); `pub fn in_job(self, job: i64) -> StoreError` fills a `None` job and returns any other error unchanged. `Display`: `no prepared passage for job <j>` and the `Preparing` message.
- `jobs.rs`: `pub fn submit_passages(&self, job: i64, lease: &str, output: &str) -> Result<Vec<String>, StoreError>` and `pub fn job_passages(&self, job: i64) -> Result<Vec<String>, StoreError>`, both plain reads on `self.conn` (no transaction). `claim_attempt` maps the errors of the row it processes with `in_job(row.id)`; `submit_step` maps with `in_job(job)`.
- `server/jobs.rs`: `pub(crate) const PREPARE_ROUNDS: usize = 8;` and `pub(crate) fn run_prepared<T>(store: &Mutex<Store>, deadline: Option<Instant>, first: Option<i64>, list: impl Fn(&Store, i64) -> Result<Vec<String>, StoreError>, step: impl FnMut(&mut Store) -> Result<T, StoreError>) -> Result<T, StoreError>`: D38's loop. It clones `store.semantic()` under its first lock and runs `step` unguarded when the store has none. A `list` error is returned. The handlers run it in `spawn_blocking` in place of `run_store` (a `JoinError` maps to `run_store`'s 500); `ServerHost` calls it directly, and its `host_error` maps `Preparing` to `Failed` (with no deadline only the round cap gives it).
- `server/mod.rs`: `pub prepare_budget: Duration` in `AppState`; `pub const PREPARE_BUDGET: Duration = Duration::from_secs(15);` set by `serve` and `test_state`; `From<StoreError> for ApiError` maps `Preparing` to 503 `preparing` and `NotPrepared` (never expected outside `run_prepared`) to 500 `store_error`.
- `client.rs`: `ClientError::Preparing(String)`; `error_from_body` returns it for status 503 with body `error` = `preparing`. `cli::client_failure` maps it to `Failure::error("<message> (server <url>, HTTP 503)")`, the `Rejected` text.
- `worker.rs`: `HostError::Retry(String)`; `host_error` maps `ClientError::Preparing` to it; `run_worker` per D38, waiting with `sleep_until_poll`.
- `routes.rs` `search_response`: after validation, `let query = spawn_blocking(move || semantic.query(&text))` with `state.semantic`, then `run_store(move |store| store.search_hybrid_with(&params, model::now(), query))`. A `JoinError` maps to the same 500 `store_error` as `run_store`'s.

### Steps (Amendment 1)
Commands as in Tests (`…` = `timeout 30m unshare -Urpf --mount-proc`). The suite stays the gate at every Verify. The first build after S14 needs network once for the ONNX Runtime archive (D25); `unshare -Urpf` keeps the host network.

#### S12 — The SentencePiece Unigram tokenizer [R1, edge: query in another language, support]
- Check first: `git log --oneline -1` on `feat/hybrid-search` is `ea4c84a` or a descendant, and the suite is green.
- Tests first (`src/embedding/unigram.rs`). The `#[cfg(test)]` helper `tiny_tokenizer_json(pieces: &[(&str, f64)], charsmap: &[(&str, &str)]) -> String` writes a `tokenizer.json` with the five special tokens (`<s>` 0, `<pad>` 1, `</s>` 2, `<unk>` 3, `<mask>` last), the given pieces, and a charsmap built with scout §10.3's double-array recipe, base64-encoded by a test-local encoder.
  - `charsmap_takes_the_shortest_prefix`: keys `a` → `X` and `ab` → `Y`: `ab` gives `X`; with `A` → `a`, `Az` gives `a`; a byte without a key gives no match; a NUL ends the walk.
  - `normalizes_graphemes_then_chars`: a key for `e\u{301}` (one 3-byte grapheme) replaces the grapheme; a grapheme of 6 bytes or more is mapped char by char.
  - `collapses_spaces_and_prefixes_metaspace`: `"a  b"` gives the pieces `▁a`, `▁b`.
  - `viterbi_picks_the_best_total_score`: pieces `▁ab` (−5), `▁a` (−1), `b` (−1) → `▁a`, `b`; with `▁ab` at −2 (a tie) `▁ab` stays, because a later path must be strictly better.
  - `unknown_chars_fuse_into_one_unk`: two adjacent chars without single-char pieces → one `<unk>`.
  - `special_tokens_split_first`: `a<s>b` → `[0, ▁a, 0, ▁b, 2]`; `</s>` inside text gives id 2, and text around it is tokenized as separate segments.
  - `blank_and_empty_text`: `""` → `[0, 2]`; `"   "` → `[0, ▁, 2]` (the reference gives `[0, 6, 2]`).
  - `truncates_to_max_tokens`: 10 pieces with `max_tokens` 6 → `<s>`, the first 4 pieces, `</s>`.
  - `rejects_unsupported_tokenizer_json`: one error each, naming the field: a WordPiece model, `byte_fallback: true`, a normalizer without `Replace`, a Metaspace replacement `_`, an added token with `normalized: true`, the wrong vocab size, bad base64, text that is not JSON.
  - `#[ignore] matches_reference_ids_on_the_real_vocab`: reads `$CK_TEST_MODEL_DIR/tokenizer.json` (returns early with a printed note when unset), loads it with `expected_vocab` 250 002, and asserts all 33 rows of scout §10.9 with `encode(text, 512)`.
- Change: `Cargo.toml` adds `unicode-segmentation`; `src/embedding/unigram.rs` (C12); `pub mod unigram;` in `src/embedding/mod.rs`.
- Verify: `… cargo test -j 2 embedding::unigram -- --test-threads=2` → green, one ignored; the suite.

#### S13 — Embedder hooks, prepared passages, inference outside the store lock, weighted fusion [R2, R4, R8 support, AC3, AC4]
- Tests first:
  - `src/embedding/mod.rs`:
    - `query_uses_embed_query_and_passage_uses_embed`: a test embedder whose `embed_query` gives vector A and `embed` vector B → `Semantic::query` gives A, `Semantic::passage` gives B.
    - `strict_passage_only_looks_up`: a counting embedder, `Ready`. Under `strict(&[])`, `passage("x")` → `Err(NotPrepared { text: "x" })` and no `embed` call. `prepare(7, ["x"], None)` → `Done`, one call; under a new guard `passage("x")` gives the vector of an unguarded `embed("x")` without another call. With the state `Indexing` a guarded `passage` gives `Ok(NotReady)`, no call. After the guard drops, `passage("y")` calls `embed`.
    - `prepare_embeds_a_text_once`: `prepare(1, [a, b], None)` twice → two calls; `prepare(2, [a], None)` → none (copied from job 1); with the state `Indexing` → `NotReady`, no call.
    - `prepare_stops_at_its_deadline_and_keeps_its_work`: a `GatedEmbedder`; `prepare(1, [a, b, c], Some(<now + 50 ms>))` on a thread; the test receives `a`, sleeps 100 ms, grants one permit → `OutOfTime { done: 1, total: 3 }`, and no second text reached the embedder. Then `prepare(1, [a, b, c], None)` with permits → the embedder receives only `b` and `c`.
    - `strict_keeps_the_request_jobs_and_the_most_recent`: jobs 1 to 70 prepared in order, one text each → all 70 held (adding never removes); `strict(&[1])` → 64 held, job 1 and jobs 8 to 70; job 2's text misses.
    - `preparing_never_removes_a_guarded_steps_passages`: prepare job 1; take `strict(&[1])`; another thread prepares jobs 2 to 200 → under the same guard job 1's text still hits.
    - `another_model_misses`: prepare under embedder A; `install` an embedder with another model id → a guarded lookup of the same text misses; `prepare` embeds it again.
    - `large_jobs_have_no_capacity_limit`: `prepare(1, <5 000 distinct texts>, None)` with `test-hash` → under a guard all 5 000 hit (round 1's 4 096-entry cache would have missed every one in a sequential pass).
    - `passage_panic_fails_the_engine`: as `panicking_embedder_fails_the_engine`, through an unguarded `passage` and through `prepare` (`NotReady`, state `Failed`).
    - `floor_comes_from_the_embedder`: a test embedder with `min_cosine` 0.9 → `nearest` drops a neighbor at about 0.85 that the default floor keeps.
  - `src/store/similar.rs`:
    - `job_candidates_use_the_embedder_floor`: with the same embedder, an earlier finding at about 0.85 is not a vector candidate.
    - `findings_embed_as_passages`: a `TestHash`-backed embedder whose `embed_query` panics → `candidates` and `fill_job_findings` still return the vector neighbor and the state stays `Ready`.
    - `strict_miss_is_a_store_error`: under a guard with nothing prepared, `fill_job_findings` → `Err(StoreError::NotPrepared { job: None, text })` with the first finding's passage text.
  - `src/store/hybrid.rs`: `fusion_is_rrf` becomes `fusion_is_weighted_rrf`: `fuse([a, b], [b, c]) == [b, c, a]`; `fuse([a], [b]) == [b, a]`; keyword-only rank 1 against vector-only rank 22 is a tie, and the keyword item comes first; against vector-only rank 21 the vector item comes first; `fuse(list, [])` keeps `list`.
  - `src/store/hybrid.rs`: `search_hybrid_with_equals_search_hybrid`: for 5 queries (an exact ID, a keyword match, a concept-only paraphrase, one without known words, and one with the engine `Indexing`), `search_hybrid_with(.., semantic.query(q))` returns the same hits and fallback as `search_hybrid`.
  - `src/store/jobs.rs`:
    - `submit_passages_are_what_decide_embeds`: a job at its last extract part; a counting embedder; `prepare` the job with `submit_passages(job, lease, output)`, then a guarded `submit_step` → `Ok`, no `embed` call during it, and its outcome and job row equal an unguarded `submit_step` on a copy of the store.
    - `job_passages_are_what_claim_embeds`: a job at step `judge`, and a job at step `extract` whose turns are all extracted (the `Again` path): `prepare` each with `job_passages(job)`, then a guarded `claim_step` → no miss and no `embed` call; the outcome equals an unguarded claim on a copy.
    - `passage_reads_never_write`: `conn.total_changes()` is unchanged by `submit_passages` (also for a wrong lease and for unparsable output, both an empty list) and by `job_passages` (also for an unknown job, an empty list).
    - `a_miss_rolls_back_the_submit`: a last extract part, a guard, nothing prepared → `Err(NotPrepared { job: Some(<id>), .. })`; the job row, `records`, `record_vectors`, `embed_queue` and `job_failure_events` equal their state before.
    - `a_miss_rolls_back_the_claim`: a job at step `judge`, a guard, nothing prepared → `Err(NotPrepared { job: Some(<id>), .. })`; the job is `pending` with no lease, and its `attempts` and progress are unchanged.
    - `a_due_retry_is_named_by_its_miss`: a failed job at step `judge` with `retry_at` ≤ now, a guard → `claim_step` gives `NotPrepared` naming it (`job_tick` made it `pending`); after `prepare` with `job_passages`, the guarded claim returns its step.
  - `src/server/jobs.rs`, `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]`, an `AppState` from `test_state` whose store has a `Semantic` with a `GatedEmbedder` (S5), `Ready`:
    - `extract_submit_embeds_outside_the_store_lock`: a job at its last extract part. The `submit` handler starts; once the gated embedder has received the first finding text (the preparation), the test runs `run_store(create_record)` and, on a second raw connection, `BEGIN IMMEDIATE; COMMIT` → both finish within 2 s while the gate is closed. Then permits are granted → the submit finishes with the job past `extract`, as without the gate.
    - `builtin_host_submit_embeds_outside_the_store_lock`: the same through `ServerHost::submit`.
    - `claim_prepares_only_the_selected_job`: two jobs at step `judge` with findings never prepared, the second for a provider the request does not offer. While the gate holds the first text, `run_store(create_record)` finishes; with permits, the claim returns the first job's step, and the embedder received exactly the first job's passage texts.
    - `claim_answers_preparing_without_a_lease`: `prepare_budget` 200 ms; a job at step `judge` with 3 findings never prepared. The test receives the first text, sleeps 300 ms, grants one permit → the handler answers 503 `preparing` with `1 of 3`; the job is `pending` with no lease and the same `attempts`. The next claim, with permits, returns the step, and the embedder received 3 texts in all.
    - `late_preparation_never_runs_the_step`: `prepare_budget` 200 ms; a job at step `judge` with 1 finding never prepared; the test grants its permit 300 ms after the gate receives it → `prepare` returns `Done` after the deadline, and the handler answers 503 `preparing`; the job is `pending` with no lease and the same `attempts`.
    - `claim_waits_for_the_session_only_until_its_deadline`: a `HeldEmbedder` whose `session` the test holds (another caller's inference); `prepare_budget` 200 ms; a job at step `judge` with findings never prepared → the handler answers 503 `preparing` within 1 s. The test then releases `session` and waits 500 ms → the job is `pending` with no lease and the same `attempts`; the next claim returns the step.
    - `submit_answers_preparing_and_the_resend_finishes`: the same budget on a last extract part → 503 `preparing`; the job is unchanged and still holds its lease. The same `StepResult` sent again, with permits → the job is past `extract`, and each passage text reached the embedder once.
  - `src/server/routes.rs`, the same harness: `query_embedding_runs_outside_the_store_lock`: `search_response` with a gated query embedder; while it waits, `run_store(create_record)` finishes; after the permit the response equals `search_hybrid`'s for the same query.
  - `src/client.rs`: `preparing_answer_is_its_own_error`: `error_from_body(503, <a preparing body>)` is `Preparing`; a 503 `store_busy` body stays `Rejected`.
  - `src/worker.rs`: `preparing_is_a_retry`: `host_error` gives `Retry` for `Preparing` and `Failed` for `Rejected` with 503, 500 and 400.
  - `tests/worker_retry.rs` (new; `tests/common/provider.rs`'s `FakeProvider` as the step's provider, a scripted `JobHost`): claim answers `Retry`, then a step, then `None`; submit answers `Retry`, then `Ok` → in one-shot mode with a 10 ms poll the worker claims twice before the step, submits twice with the same lease and output, ends with `steps == 1`, and reports both messages.
  - Every other S6 and S8 test passes unchanged (scout §10.10).
- Change: `src/embedding/mod.rs` (trait defaults, `passage`, `prepare`, `strict`, `min_cosine`, the prepared passages), `src/store/mod.rs` (`NotPrepared`, `Preparing`, `in_job`), `src/store/similar.rs` (`passage`, the floor), `src/store/hybrid.rs` (`RRF_K`, `VECTOR_WEIGHT`, `fuse`, `search_hybrid_with`), `src/store/jobs.rs` (`submit_passages`, `job_passages`, `in_job`), `src/server/jobs.rs` (`run_prepared` and its four callers), `src/server/routes.rs` (`search_response`), `src/server/mod.rs` (`prepare_budget`, the `ApiError` mapping, `test_state`), `src/client.rs` (`Preparing`), `src/cli/mod.rs` (`client_failure`), `src/worker.rs` (`Retry`), `tests/worker_retry.rs`.
- Verify: `… cargo test -j 2 embedding:: -- --test-threads=2`, `… cargo test -j 2 store::hybrid -- --test-threads=2`, `… cargo test -j 2 store::similar -- --test-threads=2`, `… cargo test -j 2 store::jobs -- --test-threads=2`, `… cargo test -j 2 server:: -- --test-threads=2`, `… cargo test -j 2 worker:: -- --test-threads=2`, `… cargo test -j 2 client:: -- --test-threads=2`, `… cargo test -j 2 --test hybrid_search --test extraction_hybrid --test jobs_api --test worker_retry -- --test-threads=2` → green; the suite. `git diff ea4c84a -- src/api.rs` is empty, and in `src/server/routes.rs` only `search_response`'s body changes (its signature, `SearchQuery.semantic`, `MatchKind::Semantic` and `fallback`/`fallback_reason` stay: web-view's interfaces).

#### S14 — The e5 embedder on ONNX Runtime [R1, R3, support]
- Check first: with `ort` added, `cargo build -j 2` downloads the archive once into the ORT cache and links; `ldd target/debug/ck` lists `libstdc++.so.6`. Record in the build report the suite's wall time and `du -sh target` before and after this Step (D25's link cost).
- Tests first (`src/embedding/e5.rs`). Helpers:
  - `write_tiny_onnx(path: &Path, rows: &[Vec<f32>], output: &str)` writes scout §10.4's hand-encoded model: one `Gather(table, input_ids)` node whose f32 initializer `table` holds `rows`, the three int64 inputs, and the output named `output` (`last_hidden_state` for a valid model).
  - `tiny_model_dir(rows, pieces)` writes it as `model_quantized.onnx` with S12's `tiny_tokenizer_json` as `tokenizer.json`; tests load it with a test spec `{ vocab: <pieces + 5>, dims: <row length>, max_tokens: 8 }`. Every piece has its own row; the pieces include `▁passage`, `▁query` and `:`.
  - `embeds_the_mean_of_all_token_rows`: `embed("x")` equals the normalized mean of the rows of `<s>`, `▁passage`, `:`, `▁x`, `</s>` (cosine > 0.99): the prefix and both special tokens are pooled.
  - `embed_until_gives_up_while_the_session_is_held`: the test locks the tiny model's `session`; `embed_until("x", <now + 50 ms>)` → `Err(Expired)` within 1 s; after the unlock → `Ok(Some(_))`.
  - `waiting_query_goes_before_passages`: the test locks `session`; thread A calls `embed("p")`, then thread B calls `embed_query("q")` once A is polling; after the unlock, B finishes before A (each sends its name on a channel when done).
  - `query_and_passage_use_their_prefixes`: `embed_query("x")` pools `▁query`'s row instead of `▁passage`'s and differs from `embed("x")`.
  - `long_text_is_cut_to_max_tokens`: a 20-piece text → the vector equals the mean of the rows of `encode(prefixed, 8)`, which has 8 ids.
  - `model_id_and_floor`: `E5_SMALL`'s id is `multilingual-e5-small@761b726/384`; `min_cosine` is 0.78.
  - `not_onnx_is_an_error`: a text file as `model_quantized.onnx` → `Err` containing `Protobuf parsing failed`; no panic.
  - `wrong_io_is_an_error`: output named `hidden` → `Err` naming `last_hidden_state`; rows of another length than `spec.dims` → `Err` naming the dims.
  - `unsupported_tokenizer_is_an_error`: a WordPiece `tokenizer.json` → S12's error.
  - `runtime_error_fails_the_engine`: a tokenizer piece whose id is past the table's rows → `Semantic::with_embedder(model).query(<that piece>)` gives `NotReady("embedding model failed: embedding panicked: onnx runtime: …")` and the state is `Failed` (scout §10.4: an out-of-bounds Gather is an `Err`).
  - `two_models_share_one_environment`: two `E5Model::load` calls in one process both embed.
  - `cpu_without_avx2_is_refused`: `check_cpu(false)` → `Err` with D31's text; `check_cpu(true)` → `Ok`.
  - `#[ignore] matches_reference_cosines_on_the_real_model`: `$CK_TEST_MODEL_DIR` (returns early when unset) → `E5Model::load(dir, &E5_SMALL)`; scout §10.9's q1·p1, q1·p2, q2·p1 and q2·p2 (queries through `embed_query`, passages through `embed`) each within 0.005 of the reference.
- Change: `Cargo.toml` adds `ort` (C12); `src/embedding/e5.rs` (C12); `pub mod e5;`.
- Verify: `… cargo test -j 2 embedding::e5 -- --test-threads=2` → green, one ignored; the suite.

#### S15 — Install, configuration and engine wiring; the static model removed [R1, R3, AC6 support, edge: re-embedding after a model change]
- Tests first:
  - `src/config.rs`: `embedding_defaults_to_the_static_model_in_the_data_dir` becomes `embedding_defaults_to_e5_in_the_data_dir` (`E5Small`, `<data>/ck/models/multilingual-e5-small`). `embedding_rejects_unknown_model_key_and_relative_dir` adds `static-similarity-mrl-multilingual-v1` → `unknown model "static-similarity-mrl-multilingual-v1"; use multilingual-e5-small, none or test-hash`. The other config tests keep their names.
  - `src/embedding/install.rs`: `pinned_manifest_matches_the_scout` checks scout §10.1's sizes and sha256 values and `url_path` = `/Xenova/multilingual-e5-small/resolve/<revision>/<repo_path>`. New `install_from_dir_reads_the_repository_layout`: a source dir with `onnx/model_quantized.onnx` and `tokenizer.json` and a test manifest with those repo paths → both installed flat under their names. The download tests keep their test manifests, with `repo_path` set.
  - `src/embedding/mod.rs`: `query_reasons_per_state` names the model `multilingual-e5-small` (the texts are unchanged).
  - `src/embedding/sync.rs`: `missing_files_set_missing` and `corrupt_files_set_failed` use `E5Small` and sparse files of e5's names and pinned sizes (`File::set_len`; the sparse 118 MB file fails in 0.01 s with a 31 MB peak, scout §10.4) → `Missing`, `Failed`.
  - `tests/embedding_server.rs`: `corrupt_model_reports_failed_with_error` uses e5's names and sizes (line 95); `default_config_reports_missing_model` is unchanged.
  - `tests/embedding_cli.rs`: `model_install_from_a_wrong_dir_exits_2` writes the two small files at their repo paths; the default model dir it checks is `…/multilingual-e5-small` (lines 22, 42, 47).
  - `src/bench.rs`: `r8_shortfalls_list_each_unmet_condition` and the pinned-model case use `multilingual-e5-small@761b726/384` (`bench.rs:1055`). New `waiting_line_shows_state_and_counts`: `indexing` with 1 200 indexed and 300 pending → `waiting for embeddings: indexing; 1200 indexed, 300 pending`.
  - `src/bench.rs` (D39): `bench_findings_survive_parsing`: `bench_extract_output(10, ..)` parsed by `parse_extract` against 3 consecutive `bench_turns` → 10 findings, 0 rejected, 0 invalid; two claims give distinct passage texts. `bench_judge_output_answers_every_listed_finding`: a `judge_prompt` of 3 items → `parse_judge` against the matching batch gives 3 `New`. `r8_shortfalls_need_overlapping_findings`: `findings == 0` → the baseline shortfall; `findings == 10` with `overlapping_submits == 0` → `no findings were embedded during the searches`; with 1 → neither. `findings_out_of_range_is_an_error`: 51 → exit 2.
  - `tests/bench_cli.rs`: the smoke run's last line still contains `is not the pinned` (line 79); it runs with `--findings 2` (its `--step-secs 1` and its 105 searches unchanged), and its extraction line names the overlapping submits and findings.
- Change: `install.rs`, `config.rs`, `sync.rs`, `eval_commands.rs`, `cli/mod.rs` (`--findings`), `bench.rs` (C12, D39); delete D33's files, symbols, dependencies and their tests.
- Deletion check (risk check for removed code):
  - `grep -rn "static_model\|StaticModel\|STATIC_MULTILINGUAL\|StaticSpec\|StaticMultilingual\|mod wordpiece\|wordpiece::\|WordPiece::\|safetensors\|unicode_normalization\|unicode_categories\|unicode-normalization\|write_tiny_model" src tests docs eval Cargo.toml` → no match. (S12's rejection test names `"WordPiece"` only as a JSON `type` string, which this pattern does not match.)
  - `grep -rn "static-similarity" src tests docs eval` → only the config test's rejection case.
  - `cargo build -j 2 --all-targets` → green. README: S16.
- Data: none; D36 describes what an existing store does on its next start.
- Verify: `… cargo test -j 2 config:: -- --test-threads=2`, `… cargo test -j 2 install -- --test-threads=2`, `… cargo test -j 2 embedding::sync -- --test-threads=2`, `… cargo test -j 2 bench -- --test-threads=2`, `… cargo test -j 2 --test embedding_cli --test embedding_server --test bench_cli --test eval_cli -- --test-threads=2` → green; the suite.

#### S16 — Docs and real-model runs with e5 [AC1, AC6, R6, R8, support]
- `README.md`:
  - The model: multilingual-e5-small, int8 ONNX, MIT; run by ONNX Runtime, linked into `ck`.
  - Building: the first build downloads ONNX Runtime once from cdn.pyke.io; offline builds set `ORT_LIB_LOCATION` and `CARGO_NET_OFFLINE=true`; `ck` needs `libstdc++.so.6`; on x86_64 the server's CPU needs AVX2 (`grep -c avx2 /proc/cpuinfo`), else search stays keyword-only with the reason in `ck status`.
  - `ck model install`: about 135 MB, pinned by size and sha256; `--from <dir>` takes the repository's layout (`tokenizer.json`, `onnx/model_quantized.onnx`).
  - `[embedding]` with `multilingual-e5-small`; the status example `embedding: multilingual-e5-small@761b726/384 ready; 1200 indexed, 0 pending`.
  - First indexing: about 75 ms per record with 2 threads, keyword search meanwhile; `ck bench run` waits up to 3 h.
  - Upgrade note (D36): the old model dir can be deleted; a config naming the old model must change.
  - `grep -n "safetensors\|pure Rust" README.md` → no match; `grep -n "static-similarity" README.md` → only the upgrade note.
- Real service: no download. The model files come from `--from` (the pinned files already downloaded to the dev machine). One `curl -sI` per pinned URL (headers only) confirms `302` and the pinned `x-linked-size` and `x-linked-etag`.
- Manual runs on the dev machine, recorded in the build report:
  1. `ck model install --from <dir with the repository's files>` into a temp `XDG_DATA_HOME` → both files `sha256 verified`. Then `CK_TEST_MODEL_DIR=<installed dir> … cargo test -j 2 matches_reference -- --ignored --test-threads=2` → both ignored tests green (tokenizer ids, reference cosines).
  2. `ck eval` (release build) → exit 0 with the gate passed; paste the table. If the gate fails, stop and report the table and the misses (D20); no question and no constant changes.
  3. 50k bench, release build: `ck bench prepare --dir <temp dir> --listen 127.0.0.1:7979`; `ck serve --config <temp dir>/server.toml` in the background under `timeout 4h`; `CK_SERVER=http://127.0.0.1:7979 CK_TOKEN=<token> ck bench run` (10 findings per extract step, D39; it waits about an hour for indexing), then on the same server `ck bench run --findings 0` as the baseline (the session's job has about 20 extract parts, enough for both runs). Paste both reports: p50, p95, peak, the extraction line and `R8 conditions`. The certifying run (with findings) must have p95 under 100 ms, peak under 300 MB, `R8 conditions: met` and at least one overlapping submit; a miss stops and is reported with both reports (D37). Stop the server afterwards (it runs under `timeout`; never `kill` with a negative pid).
  4. `ls -l target/release/ck` and `ldd target/release/ck` → size and libraries in the report.
  5. Extraction contention with the real model (D38): `#[ignore] prepared_extract_submit_on_the_real_model` in `src/server/jobs.rs` (`$CK_TEST_MODEL_DIR`, returns early when unset): a job whose last extract part has 50 findings of about 512 tokens each, run through `run_prepared` with no deadline; it times the preparation (outside the lock) and the guarded `submit_step`, and asserts the locked part takes under 250 ms with no `NotPrepared` round. Paste both times.
- Verify: the suite → green; the five manual results are in the build report.

### Risks (Amendment 1)
- The Rust eval may differ from the Python replica. The replica matched the Rust static-model run (22/30 both), but it does not model time-scoped questions; G4 needs hybrid ≥ keyword (1.00) there, and the static hybrid was 1.00. S16 stops on any gate miss (D20).
- HOLD is 0.80. The full-set 0.90 includes TUNE, on which the fusion was chosen, so unseen paraphrases may score nearer 0.80 (Open items).
- Memory margin is about 30–45 MB (D37). S16 measures; a miss stops.
- R8 under extraction: a query can wait for one finding or record inference (about 60–70 ms for the bench's 250-token findings), and the bench's load is denser than one real job (D39). The certifying run may miss p95 < 100 ms; S16 stops and reports it with the baseline, and nothing is tuned to pass.
- Build: a fresh build needs cdn.pyke.io once; an outage blocks it until `ORT_LIB_LOCATION` points at a library. `ort` is a release candidate, pinned exactly.
- Link cost: every binary that links `ck`'s embedding code links the 112 MB ONNX Runtime archive, test binaries included. S14 records suite time and target size.
- Session contention: a search's query embedding can wait for one background record or finding preparation (up to about 150 ms), though never under the store lock (D38). During a bulk import or a large extraction submit, search p95 rises; the bench does not write or extract findings while timing. S16's ignored measurement reports the preparation and the locked submit time for 50 findings.
- A large unprepared job (after a server restart, or after 64 other jobs were prepared since its last step) takes several requests: each embeds up to 15 s, answers `preparing`, and the worker sends the same request again after its poll interval (10 s by default). The step's model output is kept by the resend; nothing runs under the lock (D38).
- Two requests preparing the same job at once can embed a text twice; the entries are equal.
- An x86_64 server without AVX2 cannot run the model; it stays keyword-only with the reason (D31).
- Tokenizer drift: `unicode-segmentation` 1.13.3's grapheme rules against those of the reference's build; 3 284 of 3 284 probe texts agree, emoji ZWJ sequences, combining marks and controls included.
- Disk: about 135 MB of model files; 0.4 KB per record in `record_vectors`.

### Coverage (Amendment 1)
| Criterion | Steps |
|---|---|
| AC1 | S13 (fusion), S16 (real-model eval) |
| AC2 | S6 and S9 tests unchanged (the fallback path is untouched); S15 `corrupt_files_set_failed` |
| AC3 | S13 (`fusion_is_weighted_rrf`); S6's tests unchanged |
| AC4 | S13 (`findings_embed_as_passages`, `job_candidates_use_the_embedder_floor`); S8's tests unchanged |
| AC5 | unchanged (S7) |
| AC6 | S15 (pinned model, `waiting_line`), S16 (50k run) |
| R1 local multilingual CPU model, vectors in SQLite | S12, S14, S15 |
| R3 fallback when the model is missing or failing | S14 (`not_onnx_is_an_error`, `runtime_error_fails_the_engine`, `cpu_without_avx2_is_refused`), S15 (`missing_files_set_missing`, `corrupt_files_set_failed`, `corrupt_model_reports_failed_with_error`) |
| R6 gate | S16 |
| R8 p95 and memory | S15 (`r8_shortfalls_need_overlapping_findings`, `bench_findings_survive_parsing`), S16 (certifying run with findings, baseline without) |
| Edge: query in another language | S12 (golden ids: Indonesian, Spanish, German, Cyrillic, Greek, CJK, Arabic, Thai, Devanagari, Hebrew, Korean, Vietnamese), S14 (`matches_reference_cosines_on_the_real_model`, Indonesian query) |
| Edge: re-embedding after a model change | D36; S4 and S5 tests unchanged; S15 |
| Must not change: output format, exit codes, `--json` shape | S13 Verify (`src/api.rs` unchanged; `search_response`'s signature and output unchanged, `query_embedding_runs_outside_the_store_lock` compares it with `search_hybrid`); S6 tests unchanged |
| Inference outside the store lock and write transactions (D38) | S13 (`strict_passage_only_looks_up`, `preparing_never_removes_a_guarded_steps_passages`, `large_jobs_have_no_capacity_limit`, `a_miss_rolls_back_the_submit`, `a_miss_rolls_back_the_claim`, `a_due_retry_is_named_by_its_miss`, `extract_submit_embeds_outside_the_store_lock`, `builtin_host_submit_embeds_outside_the_store_lock`, `claim_prepares_only_the_selected_job`, `query_embedding_runs_outside_the_store_lock`), S16 (real-model measurement) |
| Claims and submits answer inside the client's 30 s timeout, without a hidden lease (D38); queries first on the session (D26) | S13 (`claim_answers_preparing_without_a_lease`, `late_preparation_never_runs_the_step`, `claim_waits_for_the_session_only_until_its_deadline`, `submit_answers_preparing_and_the_resend_finishes`, `preparing_answer_is_its_own_error`, `preparing_is_a_retry`, `tests/worker_retry.rs`), S14 (`embed_until_gives_up_while_the_session_is_held`, `waiting_query_goes_before_passages`) |
| web-view interfaces (`search_response`, `SearchQuery.semantic`, `MatchKind::Semantic`, `fallback`/`fallback_reason`, `search_hybrid`) | S13 Verify |
| Machine: no download in tests | S14 and S15 use the tiny model and sparse files; S16 installs with `--from` |

### Open items (Amendment 1)
- HOLD 12/15 = 0.80: with the TUNE-chosen fusion the full paraphrased set reaches 0.90 in the replica, but the held-out half alone is under R6's 0.85. The owner accepted fusion tuning with this guard; the gate is not lowered. The honest expectation for new paraphrases is about 0.80.
- On an x86_64 server host, the CPU must have AVX2 (D31); otherwise search stays keyword-only. The owner's host is unchecked.
- R8 on the owner's server host over the LAN stays a manual run (unchanged).
- First indexing of a large store takes about 75 ms per record on this machine (50k ≈ 64 min); search is keyword-only meanwhile.
- Deleting the old static model's 436 MB dir on development machines is manual.
- R8's "one extraction job running" is measured with the bench's findings load (D39: 10 findings of 1 000 chars per 2 s step), denser than a real job. If S16's certifying run misses p95 while the baseline meets it, the owner decides whether that load is the right reading of R8; the plan does not change the load or the threshold to pass.

## Changes after build
- `check`: `Semantic::nearest` takes the similarity floor from the engine it already borrowed; a second read of the engine lock deadlocked behind a waiting writer.
- `check`: job candidates exclude only the exact-match group from the vector list, so a finding found by both lists gets the fused boost (S7/S13 fusion as planned).
- `check`: the search OR tier runs when one or more rare terms remain, not only two or more.
- `check`: keyword candidates from the AND and OR tiers together are capped at `FUSED_CANDIDATES` before fusion.
- `check`: the claim and submit preparation deadline (`PREPARE_BUDGET`) starts when the request arrives, not inside `spawn_blocking`.
- `check`: `ck bench` resends claims and submits answered `503 preparing` after 200 ms instead of counting them as worker errors (D38, D39).
- `check`: `ck bench` numbers claims from the run's start time, so finding titles differ between runs against the same store (D39's text shape is otherwise unchanged).
- `check`: `target_met` needs a known peak (`peak_rss_bytes > 0`); an unreadable server process no longer meets R8.
- `check`: background and deadline session admission recover a poisoned session lock, and deadline admission checks the deadline before starting inference.
- `check`: restored zero-result queries are trimmed to the 1 000 bound, oldest first.
- `check`: `EmbedRun::Panicked` carries the panic message, not the record's text.
- `check`: `passage_panic_fails_the_engine` exercises a ready engine's `prepare` panic path.
- `check`: the eval gates G1–G4 are computed in `gate_results` and tested on scores below and at each bar.
- `check`: eval questions reject unknown keys (`deny_unknown_fields`).
- `check`: the test tokenizer writes a 4-byte charsmap trie size, with a test that normalizes through the serialized form.
- `check`: `ck status` shows an all-repos zero-result search as "all repos" even when it carried a repo.
- `check`: added the missing S8 and S13 tests (`import_reset_then_hybrid_final_check_rejudges`, `judge_submit_with_changed_earlier_candidates_stays_undecided`, `old_judge_batch_resumes_to_done`, `claim_prepares_only_the_selected_job`).
- `check`: the keyword and vector candidate queries fetch `FUSED_CANDIDATES` plus the number of `seen` ids and keep the first `FUSED_CANDIDATES` new ones, so excluded ids no longer use up a pass's budget (C5).
- `check`: `resend_while_preparing` returns the last `preparing` answer when the bench stops during its wait instead of sending again.
- `check`: `submit_passages_are_what_decide_embeds` and `job_passages_are_what_claim_embeds` compare the guarded step with an unguarded store copy; `job_passages_cover_the_extract_again_path` adds the claim `Again` case (S13).
- `check` (orchestrator): C10's filler vocabulary now includes every lowercased word of the fixture's titles, bodies and aliases, not only the questions' words; the body cut lands on a char boundary and ignores trailing whitespace the store trims. R8 is re-measured on this corpus (build-report.md).
- C9 exception (orchestrator decision, recorded for the owner): `eval/questions.toml` v1 has 5 cross-language paraphrases (C9 asks for 6), and some paraphrases reuse title words. D20 freezes the measured v1 set, so it stays as built; a v2 question set with 6 cross-language items and stricter paraphrases is a follow-up with its own R6 run. HOLD 0.80 remains the honest estimate for new paraphrases.

## Review round 1 — 2026-12-08
Codex `sol` high: 7 Major, 1 Minor. All 8 accepted after checking the cited code; no push-back, no escalation.
- Own lens, before the round ended: C3's queue triggers use `WHERE NOT EXISTS` instead of `INSERT OR IGNORE`, because an outer `UPDATE OR ROLLBACK` overrides a trigger's conflict policy (checked on SQLite 3.45); D7 says so.
- Major, background embedding panic deleted vectors (C5 `embed_pending`): a panic now fails the engine and returns `EmbedRun::Panicked` without applying anything; queue rows and vectors stay; `drain` ends the thread (D8, C4, C5). Tests: `background_panic_keeps_vectors_and_queue` (S4), `background_panic_ends_the_thread_as_failed` (S5).
- Major, a short batch marked `ready` with a changed record outside the index (D9, C4): `apply_embedded` returns `kept`; `Ready` needs `indexing_done(read, kept, batch)` = a short batch with nothing kept. Tests: `ready_waits_for_a_record_changed_during_the_startup_batch` (gated embedder), `indexing_done_needs_a_short_batch_with_nothing_kept` (S5).
- Major, shutdown aborted an in-flight usage flush (C7): `spawn_flusher` checks the shutdown signal only between flushes; `run` awaits it, then `final_flush` tries 3 times. Test: `shutdown_waits_for_a_running_flush_and_retries_after_busy` (S7).
- Major, bench ignored question scopes (C10): `ScopeDirs` gives each search a directory whose Git remote is the question's repo; the JSON `repo` is checked per search. Tests: `scope_dirs_resolve_each_question_repo`, the smoke run uses every question (S10).
- Major, "target met" did not certify R8 (C10): timing starts after a confirmed claim; worker errors and steps count only while timing; job state is read before the worker stops; `r8_shortfalls` lists unmet conditions (records, searches, model, errors, fallbacks, worker, job); exit 0 needs both. Tests: `r8_shortfalls_list_each_unmet_condition`, `bench_smoke_run_measures_but_does_not_certify` (S10).
- Major, stale candidates could exhaust both budgets (D10, C5 `search_hybrid`): candidates are built per freshness group (current first, stale only when room is left), with `valid_until` in the index and `julianday` in SQL. Tests: `current_match_survives_more_stale_matches_than_the_cap`, `lagging_freshness_moves_to_its_group`, `expiry_compares_times_not_text` (S6).
- Major, the binary-only rollback could not work (S4 Data): the previous binary refuses the newer schema. Rollback is now a pre-upgrade copy plus `ck export`/`ck import --replace` for records, with the losses stated; README upgrade note (S11); Risk added. Test: `previous_binary_refuses_the_migrated_store` (S4).
- Minor, `claim_step` returns `Result<ClaimResponse, ClientError>` (C10): the worker matches `response.step`.
status: in-progress

## Review round 2 — 2026-12-08
Codex `sol` high: 3 Major, 2 Minor, all NEW. All 5 accepted after checking the cited code; no push-back, no escalation.
- Major, Final check ignored earlier-finding candidates (D18, C5 jobs.rs; extraction-worker `decide`/`final_check` at `54c87e3`): `Progress.judged_earlier` and `Listed.earlier` (serde-defaulted) record the earlier-finding set of each decision; `decide`, `submit_judge` and `final_check` compare it like `judged_against`; `reset_record_work` and the redo path clear it. Tests: `final_check_rejudges_when_earlier_candidates_appear`, `import_reset_then_hybrid_final_check_rejudges`, `judge_submit_with_changed_earlier_candidates_stays_undecided`, `same_engine_state_keeps_decisions`, `progress_without_judged_earlier_reads` (S8).
- Major, freshness passes could duplicate a record (D10 step 5, C5): one `seen` set across exact ids and both passes; the stale pass leaves seen ids out of its lists; a lagging vector-only candidate takes the stale keyword list's expression; `room` counts unique candidates. Test: `lagging_index_never_duplicates_a_record` (S6).
- Major, buffered usage survived a replace-import (D16, C3, C5, C7): `usage_state.generation` (kept table) is bumped by a replace in its transaction; each count carries the generation read before its retrieval; `record_usage` writes only the current generation. Tests: `counts_from_before_a_replace_are_dropped`, `newer_generation_replaces_pending_counts`, `replace_import_drops_buffered_counts` (S7).
- Minor, `status` did not wait for a running flush (C7): flushes take an async lock from `take` to the end of the write. Test: `flushes_run_one_at_a_time` (S7).
- Minor, S4's panic test called S6's `search_hybrid`: S4 keeps the queue, vector and state assertions; S6 gains `background_panic_makes_search_fall_back`.
- Own lens: the `julianday` rationale no longer claims fractional stored timestamps (the store rounds to seconds); the test became `expiry_boundary`. Existing jobs tests that hand-build decided progress set `judged_earlier` (C5).
status: in-progress

## Review round 3 — 2026-12-08
Codex `sol` high: 2 Major, 1 Minor, all NEW. All 3 accepted after checking the cited code; no push-back, no escalation.
- Major, old progress has an empty `judged_earlier` (C5 jobs.rs; extraction-worker `progress_of` at `jobs.rs:184`): `Progress::align_snapshots` pads it to one `None` per finding wherever progress is deserialized (`progress_of`, `reset_record_work`). Tests: `old_progress_resumes_to_done` at steps `extract` and `judge` through `done`, `align_snapshots_pads_old_progress` (S8).
- Major, a per-hit query could read another record after a concurrent replace-import (C5 `search_hybrid`): the whole search holds markdown-export-import's `read_snapshot`; the exact groups now run before the fallback check, so their reads fix the snapshot before the query embedding. Test: `search_reads_one_snapshot` with a gated query embedder and a replace on a second connection (S6).
- Minor, `bench run` polled terminal embedding states for 600 s (C10): `disabled`, `missing` and `failed` fail at once; S10's test expects exit 2 within 5 s.
- Own lens: the gated and panicking test embedders are shared `#[cfg(test)] pub(crate)` helpers in `src/embedding/mod.rs`.
status: in-progress

## Review round 4 — 2026-12-08
Codex `sol` high: 2 Major, both NEW. Both accepted after checking the cited code; no push-back, no escalation. Round 4 is the default cap and neither finding is a Blocker, so the loop stops here. Both fixes are in the plan but not confirmed by a further round.
- Major, eval could score keyword fallback as hybrid after a query-time engine failure (C9 Scoring): `run` checks `Ready` after every hybrid query and returns an error otherwise (exit 2); `NoTokens` is still scored as returned. Test: `engine_failure_during_eval_is_an_error` (S9).
- Major, bench failure accounting (C10; extraction-worker `jobs.rs` state counts are a gauge, failed jobs retry to `pending`, and a job failure comes back as `Ok(StepOutcome { state: Failed })`): `tally` counts `Ok(Failed)` as a worker error, not a step; `jobs_with_new_failures` compares each job's cumulative `failures` before and after. Test: `failed_submit_and_retried_job_block_certification` (S10).
status: capped-open

## Review round 5 — 2026-12-08
Confirming round run by the orchestrator, Codex `sol` high. The C9 eval fix is confirmed. One REPEAT Major, accepted after checking `jobs.rs` at `9b76baa`; no push-back, no escalation.
- Major, REPEAT, C10 bench failure accounting: per-job `failures` is not cumulative. It resets to 0 on a successful extract part (`jobs.rs:1539`) and on completion (`jobs.rs:577`). A claim-time failure (the judge budget check through `apply_outcome`) never reaches the claimant, and the status lists are capped at 20 and leave out done jobs. Fix: D23, a server-wide `job_failure_events` counter, incremented by `set_failed` in the failure's transaction and exposed as `JobsStatus.failure_events`. The bench compares it before and after the searches; `jobs_with_new_failures` is removed. Tests: `failure_events_survive_retry_and_success`, `claim_time_failure_counts_an_event`, `failure_event_rolls_back_with_its_transaction`, `status_reports_failure_events`, `failed_submit_blocks_certification` (S10).

## Review round 6 — 2026-12-08
Confirming round run by the orchestrator, Codex `sol` high, against extraction-worker at `749eb0b`. No NEW finding and no open REPEAT: D23 resolves the round 5 Major (every `failed` transition goes through `set_failed`, the increment commits or rolls back with it, and the counter survives retry resets, capped lists and replace-imports). "Verdict: Safe to implement".
- Label fix after round 6 (orchestrator): the job-failure-events decision was renumbered D20 → D23, because D20 already names Eval. No content changed.

## Review round 7 — 2026-12-08 (Amendment 1, round 1)
Codex `sol` high, on Amendment 1 only (S1–S11 built at `ea4c84a`): 1 Major, 1 Minor. Both accepted after checking the cited code; no push-back, no escalation.
- Major, cold e5 inference under the store `Mutex` and `submit_step`'s write transaction (D26, D34; `src/server/mod.rs:123`, `src/store/jobs.rs:1325, 1598, 1633`): new D38. `search_response` embeds the query before `run_store` and calls the new `Store::search_hybrid_with` (`search_hybrid` keeps its signature). The jobs handlers and the built-in worker read the needed passage texts under a short lock (`Store::submit_passages`, `Store::active_job_passages`, read-only), release it, warm the passage cache (`Semantic::warm`; the cache now evicts first-in-first-out), then run the unchanged `claim_step`/`submit_step`, whose embeddings are cache hits. Tests: `extract_submit_embeds_outside_the_store_lock`, `builtin_host_submit_embeds_outside_the_store_lock`, `claim_warms_active_job_findings`, `query_embedding_runs_outside_the_store_lock`, `search_hybrid_with_equals_search_hybrid`, `submit_passages_are_what_decide_embeds`, `submit_passages_never_writes`, `active_job_passages_lists_pending_and_running_findings`, `warm_embeds_missing_texts_only_when_ready` (S13); S16 run 5 measures a 50-finding real-model submit.
- Minor, contradictory "no match" checks (S15, S16): the deletion grep now targets implementation symbols (`mod wordpiece`, `wordpiece::`, `WordPiece::`, …); `static-similarity` may remain only in the config rejection test and the README upgrade note.
- Own lens: D29's floor is recorded as chosen on TUNE's cosines (D20's note names it); D26 cites §10.2 for prepacking's slowdown; intra-op threads fall back to 1 when the CPU count is unknown; the passage cache lock is never held while embedding; S15 renames the model in `query_reasons_per_state`; D37 adds the measured +1.2 ms process start of an ONNX Runtime binary (scout §10.11).
status: in-progress

## Review round 8 — 2026-12-08 (Amendment 1, round 2)
Codex `sol` high, on Amendment 1 only: 2 Major (1 REPEAT, 1 NEW). Both accepted after checking the cited code; no push-back, no escalation.
- Major, REPEAT, round 1's warm-up did not guarantee inference outside the lock (D34, D38; `src/store/jobs.rs:646, 700, 1222, 1295`): a job with more texts than the 4 096-entry first-in-first-out cache misses every text in a sequential pass, and a failed job that `job_tick` requeues inside the claim was never warmed. Fix: prepared embeddings are kept per job (D34): adding never removes, and whole jobs are dropped only when a strict step starts under the store lock, never the request's own. Extraction steps run strict (`Semantic::strict`): `passage` only looks up, and a miss returns `StoreError::NotPrepared` naming the job, which rolls back the step's transaction; `run_prepared` releases the lock, prepares that job's texts and runs the step again. Tests: `strict_passage_only_looks_up`, `prepare_embeds_a_text_once`, `strict_keeps_the_request_jobs_and_the_most_recent`, `preparing_never_removes_a_guarded_steps_passages`, `another_model_misses`, `large_jobs_have_no_capacity_limit`, `strict_miss_is_a_store_error`, `job_passages_are_what_claim_embeds`, `a_miss_rolls_back_the_submit`, `a_miss_rolls_back_the_claim`, `a_due_retry_is_named_by_its_miss` (S13).
- Major, NEW, the claim warm-up could outlast the client's 30 s timeout and leave a lease the worker never sees (D38; `src/client.rs:12`, `src/server/jobs.rs:47`): claims prepare only the job their step selected; preparation inside an HTTP request stops at `PREPARE_BUDGET` (15 s) and answers 503 `preparing` with nothing written; what it embedded stays for the next request; the worker sends the same claim or submit again after its poll interval (`ClientError::Preparing`, `HostError::Retry`). `Store::active_job_passages` and `Semantic::warm` are gone. Tests: `prepare_stops_at_its_deadline_and_keeps_its_work`, `claim_prepares_only_the_selected_job`, `claim_answers_preparing_without_a_lease`, `submit_answers_preparing_and_the_resend_finishes`, `preparing_answer_is_its_own_error`, `preparing_is_a_retry`, `tests/worker_retry.rs` (S13).
- Own lens: a dedicated `ClientError::Preparing` instead of retrying every 503, so `store_busy` and other commands keep today's exit codes; `prepare` copies an entry another job already holds instead of embedding it again; S16's real-model run goes through `run_prepared`.
status: in-progress

## Review round 9 — 2026-12-08 (Amendment 1, round 3)
Codex `sol` high, on Amendment 1 only: 2 Major (1 REPEAT, 1 NEW). Both accepted after checking the cited code; no push-back, no escalation. Codex confirmed the strict lookup, the rollback on a miss, the prefixes and the web-view interfaces.
- Major, REPEAT, the budget did not bound a wait for the session behind other inference, so a preparation could end `Done` after the client's timeout and the step could still write a lease (D26, D38; `src/client.rs:12`, `src/store/jobs.rs:1138`): D26 admission (queries first; records and passages take the session by `try_lock` only while no query waits); `Embedder::embed_until` gives up at the deadline (`Expired` → `OutOfTime`); `run_prepared` checks the deadline after it holds the store lock and runs no step after it. Tests: `late_preparation_never_runs_the_step`, `claim_waits_for_the_session_only_until_its_deadline` (S13, with the new `HeldEmbedder`), `embed_until_gives_up_while_the_session_is_held`, `waiting_query_goes_before_passages` (S14).
- Major, NEW, R8's check left out the new contention (D37, C10; `src/bench.rs:670`, `src/store/jobs.rs:245`): the bench worker submitted no findings, so searches never waited behind finding inference. New D39: `ck bench run --findings <n>` (default 10 findings of 1 000 chars per extract step, `new` for every judged finding), `bench_turns` carries the quoted marker, overlap is counted and reported, and R8 conditions need findings and at least one overlapping submit; `--findings 0` is the baseline S16 also reports. Tests: `bench_findings_survive_parsing`, `bench_judge_output_answers_every_listed_finding`, `r8_shortfalls_need_overlapping_findings`, `findings_out_of_range_is_an_error`, the smoke run with `--findings 2` (S15); S16 run 3 runs both. Open item: the bench load is denser than one real job, and a certifying miss goes to the owner.
status: in-progress

## Review round 10 — 2026-12-08 (Amendment 1, round 4)
Codex `sol` high, on Amendment 1 only: no NEW or REPEAT finding. It confirmed that strict lookups with rollback keep inference out of the extraction store lock, that deadline-aware admission and the deadline check after locking close the hidden-lease gap, that worker resends keep the lease and output, that the bench needs findings and an overlapping submit, and that the web-view interfaces stay. R6 and R8 remain measurements S16 must pass (it stops on a miss); R8 on the owner's host over the LAN is still manual. "Verdict: Amendment 1 is safe to implement as-is, with completion contingent on its stated validation gates."
status: converged
