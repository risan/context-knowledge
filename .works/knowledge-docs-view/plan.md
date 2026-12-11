# Knowledge docs view — plan

Status: ready
Contract: brief.md
Scout: scout-context-knowledge.md
Review: converged — amendment cycle (D13, S9) in 2 rounds (Codex sol, high; round 3: 1 Major accepted (docs session check on the shared lock), 4 own-lens Minors; round 4: no findings, "safe to implement as-is"; no push-backs). Earlier cycle: converged in rounds 1–2.

## Approach
Add a read-only "Docs" section to the owner web view, mirroring the `/records` list pattern: a protected GET handler parses the query, reads through `run_store`, and renders maud (`src/web/records.rs:46` `list`, `src/store/web.rs:117` `browse_records`). One new store query returns a scope's head records with their current bodies in a single join. Topics are computed outside the store lock from the vectors the search index already holds in memory (`Semantic` → `VectorIndex`, `src/embedding/mod.rs:715`, `src/embedding/index.rs:19`). The clustering is a deterministic spherical k-means, and its result is cached per scope and status set until that scope's records or their vectors change. Clustering and page rendering run in one `spawn_blocking` task with no lock held (D12). Bodies are rendered with `pulldown-cmark`, which turns raw HTML into text and drops links and images, so pages keep the no-script, no-external-link rules. Each record is a `<details>` element, which needs no JavaScript under the current CSP (`src/web/mod.rs:22`). Amendment (R8): the docs reads and the docs routes' session check go through a read-only connection of their own instead of `run_store`, so they never take the shared store lock (D13, S9).

## Decisions
- D1 — Render Markdown with `pulldown-cmark` (`default-features = false`, features `["html"]`), filtering events before `html::push_html`:
  - `Html` and `InlineHtml` become `Text`.
  - A link keeps its text; its destination follows as escaped text in parentheses when it differs from the text.
  - An image becomes its alt text.
  - `SoftBreak` becomes `HardBreak`, so a single newline in a body still breaks the line.
  - No parser options are enabled: tables would emit `style=` attributes, which tests/web.rs:540 bans.
  - Rejected: a hand-written mini renderer, which is a larger escaping risk for no gain.
- D2 — The output is wrapped in `PreEscaped` inside a `div class="md"`. This is the first body-derived raw HTML, so it is pinned by unit tests and by the extended escaping test (S5). Rejected: walking events into maud by hand, which duplicates the renderer.
- D3 — URLs:
  - `GET /docs` is the index.
  - `GET /docs/{*scope}` is a scope page, e.g. `/docs/global` or `/docs/github.com/acme/api`.
  - `?with=outdated` adds outdated records; `?with=archived` adds outdated and archived records.
  - Any other `with` value returns 400, as `status=bogus` does on `/records`.
  - A scope that is not `global` and not equal to its own `repo::canonical_identity` returns 404. So does a scope with no record in any status.
  - Rejected: `/docs?scope=`, because a path reads better and needs no select.
- D4 — Store queries live in `src/store/web.rs` (new functions):
  - `DocsStatuses` (new enum: `Default`, `WithOutdated`, `WithArchived`) has `fn statuses(self) -> &'static [Status]` and `fn parse(Option<&str>) -> Option<Self>`.
  - `docs_scopes(&self, DocsStatuses) -> Vec<(String, i64)>` runs `SELECT scope, COUNT(*) … WHERE status IN (…) GROUP BY scope`.
  - `docs_records(&self, scope: &str, DocsStatuses) -> Vec<DocRecord>` (new struct: id, version, kind, title, status, updated_at, body) runs one `records JOIN record_versions ON v.record_id = r.id AND v.version = r.version` query.
  - `scope_has_records(&self, scope) -> bool`.
  - Owner grouping happens in Rust from the scope string: the owner is the identity minus its last path segment, and the repository name is that last segment. Rejected: SQL string slicing.
  - The owner's label drops a leading `github.com/` (`github.com/acme` → `acme`; `gitlab.com/acme` stays). Owners are sorted by label and repositories by name, so the order is `acme`, `gitlab.com/acme`, `zed` (R1).
- D5 — Vectors:
  - `VectorIndex::vector(&self, id) -> Option<Vec<f32>>` (new) dequantizes one record's vector (`value × scale`).
  - `Semantic::vectors_for(&self, ids: &[String]) -> HashMap<String, Vec<f32>>` (new) reads them under one engine read lock and releases it on return.
  - It returns whatever the installed engine's index holds, in any state. During `Indexing`, the index already holds every stored vector (`src/embedding/sync.rs:72`). With no engine installed (`Disabled`, `Missing`, `Loading`) it returns an empty map.
  - Kind groups replace topics only when the state is `Disabled` (R7). In every other state, a record without a vector goes to "Not yet sorted".
