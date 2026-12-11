# Scout: context-knowledge

## Repo rules
- No AGENTS.md or CLAUDE.md in the repo (only the owner's global ones, not reproduced here). Unknown for repo-local rules.
- Web pages must stay self-contained: tests forbid `<script`, `<link`, ` src=`, ` style="`, `href="http`, `@import`, `url(`, and require exactly one `<style>` per page — tests/web.rs:506-568 (`every_page_is_self_contained`), :1183 (`pages_never_contain_secrets_or_scripts`).
- STYLE const is capped at 8192 bytes and may not contain `url(`, `@import`, `@font-face`, `<` — src/web/view.rs:1141-1150.
- README says "Every page carries `Cache-Control: no-store`" and the view is "small server-rendered" — README.md:54-70.
- Brief non-goal: "a dashboard beyond the browse-and-correct web view" — .works/persistent-memory/brief.md:54. docs/handoff.md:25: "Agents first. The web view is for the owner to read and correct."

## Map
- `src/web/mod.rs` — router, CSP/security-header middleware, `html_response`, `WebError`.
- `src/web/records.rs` — `list` (browse+search) and `record` handlers, `ListQuery`, `page_offset`.
- `src/web/view.rs` — all maud templates and the single `STYLE` const (view.rs:13-92); `list_page` :268, `record_body` :596, `lines_table` :449, `related_rows` :495, `source_body` :402.
- `src/web/auth.rs` — `require_session` middleware (cookie, CSRF, Origin).
- `src/store/web.rs` — `BrowseFilter`, `browse_records`, `browse_facets`, `version_list`.
- `src/store/records.rs` — `load_record`, `view_of`, `related`, `counts`; `src/store/schema.rs` — tables/indexes.
- `src/repo.rs` — identity canonicalisation, `owner_prefix`, `matches_owner`.
- `src/portable/export.rs` + docs/export.md — existing "grouped by scope" Markdown export (layout `records/global/`, `records/repos/<host>/<path>/`).
- `tests/web.rs`, `tests/web_demo.rs`, `tests/common/` (Web client helper) — test pattern.

## Current behavior
1. Web layer
- Router: public `/login` (GET, POST with 16 KiB limit); protected: `/` (redirect to `/records`), `/logout`, `/records`, `/records/{id}`, `/records/{id}/diff|edit|confirm|restore|corrections`, `/records/{id}/jobs/{job}/retry`, `/consolidation...` — src/web/mod.rs:144-190. Whole router wrapped by `security_headers` — mod.rs:189.
- Auth: `require_session` reads the `ck_session` cookie, hashes it, checks `store.web_session_valid`; GET without session redirects to `/login`; non-GET adds Origin check and CSRF form field; sessions last 12 h — src/web/auth.rs:114-164, mod.rs:17-19. A new GET route placed in the `protected` router inherits this.
- Rendering: maud 0.27 (Cargo.toml), `html!` macros returning `Markup`; `document()` wraps with `<style>{STYLE}</style>` inline, no JS — view.rs:143-165. Top bar has only Records and Consolidation (`Section` enum, view.rs:107-139); a new nav entry needs a new `Section` variant and `crumbs` arm.
- CSS: one inline hand-written const `STYLE`, light theme, 13px system font, panels/tables/`dl.kv`; `table.list`, `td.pre {white-space: pre-wrap}`, `.status-*` badges; two `@media` rules — view.rs:13-92. Adding Markdown styles (h1-h6, pre, code, blockquote, table) fits only within the 8192-byte cap (view.rs:1141) or requires raising that test.
- CSP: `default-src 'none'; style-src 'unsafe-inline'; img-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'` — mod.rs:22. Inline style allowed; script NOT allowed (no `script-src`, falls to `default-src 'none'`); no JS anywhere. Also X-Frame-Options DENY, nosniff, Referrer-Policy same-origin, Cache-Control no-store — mod.rs:117-135. Consequence: no client-side Markdown, no collapse JS; only CSS and `<details>` / `:target` anchors.
- Pagination: fixed 50 per page, fetch 51 to compute `has_next`, `page` query param ≥1, Previous/Next links only (no totals) — records.rs:42-47,143-170; view.rs:376-384. `page_offset` rejects overflow (400) — tests/web.rs:1237.
- List filters: `scope`, `kind`, `status` (via `BrowseFilter`), plus `q`, `all_repos`, `history` for search — records.rs:13-23. Default hides `archived` unless status=archived chosen — store/web.rs:104-111. Filters are exact-match (`scope = ?1`), no prefix/owner grouping.
- Repository dropdown: `<select name="scope">` filled from `Facets.scopes`, i.e. `SELECT scope, COUNT(*) FROM records GROUP BY scope ORDER BY scope` (counts include archived); kinds likewise — store/web.rs:132-148, view.rs:318-345. Status options come from `Status::ALL`. 54 scopes -> one flat select; Facets cost = two full-table GROUP BYs per list request (no `kind` index; only `records_scope` and `records_title_norm` — schema.rs:27-28).
2. Record detail
- URL: `/records/{id}` (10-char id, validated by `ids::is_valid_id`, ids.rs:20), `?version=N` for old versions, `?notice=` flash, `/records/{id}/diff?from=&to=` — records.rs:179-250.
- Body: shown through `correction_form` (current version) or `lines_table` (old versions/conflict sides): a table of rows split on `\n` (`correct::body_lines`, correct/mod.rs:101), column 1 checkbox (name `line`, value = 1-based line number), column 2 number, column 3 `td.pre` plain text (escaped by maud, pre-wrap) — view.rs:551-594, 449-467. "Mark inaccurate" submits `line` checkboxes + `title` + `note` + base_version/base_fingerprint to POST `/records/{id}/corrections`. There is NO Markdown rendering today; bodies display as plain text.
- Sources: aside panel `#sources`, `source_body` handles Client/Owner/Session(with quotes)/RepoCheck — view.rs:402-447, 735-747. Links: `#links-out` and `#links-in` lists "(type) id title status", each linking to `/records/{id}` — view.rs:495-505, 749-771. Conflict: when status is `conflict`, `#conflict` panel shows each `conflict_with` side with title, scope, `lines_table(body)`, sources — view.rs:645-668; sides built in store/records.rs:540-575 from `conflicts_with` links in both directions (`model::CONFLICTS_WITH`).
3. Store / cost
- Body lives only in `record_versions.body` (PK `(record_id, version)`); `records` holds the head row (kind, title, scope, status, validity, version, timestamps) with NO body — schema.rs:7-45. Body of the head = join `records r JOIN record_versions v ON v.record_id=r.id AND v.version=r.version`. FTS table `records_fts(title, aliases, body)` also holds the body.
- Existing listing API returns no bodies: `browse_records(&filter, limit, offset) -> Vec<BrowseRow>` (id, version, kind, title, scope, status, validity, updated_at), ordered `updated_at DESC, id` — store/web.rs:92-143. Bodies come only from `get_record`/`load_record` (two queries per record: head_row + version_row — records.rs:149-163) or `view_of` (extra query per link). No bulk "records with bodies" query exists; the export iterates the store (src/portable/export.rs) but was not inspected for its query shape (Unknown).
- Counts: `counts()` per status only (records.rs:646); per-scope/kind counts only through `browse_facets` (all statuses; non-archived counts are not available). A scope x kind x non-archived count needs a new query.
- Limits: body capped at 1500 chars by the extraction prompt (prompt.rs:30; owner edits/clients may exceed - validation limit Unknown, not checked). 1k records x <=1.5 KB ~ 1.5 MB HTML, 6.1k global ~ 9 MB; this is a size estimate, not measured. Store is one `rusqlite` connection behind a `Mutex`, every handler runs via `run_store`'s `spawn_blocking` holding the lock — server/mod.rs:135-156; a big read blocks all other store calls (incl. API) while it runs. `read_snapshot()` exists for consistent multi-query reads (records.rs handlers use it). Only per-request limits found: list 50 rows; API session list limit 1..=500 (routes.rs:153), search limit 1..=50 (routes.rs:214); form body 1 MiB, login 16 KiB (mod.rs:20-21). No limit on a new GET.
4. Markdown
- No Markdown parser in Cargo.toml or Cargo.lock (greps for pulldown/comrak/markdown found nothing). Direct deps include maud, similar, serde_urlencoded, regex, unicode-segmentation (Cargo.toml:8-33). "Markdown" appears only as the export format (docs/export.md:3, README.md:274,315).
- Extraction prompt: model must answer JSON ("plain json, no Markdown") — prompt.rs:17,53, correct/mod.rs:23; the instruction applies to the answer envelope. Body: "the fact itself in at most 1500 characters, understandable without the transcript" — prompt.rs:30. No instruction to use or avoid Markdown inside the body string, so bodies are model-chosen free text that may contain backticks/lists. The example body is a plain sentence (prompt.rs:17). Test fixtures: demo `RICH_V1` is an indented numbered list with blank lines and double spaces (tests/web_demo.rs:50-56) — plain text, not a Markdown sample. Real body shapes: Unknown (owner's DB not read).
5. Scope
- Repo identity: canonical `host/path`, lowercase for github.com/gitlab.com/bitbucket.org, `.git` stripped, no scheme/whitespace, <=300 chars — repo.rs:6-50; demo uses `github.com/acme/api`. Scope is either `global` or such an identity (tests use "global", "github.com/a/b").
- Owner/org grouping: only `owner_prefix` (`host/owner/*` patterns) and `matches_owner(identity, prefix)` used for collect `exclude` rules — repo.rs:52-73. No owner/project grouping exists in store or web; owner is derivable by splitting the scope string.
- `global` vs repos: since PR #15 each finding's scope is its model-chosen `repo` (an offered repo or `global`), else default to session repo/single offered/`global` — .works/record-repo-scope/brief.md:36 (R7), R9 "web and export keep per-record scope behavior" (:38). Search with a repo returns that repo plus global unless `all_repos` (records.rs:60-62 passes `all_repos || scope.is_none()`; exact rule of the search API not re-read).
6. Links
- `links(from_id, link_type, to_id)` table with index on `to_id` — schema.rs:36-43. Link types are free words (prompt.rs:32 "one word such as depends_on"); the special type is `conflicts_with` (`model::CONFLICTS_WITH`). Detail page lists Out and In separately via `related()` (records.rs:584-645) and renders conflict sides inline as above. List view shows no links.
7. Tests
- see Tests section; XSS: maud escapes `(expr)` text and attributes automatically; the only `PreEscaped` is `STYLE` (view.rs:151). Test `user_text_is_escaped_everywhere` seeds `<script>alert(1)</script>` through title/body/sources/links/etc. and asserts `&lt;script&gt;` present, `<script` absent — tests/web.rs:1586-1686; unit check view.rs:1257 (`&lt;b&gt;&amp;&quot;`); helper `escaped()` tests/web.rs:260. Any Markdown renderer must not emit raw HTML from the body (disable raw HTML) and must be added to these tests; any `PreEscaped` of rendered Markdown would be the first body-derived raw HTML in the codebase. Links produced by Markdown could violate `href="http` ban in tests/web.rs:540-547.
8. Docs
- README "Web view" section (README.md:54-70) lists the view's scope: browse and search, sources/links both ways, compare versions, edit/confirm/restore, mark lines. docs/handoff.md:25 and brief.md:54 state the non-goal. Docs would need a README update for a new browse view.

## Pattern
- `src/web/records.rs:list` + `view::list_page` + `store/web.rs:browse_records` — handler parses query, validates, calls `run_store`, renders maud; mirror for a new read-only GET route (`/docs` or similar) added to the `protected` router in mod.rs:144-170 — records.rs:42-170.
- `store/web.rs:BrowseFilter`/`browse_facet` — filter struct and facet SQL to mirror for scope/kind counts — store/web.rs:11-16,132-148.
- `tests/web.rs` helpers `seed(...)`, `Web::new(server.url())`, `web.login(OWNER_PASSWORD)`, `assert_security_headers` — tests/web.rs:17-40,229-241,1201-1235.
- `src/portable/export.rs` (grouping by scope: global vs `repos/<host>/<path>`) — existing precedent for grouping layout, docs/export.md:11-18.

## Tests
- Framework: Rust built-in `#[test]` / `#[tokio::test]`; integration tests spawn `TestServer` (tests/common). Unit tests inline in src/web/*.rs.
- Command: Unknown (no CI file, Makefile or repo doc with a test command was found; `cargo test` is the Rust default but not shown by any script). Demo seeding: `seed_web_demo` is `#[ignore]` and needs `CK_WEB_DEMO_DIR` (absolute, missing or empty) — tests/web_demo.rs:618-632.
- Closest test: `tests/web.rs` — `records_list_filters_by_repo_kind_and_status` (:1201), `every_page_is_self_contained` (:506), `user_text_is_escaped_everywhere` (:1586), `list_shows_how_many_rows_and_which_page` (:835).
- Demo seed: `seed_demo` creates 50 list rows over `SCOPES = global, github.com/acme/api, github.com/acme/web-frontend-monorepo` and `KINDS = fact, decision, convention, howto`, plus rich record, conflict pair, links, a failed correction job, a consolidation run — tests/web_demo.rs:18-45,100-130,160+. It writes `serve.sh` and prints URLs; a new page should add its URL to `Demo.urls` (struct :36-46). Seeded bodies are 1-2 plain lines, so Markdown rendering and a many-records page need new seed data.

## Contracts
- CSP string (no script, inline style only) — src/web/mod.rs:22.
- Route table and session middleware — src/web/mod.rs:144-190, src/web/auth.rs:124.
- `BrowseRow` / `Facets` / `BrowseFilter` — src/store/web.rs:11-35.
- Record id format 10 chars from a restricted alphabet — src/ids.rs:20; `Status::ALL` and `Status::parse` (model.rs); scope format via `repo::canonical_identity`.
- Page/query semantics of `/records` (page size 50, `scope`/`kind`/`status`/`page`) — records.rs:13-23,143-170; links `/records?scope=..&kind=..&status=..&page=..` built by `list_url` (view.rs:231-248).

## Must not change
- No script, no external resource, single inline `<style>`, STYLE <8 KiB — tests/web.rs:506-568, view.rs:1141.
- Security headers on every page — `assert_security_headers`, tests/web.rs:229.
- All routes require a session and change nothing when unauthenticated — tests/web.rs:267 (`every_web_route_requires_a_session_and_changes_nothing`; `protected_routes` list at :134 would need the new route added).
- Body whitespace survives in record/conflict/diff views and line numbering for mark-inaccurate stays tied to raw `\n`-split lines — tests/web.rs:948 (`body_whitespace_survives_...`), :883; Markdown rendering must not replace the line table on the record page (corrections bind line numbers + fingerprint to the stored body: tests/web.rs:1031).
- Escaping of hostile text everywhere — tests/web.rs:1586.
- `/records` list behaviour (default hides archived, 50/page, exact filters) — tests/web.rs:771-880, 1201-1255.
- Detail page link/source markup ids (`#sources`, `#links-out`, `#links-in`, `#conflict`) — tests/web.rs:1437.

## Open decisions
- Scope grouping granularity: flat 54 scopes, or group by host/owner (derive from the identity string; repo.rs has no helper that returns the owner of an identity); where `global` sits.
- Whether to add a Markdown parser dependency (none present; `pulldown-cmark`-style crate) or render bodies without Markdown; raw HTML in bodies must be disabled; link/URL policy under the `href="http` test ban.
- How many records per page/section for a grouped view (no existing bulk-with-bodies query; the store Mutex serialises a large read), and whether to paginate per group or per kind, and whether "kind" long tail (~50 kinds) collapses into "other".
- Whether archived/outdated records appear (browse default excludes archived only) and whether non-archived counts should be shown (facets today count all statuses).
- Whether "dashboard beyond browse-and-correct" non-goal admits this view (it is read-only browse; the brief does not say) and whether docs/README should be updated.
- Test command: no verified command in repo.