- D6 — Clustering, in `src/web/topics.rs` (new), as the pure function `pub fn cluster(items: &[TopicInput]) -> Vec<Topic>`:
  - `TopicInput { title, vector: Option<Vec<f32>> }` and `Topic { label: String, members: Vec<usize>, unsorted: bool }`. The input is every shown record, ordered by id, so the order is deterministic. Each vector is normalised once on entry.
  - Small scope: with fewer than 30 items in total, with or without vectors, one topic holds every item and the view shows no heading (R7).
  - Otherwise the `m` items with a vector are clustered, and the items without one form a last topic with `unsorted = true` when there are any.
  - Number of topics: `k = min(clamp(round(sqrt(m / 3)), 2, 60), m / 3)` (integer division). With `k < 2`, the vectored items form one topic.
  - Starting points use deterministic k-means++:
    - The first center is the item with the highest dot product with the sum of all vectors. Ties go to the lower index, so a zero sum picks item 0.
    - Each further center is drawn with weight `max(0, 1 − best cosine to the chosen centers)`, using a splitmix64 generator with a fixed seed (new, a few lines in `topics.rs`).
    - Seeding stops early when every weight is below `1e-6`, so duplicates of chosen centers never become extra centers.
  - Iterations: spherical k-means.
    - Assign each item by highest cosine; ties go to the lower topic index.
    - Recompute each center as the normalised sum of its members. A center with no members, or whose member sum has a norm below `1e-6`, keeps its previous value, so no NaN can arise.
    - At most 25 iterations, stopping early when no assignment changes.
  - Afterwards:
    - Empty topics are dropped.
    - Each member of a topic with fewer than 3 members moves to its highest-cosine center among the topics with at least 3 members (ties go to the lower index), in one pass.
    - If no topic has 3 members, the vectored items form one topic.
    - Every item ends in exactly one topic.
  - Rejected:
    - HDBSCAN-style density clustering, which is more code and less predictable. An LLM is excluded by the brief.
    - Farthest-point seeding, which picks outlier records as most of the 45 centers. After the tiny topics are dissolved, most records would end in a few giant topics.
- D7 — Labels, in `topics.rs`:
  - Title words are lowercased and split on characters that are not alphanumeric, `_` or `-`.
  - Dropped: words under 3 characters, pure numbers, and a fixed English stopword list (new const, about 80 words).
  - Each word is scored per topic with c-TF-IDF: `(count in topic / words in topic) × ln(1 + average words per topic / count across all topics)`.
  - The label is the top 3 words joined with `, `. Ties sort alphabetically. With no words left, the label is `Topic <n>`.
  - Topics are ordered by size (largest first), then label. "Not yet sorted" comes last.
  - Rejected: labelling with the medoid record's title, which names a single record, not the topic.
- D8 — Order inside a topic, and in kind groups when embeddings are off:
  - First by kind rank: decision, gotcha, procedure, fact, preference, then other kinds alphabetically.
  - Then confirmed before every other status; the other statuses are not ranked against each other (R2).
  - Then `updated_at` descending, then `id`.
  - Kind-group mode (embeddings `Disabled`) uses the same kind rank for the group order.
- D9 — Topic cache:
  - `TopicCache` (new, `src/web/topics.rs`) is `Mutex<HashMap<(String, DocsStatuses), (Fingerprint, Arc<Vec<Topic>>)>>`, held in a new `AppState` field `topics: Arc<TopicCache>`. It is set in the two `AppState` struct literals: `run` (`src/server/mod.rs:292`) and `test_state` (`:414`), which `src/server/jobs.rs:637` reuses.
  - `fingerprint(model, items)` (new, pure) is the SHA-256 (the `sha2` dependency already exists) of the model name, then, for each record in id order, its id, its version, and its vector's `f32` values as little-endian bytes (or a no-vector marker).
    - Hashing the vector itself matters. An edit bumps the version while the old vector stays in the index until the worker re-embeds it at the same version (`src/store/schema.rs:179`, `src/store/vectors.rs:157`). Only the vector bytes show that replacement.
    - Global hashes about 9.4 MB per load; S7 measures it.
  - `get_or_compute(key, fingerprint, compute)` looks up under the mutex and releases it, computes on a miss with no lock held, then inserts. Two concurrent cold loads may both compute; the result is the same.
  - Rejected: a process-wide `static`, because integration tests run several servers in one process.
- D10 — Page markup:
  - Record rows are `details > summary` (title, kind badge, status badge), then the rendered body, then an "Open record" link to `/records/{id}`.
  - Topic headings carry `id="topic-<n>"`, and the contents list links `#topic-<n>`.
  - The status switch on both docs pages is three links to the same page: no `with`, `?with=outdated` and `?with=archived`. The current one carries `aria-current="page"`. Scope links on the index carry the current `with`, so a scope page opens with the same statuses its count used (R4).
  - The headings rule is the same in both modes: a scope under 30 shown records has no headings, whether it shows topics or kind groups (R7).
  - A scope with no shown record under the chosen statuses shows one line: "No records with these statuses."
  - There is no inline `style=`. The new CSS goes into `STYLE`, which is 5,822 bytes today against an 8,192-byte cap (`src/web/view.rs:1141`).
- D11 — AC6 and AC10 are measured by an ignored test on a copy of the owner's DB, made with `sqlite3 <live> ".backup <copy>"`. It never opens the live DB.
  - It drives the handler's own pipeline (D12) in process:
    - `docs_records` on the copy.
    - `Semantic::vectors_for` on a `Semantic` in state `Ready`. It holds the copy's index from `load_vectors` (model id and dims read from the copy's `record_vectors`), installed with a stand-in `TestHash` embedder that `vectors_for` never calls.
    - `docs::scope_html` with a fresh `TopicCache`.
  - The test runs this sequence, and each step must take under 1 s:
    1. A first load (cold) and a repeat load (warm).
    2. An edit of one record in that scope on the copy (`write_version`, so the version bumps and the old vector stays), then the first load after the change.
    3. A replacement of that record's vector (`Semantic::apply` with an `IndexChange::Upsert` of a changed vector, as the worker does after re-embedding), then the first load after it, then a repeat.
  - Rejected: a copy server measured over HTTP. It needs the e5 model loaded and an owner password reset on the copy. It adds the embedding drain and the network to the timing without covering more of the page pipeline.
- D12 — The scope page's request pipeline is one `docs::scope_html` (new, a sync `pub fn`), shared by the handler and S7:
  1. The handler reads the store through `run_store`: `scope_has_records` and `docs_records` in one closure. Since D13 this closure runs through `run_docs_read` on the docs reader.
  2. It calls `state.semantic.vectors_for(ids)` and `state.semantic.state()`. The engine read lock is held only inside that call.
  3. It runs one `spawn_blocking` task, `scope_html(records, vectors, mode, &topics, key, session, with) -> Markup`. The task computes the fingerprint, looks up or fills the cache, clusters on a miss, renders every Markdown body, and renders the whole page. No store or engine lock is held in it.
  - The async handler only awaits and wraps the result, so parsing about 6,100 bodies for `global` never runs on one of the server's 2 async workers (`src/server/mod.rs:254`). This holds even on a cache hit.
  - The index page holds no bodies; it renders in the handler.
  - Rejected: rendering in the handler after a blocking clustering step, which keeps the Markdown work on an async worker.

- D13 — Docs reads use their own read-only connection (R8, AC11, Q5):
  - `DocsReader` (new, `src/store/reader.rs`) holds `Mutex<rusqlite::Connection>` opened on the server's DB path with `OpenFlags::SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX | SQLITE_OPEN_URI`, the store's `BUSY_TIMEOUT`, and `PRAGMA query_only = ON`. It does not go through `configure` (`src/store/mod.rs:218`), which sets `IMMEDIATE` transactions and the WAL switch, both writes.
  - It is opened in `server::run` (`src/server/mod.rs:270`) from `config.db`, before the `AppState` literal (:293). `serve` has already run `Store::open` (:250), so migrations and WAL mode are in place; WAL lets it read while the shared connection writes. An open failure stops `ck serve` with "cannot open the docs reader …", like the store's own open error. A second connection on the same file already exists in the server: the embedding worker's `Store::open` (`src/embedding/sync.rs:60`).
  - The docs queries (`docs_scopes`, `docs_records`, `scope_has_records`) become free functions over `&rusqlite::Connection` in `src/store/web.rs`; the existing `Store` methods delegate to them, so the S2 unit tests keep working unchanged.
  - `DocsReader::read(|conn| …)` runs the closure inside one deferred read transaction (a consistent snapshot, like `read_snapshot`, `src/store/portable.rs:65`). A poisoned reader mutex is taken over, as `run_store` does (`src/server/mod.rs:143`).
  - `AppState` gets `docs_reader: Option<Arc<DocsReader>>`. `server::run` sets `Some`; the in-memory state (`test_state`, `src/server/mod.rs:411`) sets `None`, because a second connection cannot see an in-memory database.
  - `run_docs_read(&state, work)` (new, `src/server/mod.rs`, next to `run_store` at :136, because the auth middleware calls it too) takes `work: FnOnce(&Connection) -> Result<T, StoreError>`. With a reader it runs `work` in `spawn_blocking` through `DocsReader::read`. With `None` it runs it through `run_store`, inside the store's `read_snapshot`, on the store's connection, via `Store::read_in_snapshot` (new, a few lines; `Store.conn` is private, `src/store/mod.rs:34`). Every docs handler read goes through it.
  - Session check on the docs routes: `require_session` validates every request through `run_store` (`src/web/auth.rs:134`), so it alone would make `/docs` wait for the shared lock.
    - `web_session_valid` and what it reads (`owner_digest`, `src/store/web.rs:113`; `owner_password_hash`, `src/store/owner.rs:19`) become free functions over `&Connection` too. The `Store` methods delegate, so the same query keeps expiry, owner-password and deleted-session checks, and the existing unit tests (`session_is_valid_until_it_expires`, `changing_the_owner_password_invalidates_sessions`, `src/store/web.rs:650`, :667) still pin them.
    - The body of `require_session` moves into `check_session(state, request, next, lane)` (new, `src/web/auth.rs`), unchanged except for where it reads the session: through `run_store` for the store lane, `run_docs_read` for the docs lane. `require_session` calls it with the store lane, and `require_docs_session` (new) with the docs lane. Origin, CSRF and the login redirect stay one code path.
    - In `src/web/mod.rs` `router` (:181), the two docs routes move from `protected` to a `docs` router layered with `require_docs_session`. It is merged next to `protected`, before the `security_headers` layer, so the docs routes keep their headers and no route is left without a session layer.
    - Every other route keeps its session check on the shared store, so record pages never queue behind a slow docs read on the reader.
  - Rejected:
    - A connection pool: one docs reader is enough, and concurrent docs loads queue only behind each other.
    - Opening a connection per request, which pays the open and schema-cache cost on each load.
    - Choosing the session lane by matching `/docs` in the request path inside `require_session`, which ties the auth code to the docs URLs. A later `/docs…` route would silently pick a lane.
    - Validating every route's session on the reader, which would queue record pages behind docs reads.

## Tests
- Command: `cargo test -j 2 -- --test-threads=2` (README.md:803, used by every earlier plan). Then run `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check`.
- Check `free -h` (at least 4 GB free) before each cargo run.

## Steps
### S1 — Safe Markdown rendering [AC3, AC4]
- Tests first: unit tests in `src/web/markdown.rs` (new):
  - `renders_inline_code_fences_bold_lists_and_breaks`: input `` a `x` **b** *c* `` plus a fenced block, a `- item` list, a `1. item` list and `line1\nline2`. Output contains `<code>x</code>`, `<pre><code>`, `<strong>b</strong>`, `<em>c</em>`, `<ul>`, `<ol>`, and `line1<br />` (or the exact form pulldown emits).
  - `raw_html_is_text`: `<script>alert(1)</script>` and `<b onclick=x>` come out as `&lt;script&gt;` and `&lt;b onclick=x&gt;`; the output has no `<script` and no `<b `.
  - `links_and_images_lose_their_markup`: `[t](javascript:alert(1))`, `<http://x.y>` and `![alt](http://x/y.png)` produce no `<a`, no `href=`, no `<img`, no `src=`, and no `href="http`. The text `t (javascript:alert(1))` appears escaped, and so does `alt`.
  - `tables_are_not_enabled`: a pipe table yields no `<table` and no `style=`.
- Change:
  - `Cargo.toml`: add `pulldown-cmark = { version = "<latest 0.13.x>", default-features = false, features = ["html"] }`.
  - `src/web/markdown.rs` (new): `pub fn render(body: &str) -> maud::Markup` per D1 and D2.
  - `src/web/mod.rs`: add `pub mod markdown;`.
- Verify: `cargo test -j 2 --lib web::markdown -- --test-threads=2` → green.

### S2 — Docs store queries [support, AC1, AC2, AC5]
- Tests first: unit tests in the existing `#[cfg(test)]` module of `src/store/web.rs` (:337):
  - `docs_scopes_counts_by_status_set`: seeds global, `github.com/a/b` and `gitlab.com/c/d` with every status. Default counts confirmed, unverified and conflict only; `WithOutdated` adds outdated; `WithArchived` adds archived.
  - `docs_records_returns_current_body`: an edited record returns its latest body and version once.
  - `docs_records_filters_scope_and_status`: another scope's records and the excluded statuses are absent.
  - `scope_has_records_sees_archived`: true for a scope whose only record is archived; false for an unknown scope.
  - `docs_statuses_parse`: `None` → Default; `outdated`; `archived`; anything else → `None`.
- Change: `src/store/web.rs` — `DocsStatuses`, `DocRecord`, `docs_scopes`, `docs_records` and `scope_has_records` (all new, D4).
- Verify: `cargo test -j 2 --lib store::web -- --test-threads=2` → green.

### S3 — Vectors for a set of records [support]
- Tests first:
  - `src/embedding/index.rs` tests (:231), `vector_dequantizes_and_misses_unknown`: an upserted `Embedding::from_f32(&v)` comes back within 1/127 per value; an unknown id returns `None`; a removed id returns `None`.
  - `src/embedding/mod.rs` test module (:244), `vectors_for_reads_the_installed_index`: with an engine installed, it returns the vectors of the known ids only, both in state `Ready` and in state `Indexing`. A `Semantic::new(.., EngineState::Disabled)` with no engine returns an empty map.
- Change: `VectorIndex::vector` and `Semantic::vectors_for` (new, D5).
- Verify: `cargo test -j 2 --lib embedding -- --test-threads=2` → green.

### S4 — Topic clustering, labels and cache [AC9, support AC6, AC10]
- Tests first: unit tests in `src/web/topics.rs` (new):
  - `separate_subjects_land_in_separate_topics`: 40 items, 20 near vector A titled "… billing invoice …" and 20 near an orthogonal vector B titled "… worker queue …". With `k = 4`, a subject may split, so the test asserts that no topic holds items of both subjects. Every topic's label contains a word of its subject: `billing` or `invoice`, or `worker` or `queue`.
  - `same_input_same_topics`: two calls on the same input give equal output.
  - `small_scope_has_one_unheaded_topic`: 29 items, 5 of them without a vector, give one topic holding all 29 with `unsorted = false`. The view shows no heading for it.
  - `thirty_shown_with_few_vectors_are_clustered`: 40 items, 20 with vectors in two subjects and 20 without. The vectored items form subject-pure topics, and the last topic is `unsorted` with exactly those 20.
  - `items_without_vector_go_last_as_unsorted`: 35 items, 3 without a vector. The last topic has `unsorted = true` and holds exactly those 3.
  - `identical_vectors_give_one_topic`: 40 items with the same vector give exactly one topic holding all 40 (seeding stops after one center).
  - `opposing_vectors_stay_finite`: 20 items of `v` and 20 of `−v` (zero sum, so the first center is item 0) give two topics, and every item is in exactly one.
  - `tiny_topics_are_dissolved`: one outlier plus 2 near-duplicates in a 40-item input leave no topic under 3 members, and every item is in exactly one topic.
  - `labels_skip_stopwords_numbers_and_short_words`: titles full of "the", "and", "2026" and "id" do not put those words in the label.
  - `fingerprint_tracks_versions_and_vectors`: the same input gives the same fingerprint. Each of these changes it: a bumped version, a vector that appears, and a vector replaced at the same version.
  - `cache_reuses_until_fingerprint_changes`: same fingerprint → an `Arc::ptr_eq` result. A different fingerprint gives a recomputed result.
- Change: `src/web/topics.rs` (new): `TopicInput`, `Topic`, `cluster` with its splitmix64 seeding, `label_words` (D6, D7), `fingerprint` and `TopicCache::get_or_compute(key, fingerprint, compute)` (D9). Add `pub mod topics;` in `src/web/mod.rs`. Add the `AppState.topics` field and set it in the two struct literals (D9).
- Verify: `cargo test -j 2 --lib web::topics -- --test-threads=2` → green; `cargo build -j 2` → no errors.

### S5 — Docs pages, routes and navigation [AC1, AC2, AC4, AC5, AC7, AC9]
- Tests first, in `tests/web.rs`:
  - Extend `protected_routes` (:134) with `GET /docs` and `GET /docs/global`. `every_web_route_requires_a_session_and_changes_nothing` (:268) then covers the login redirect.
  - Extend `every_page_is_self_contained` (:507) with `/docs`, `/docs/global` and `/docs/global?with=archived`.
  - Extend `user_text_is_escaped_everywhere` (:1587) so a seeded body holds `<script>alert(1)</script>`, `<img src=x>` and `[x](javascript:alert(1))`. The `/docs/<scope>` page has no `<script`, no `<img`, no `<a href="javascript`, and does contain `&lt;script&gt;`.
  - `docs_index_groups_scopes_by_owner` (new): seeds global, `github.com/acme/api`, `github.com/acme/web`, `github.com/zed/tool` and `gitlab.com/acme/x`. The page shows Global first, then `acme` with `api` and `web` in order, then `gitlab.com/acme`, then `zed`, each with its count (D4).
    - A scope whose records are all archived is absent by default and present with `?with=archived`. There, its link carries `?with=archived`.
    - Its scope page without `with` answers 200 with the one-line empty state (D10).
  - `docs_scope_page_lists_each_record_once_in_order` (new): seeds 6 records of mixed kinds and statuses in one repo (fewer than 30, so there are no topic headings).
    - Each id appears exactly once inside a `<details>` without the `open` attribute, in D8 order, each linking `/records/{id}`.
    - The seed includes two records of one kind, one unverified and one conflict, where the conflict record is the newer. It comes first, which proves that only confirmed is ranked before the rest (D8).
    - Outdated and archived records are absent by default. `?with=outdated` adds the outdated one; `?with=archived` adds both.
  - `docs_scope_page_renders_markdown` (new): a body with backticks and a list shows `<code>` and `<li>` on the docs page. The record page `/records/{id}` still shows the numbered line table (`lines_table`, unchanged).
  - `docs_bad_inputs` (new): `?with=bogus` → 400; `/docs/not%20a%20repo` → 404; `/docs/github.com/none/such` (valid but empty in every status) → 404.
  - `docs_topics_with_test_hash` (new, `TestServer::start_with_config(&test_hash_config(&[&["billing","invoice"], &["worker","queue"]]))`):
    - Seeds 40 records in two subjects in one repo, plus one record whose title and body are punctuation only (`???`, `!!!`). `TestHash` cannot embed that record (`src/embedding/test_hash.rs:64`), so it never gets a vector.
    - The test then calls `wait_embedded`, and then waits (`wait_until`) for `ck status --json` to show `embedding.indexed == 40`. A batch clears the queue before `semantic.apply` adds its vectors (`src/store/vectors.rs:239`), so `pending == 0` alone can return early.
    - The page has topic headings with `id="topic-`, a contents list linking each `#topic-`, and the two subjects under different headings.
    - The punctuation record shows under "Not yet sorted", and a reload gives identical HTML.
    - No record is created after the wait, so the embedding worker cannot race the assertions.
  - `docs_groups_by_kind_when_embeddings_off` (new, config `[embedding]\nmodel = "none"`): 32 records in one repo have kind-name headings in D8 order. A second repo with 5 records has no headings (D10).
- Change:
  - `src/web/docs.rs` (new): handlers `index` and `scope_page`, query `DocsQuery { with: Option<String> }`, and `scope_html` (D12). The scope page flow follows D12: `run_store` (exists check, `docs_records`), then `state.semantic.vectors_for`, then one `spawn_blocking` running `scope_html` (fingerprint, cache, clustering, Markdown and page render).
  - `src/web/mod.rs`: add `pub mod docs;` and the routes `/docs` and `/docs/{*scope}` in the `protected` router (:144).
  - `src/web/view.rs`: `Section::Docs`, plus its `top_bar` link (between Records and Consolidation) and `crumbs` arm; `docs_index` and `docs_scope_page` views (new); docs CSS added to `STYLE`. Keep `stylesheet_is_small_and_self_contained` (:1141) passing.
- Verify: `cargo test -j 2 --test web -- --test-threads=2` → green, including every existing test.

### S6 — Demo seed and screenshots [AC8]
- Tests first: none can fail first. The check is `CK_WEB_DEMO_DIR=<empty dir> cargo test -j 2 --test web_demo -- --ignored seed_docs_demo`. It prints the docs URLs, and the build report carries 1440×900 screenshots of `/docs` and one repository page with two records opened.
- Change: `tests/web_demo.rs` gets `seed_docs_demo` (new, `#[ignore]`). It mirrors `seed_web_demo` (:620) with a `test-hash` config with three concept groups and about 45 records in `github.com/acme/api`. The bodies use inline code, a fenced block and a list. It adds a few global, `github.com/acme/web-frontend-monorepo` and `github.com/zed/tool` records, and adds the docs URLs to its printed list.
- Verify: the command above → the URLs print. The screenshots show the owner grouping, topic headings, badges, and one rendered body.

### S7 — Measurement on a copy of the owner's DB [AC6, AC10]
- Check, with no test that can fail first:
  - Copy the DB: `sqlite3 ~/.local/share/ck/ck.db ".backup <scratch>/ck-copy.db"`, with at least 4 GB free memory and 3 GB free disk.
  - Run `CK_DOCS_DB=<scratch>/ck-copy.db cargo test --release -j 2 --test docs_timing -- --ignored --nocapture`.
- Change: `tests/docs_timing.rs` (new, one `#[ignore]` test) runs the D11 sequence for `global` and for the scope with the most default-status records.
  - Each load times `docs_records`, `vectors_for` and `scope_html` (fingerprint, cache, clustering on a miss, render).
  - It prints the times per step, the HTML bytes, and every topic label with its size.
- Verify: global and the largest repository take under 1 s of total load time each in every D11 step: cold, warm, after the edit, and after the vector replacement. The output goes into the build report. Delete the copy afterwards.

### S8 — README [support]
- Check: README "Web view" section (README.md:54-70) gets one paragraph on Docs: the index by owner, topic pages, the `with` switch, and that editing stays on the record page.
- Verify: read-through; `cargo test` is unaffected.

### S9 — Read-only connection for docs reads [AC11]
- Tests first:
  - `src/store/reader.rs` (new) unit tests, on a temp-file store:
    - `reader_refuses_writes`: an INSERT through the reader fails with a read-only error, and the row is absent through `Store`.
    - `reader_sees_later_commits`: a record created through `Store` after the reader opened is returned by the next `docs_records` read.
    - `reader_reads_while_store_is_busy`: one thread holds an open `IMMEDIATE` write transaction on the `Store` connection; the reader's `docs_records` still returns within 2 s.
  - `src/web/docs.rs` unit test `docs_pages_answer_while_the_store_lock_is_held` (`#[tokio::test(flavor = "multi_thread", worker_threads = 2)]`, as `src/server/routes.rs:593`), through the real router and session layer:
    - Setup: a temp-file `Store` with an owner password hash, one web session (`create_web_session`, cookie `ck_session=<token>`) and one global record. `test_state(store)` with `docs_reader` set to a `DocsReader` on the same file. `crate::server::router(state.clone())` served in process on `127.0.0.1:0` with `axum::serve`.
    - Requests use a `ureq` agent with `http_status_as_error(false)`, `max_redirects(0)` and a 5 s global timeout (as `tests/common/web.rs`), run in `spawn_blocking`.
    - While a thread holds `state.store`'s mutex: `GET /docs` and `GET /docs/global` with the cookie answer 200 within the timeout, and the scope page lists the record. Then the lock is released; the holding thread is joined on every path, so a failure cannot leave it held.
    - A second global record created through `run_store` shows on the next `GET /docs/global` (AC11, next load).
    - After the owner password hash changes through `run_store`, both URLs answer 303 to `/login`: session invalidation holds on the docs lane.
    - It fails before the change: `require_session` waits on the held mutex, so both requests time out.
  - Existing tests stay green and keep the login rules pinned on the new layer: `every_web_route_requires_a_session_and_changes_nothing` (tests/web.rs:278, `/docs` and `/docs/global` in `protected_routes`), every docs test in `tests/web.rs` (file-backed `TestServer`s, so they run the reader path), and the S2 store tests through the delegating methods.
- Change:
  - `src/store/reader.rs` (new), with `Store::read_in_snapshot`; `src/store/mod.rs` (`pub mod reader;`).
  - `src/store/web.rs` and `src/store/owner.rs`: free functions; the `Store` methods delegate.
  - `src/server/mod.rs`: `AppState.docs_reader`, opened in `run`, `None` in `test_state`; `run_docs_read`.
  - `src/web/auth.rs`: `check_session`, `require_docs_session`. `src/web/mod.rs`: the `docs` router.
  - `src/web/docs.rs`: `index` and `scope_page` read through `run_docs_read`.
  - `tests/docs_timing.rs`: S7 times the read through `DocsReader`.
- Verify:
  - `cargo test -j 2 -- --test-threads=2` → green; clippy and fmt clean.
  - Rerun S7 on a fresh `.backup` copy, with the S7 memory and disk check, and delete the copy afterwards. Global and the largest repository stay under 1 s in every D11 step. The S7 table in the build report is replaced, because the earlier numbers timed reads on the shared connection (AC6).

## Risks
- Cold clustering of global (about 6,100 × 384 × 45 topics × up to 25 iterations ≈ 2.6 G multiply-adds) could pass 1 s.
  - S7 measures it in release.
  - If it misses, the builder lowers the iteration cap to 15 and the topic cap to 40, recording an amendment with the measured numbers.
  - The cache makes repeat loads cheap either way.
- The `global` page HTML could be about 4 MB (6,100 records × about 700 bytes with markup). R6 sets no size target. S7 reports the size so the owner can judge it.
- Topic labels may read poorly. AC10 puts the real labels before the owner. Label tuning is a follow-up, not a merge gate.
- Cache staleness: the fingerprint hashes every version and the vector bytes themselves, so an edit and the later re-embedding at the same version each invalidate it (D9). The hashing cost (about 9.4 MB for global) is part of every S7 timing. Memory is bounded by about 54 scopes × 3 status sets of topic member lists.
- Rendered Markdown is raw HTML. D1 and D2, the S1 unit tests, and the S5 escaping test pin it.
- A broken body can no longer be confused with its numbered lines, because the record page is unchanged (S5 `docs_scope_page_renders_markdown`).

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S2, S5 |
| AC2 | S2, S5 |
| AC3 | S1, S5 |
| AC4 | S1, S5 |
| AC5 | S2, S5 |
| AC6 | S4, S7 |
| AC7 | S5 |
| AC8 | S6 |
| AC9 | S4, S5 |
| AC10 | S7 |
| AC11 | S9 |
| Must not change: records list, search, filters, record page and line table | S5 (existing tests/web.rs suite, `docs_scope_page_renders_markdown`) |
| Must not change: self-contained pages | S5 (`every_page_is_self_contained` extended) |
| Must not change: hostile text escaped | S1, S5 (`user_text_is_escaped_everywhere` extended) |
| Must not change: login, sessions, security headers | S5 (`protected_routes`, `assert_security_headers`) |
| Must not change: JSON API and CLI | S5 (full `cargo test` suite) |

## Changes after build
- D1 — A fenced code block drops its info string (it was the one body-derived attribute: `class="language-…"`, escaped but a body value in an attribute). `markdown.rs` maps a fenced block to a plain one; test `fence_info_string_never_reaches_an_attribute`.
- D1 — The one other body-derived attribute is the numeric `start` of an ordered list (`<ol start="N">`, written from a parsed `u64`, so no free text). It is accepted and pinned by `the_only_body_derived_attribute_is_a_numeric_list_start`, which fails if any other attribute appears.
- D3 — An empty `with` (`?with=`) counts as absent, like an empty filter on `/records` (`src/web/records.rs:32`); `docs_bad_inputs` covers it. Every other unknown value still returns 400.
- D9 — The fingerprint also hashes each record's title (length-prefixed). Labels are built from titles, and a replacing import keeps ids and versions, so without it labels could stay stale. `fingerprint_tracks_titles_versions_and_vectors` covers it.

## Review round 1 — 2026-12-11

Codex sol (high), full round 1 of this cycle. Reviewer findings: 0 Blocker, 4 Major, 4 Minor, 0 Nit.
Plan body: 19 KB → 25 KB (+36%).
Verdict: fix F1–F8 before implementation.

- F1 Accepted, Major, NEW, D9, S4 — The fingerprint misses replacements of existing vectors. D9 fingerprint now hashes each record's id, version and vector bytes (f32 LE), so a re-embed at the same version invalidates the cache (schema.rs:179 trigger keeps the old vector until vectors.rs:157 upserts); S4 fingerprint_tracks_versions_and_vectors covers version bump, new vector and same-version replacement; S7 times the hashing.
- F2 Accepted, Major, NEW, D6, S4 — Empty and zero-norm centers make the specified clustering undefined. D6 now specifies k-means++ seeding that stops when every weight < 1e-6 (no redundant centers), centers with no members or a near-zero member sum keep their previous value (no NaN), empty topics dropped, dissolved members go only to topics with >= 3 members, one topic when none survive; S4 adds identical_vectors_give_one_topic and opposing_vectors_stay_finite.
- F3 Accepted, Major, NEW, D9, S5 — Markdown rendering still blocks the server’s async workers. D12 (new): fingerprint, cache, clustering, every Markdown render and the whole scope page run in one spawn_blocking task with no store or engine lock held; the async handler only awaits; S5 flow and Approach updated. No concurrency timing test: the structure is the fix and S7 times scope_html itself.
- F4 Accepted, Minor, NEW, D6, S4 — The small-scope exception counts vectors instead of shown records. D6 small-scope rule now counts all shown items (< 30 → one unheaded topic holding every item, vectors or not); k comes from the vectored count m; S4 adds thirty_shown_with_few_vectors_are_clustered and small_scope_has_one_unheaded_topic now includes items without vectors.
- F5 Accepted, Minor, NEW, D8, S5 — Full status ranking changes the brief’s ordering. D8 now ranks only confirmed before the rest, then updated_at desc, then id, matching R2/AC2; S5 order test seeds a newer conflict record ahead of an older unverified one of the same kind.
- F6 Accepted, Minor, NEW, D4, S5 — The index test prescribes an owner order that violates R1. D4 now gives owner labels (github.com/ dropped) and sorts owners by label; S5 expected order is Global, acme, gitlab.com/acme, zed.
- F7 Accepted, Major, NEW, D11, S7 — The benchmark does not exercise AC6’s first load after a record change. D11 rewritten and D12 added: S7 drives the handler's own pipeline in process (docs_records, Semantic::vectors_for on the copy's index, docs::scope_html with a fresh TopicCache) through cold, warm, first load after a write_version edit, and first load after a same-version vector replacement via Semantic::apply; each under 1 s.
- F8 Accepted, Minor, NEW, S5 — The unembedded-record integration test races the embedding worker. S5 docs_topics_with_test_hash now seeds a punctuation-only record that TestHash cannot embed (test_hash.rs:64 returns None, so apply_embedded drops it from the queue) and creates nothing after wait_embedded, so the worker cannot race the assertions.
- Own lens, Accepted, Minor — D6 farthest-point seeding picks outlier records as most centers, so after dissolving tiny topics most records collapse into a few giant topics; replaced with deterministic k-means++ (splitmix64, fixed seed), farthest-point listed under Rejected.
- Own lens, Accepted, Minor — S4 separate_subjects_land_in_separate_topics required each subject in one topic, but k = 4 for 40 noisy items lets a subject split; it now asserts no topic mixes subjects and every label carries its subject's word, which is what AC9 asks.
- Own lens, Accepted, closed with evidence, Minor — D9 named three AppState constructors; grep "AppState {" in src shows only src/server/mod.rs:292 and :414, and src/server/jobs.rs:637 calls test_state; D9 and S4 now say the two struct literals.
- Own lens, Accepted, Minor — the plan never said how the status switch is shown or that index scope links keep the chosen with; D10 now defines the three switch links with aria-current and with-carrying scope links; S5 index test checks the archived link carries ?with=archived.
- Own lens, Accepted, Minor — the brief's one-line empty state for a listed-but-empty scope URL was untested; D10 names the line and the S5 index test asserts 200 plus that line for an all-archived scope without with.
- Own lens, Accepted, Minor — kind-group mode under 30 records was undefined; D10 applies the R7 no-headings rule in both modes and the embeddings-off test now seeds 32 records plus a 5-record repo with no headings.
- Own lens, Accepted, Minor — vectors_for returned nothing unless Ready, so during Indexing (index already loaded, sync.rs:72) every record fell into "Not yet sorted" although its vector exists; D5 now returns what the installed index holds in any state, S3 test renamed and covers Ready and Indexing.

status: in-progress

## Review round 2 — 2026-12-11

Codex sol (high), scoped round 2 of this cycle. Reviewer findings: 0 Blocker, 0 Major, 1 Minor, 0 Nit.
Plan body: 25 KB → 25 KB (+1%).
Verdict: fix S5’s embedding-completion wait first

- F1 Accepted, closed with evidence, Minor, REPEAT, S5 — docs_topics_with_test_hash — The embedding wait still permits a race with the final index update. S5 docs_topics_with_test_hash now also waits with wait_until for ck status --json embedding.indexed == 40 after wait_embedded, since embed_pending commits the queue removal before semantic.apply (src/store/vectors.rs:239); grep shows "embedding.indexed == 40" in plan.md S5.

status: converged

## Review round 3 — 2026-12-11

Codex sol (high), full round 1 of this cycle. Reviewer findings: 0 Blocker, 1 Major, 0 Minor, 0 Nit.
Plan body: 29 KB → 34 KB (+16%).
Verdict: extend D13/S9 to isolate docs session reads and test both protected URLs before implementation

- F1 Accepted, Major, NEW, D13, S9 — Session middleware still blocks both docs URLs on the shared store lock. require_session validates through run_store (src/web/auth.rs:134, lock at src/server/mod.rs:143), so /docs would still wait on the shared lock. D13 now moves web_session_valid/owner_digest/owner_password_hash to free fns over &Connection (Store methods delegate; unit tests at src/store/web.rs:650/:667 still pin expiry and password invalidation), splits require_session's body into check_session(lane), adds require_docs_session on a separate docs router (src/web/mod.rs:181) so only docs routes read sessions on the reader; S9 test docs_pages_answer_while_the_store_lock_is_held drives the real router in process with a session cookie while the mutex is held, then checks the next-load commit and 303 after an owner password change.
- Own lens, Accepted, Minor — D13 said the reader opens "in server::run right after Store::open (:250)", but Store::open is in serve (:250) and run starts at :270; D13 now opens it in run from config.db before the AppState literal (:293), names the open-failure message, and notes it must skip configure (src/store/mod.rs:218 sets IMMEDIATE and the WAL switch).
- Own lens, Accepted, Minor — run_docs_read's None fallback through run_store needs a &Connection, but Store.conn is private (src/store/mod.rs:34) and run_docs_read was placed in src/web/docs.rs; D13 now puts run_docs_read next to run_store (auth calls it too) with an explicit FnOnce(&Connection) signature and Store::read_in_snapshot for the fallback.
- Own lens, Accepted, Minor — S9 switches tests/docs_timing.rs to DocsReader but never reruns it, so the AC6 numbers in the build report would describe the old shared-connection read; S9 Verify now reruns S7 on a fresh copy and replaces the table.
- Own lens, Accepted, closed with evidence, Minor — Approach and D12 step 1 still said docs reads go through run_store; both now point to D13 (grep "Amendment (R8)" and "Since D13" in plan.md).

status: in-progress

## Review round 4 — 2026-12-11

Codex sol (high), scoped round 2 of this cycle. Reviewer findings: 0 Blocker, 0 Major, 0 Minor, 0 Nit.
Plan body: 34 KB → 34 KB (+0%).
Verdict: safe to implement as-is

status: converged
