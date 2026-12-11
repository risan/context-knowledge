# Knowledge docs view

Status: ready
Type: feature
Route: bounded-change — one new read-only web section in one repo, but with design choices (grouping, page shape, Markdown rendering) to plan
Next: draft-plan
Scout: scout-context-knowledge.md

## Request
Owner, 2026-12-11: "let's start a way to browse the knowledge as a nicely formatted web view, maybe group by repo or project as well? I don't want to see and go through 1 record 1 markdown/page." Earlier: "I thought we plan to make it easy to browse the knowledge like rendered markdown ... no way to browse the knowledge base like a nice documentation website?"

## Goal
The owner reads the knowledge of one repository (or the global scope) as a formatted documentation page: many records on one page, grouped, with bodies rendered, instead of a table of titles and one record per page.

## Target
- `src/web/` — the server-rendered owner web view (maud, no JS, one inline style) — scout §Current behavior.
- `src/store/web.rs` — read queries for the web view; no query returns bodies today (bodies live in `record_versions.body`).
- Pattern to follow: `src/web/records.rs` `list` + `view::list_page` + `store::web::browse_records` — a protected read-only GET page.

## Requirements
- R1 — Docs section: a new top-bar section, behind the existing owner login, lists every scope that has shown records with its record count [Q4]. `Global` comes first; repositories are grouped under their owner (`github.com/jbandassociates/x` → `jbandassociates`; a host other than `github.com` is shown with the owner, e.g. `gitlab.com/acme`), owners and repositories in name order.
- R2 — Scope page: one page per scope shows its records grouped by topic (R7) [Q2]. Each record is one line — title, kind badge, status badge — that opens in place to show its formatted body, closed by default [Q1]. Within a topic, records are ordered by kind (decision, gotcha, procedure, fact, preference, then the rest by name), then confirmed first, then most recently updated.
- R3 — Formatted bodies: bodies render basic Markdown — paragraphs and line breaks, inline code, code blocks, bold and italic, lists. Real bodies today: 14,475 current non-archived bodies, average 388 characters, 40% use inline backticks, few lists or fences (counted 2026-12-11 on the owner's DB).
- R4 — Statuses shown: by default the docs pages show confirmed, unverified and conflict records; conflict carries its badge [Q3]. A switch also shows outdated records; another also shows archived. Counts in R1 follow the chosen statuses.
- R5 — Navigation: each record on a docs page links to its existing record page (`/records/{id}`), where editing, confirming and marking lines stay. A scope page has a contents list of its groups that jumps to each group.
- R7 — Automatic topics: within a scope, records are clustered into topics from their existing search vectors, with no provider (LLM) call [Q2]. Each topic has a short label made of its most distinctive title words and shows its record count. Every shown record is in exactly one topic. The number of topics grows with the scope's size; a scope under 30 shown records has one topic and no topic headings. The same records give the same topics and labels on every load. Records without a vector yet go in a last group named "Not yet sorted". With embeddings turned off (`model = "none"`), the page groups by kind instead.
- R8 — Separate reads: the docs pages read the database through their own read-only connection, never the shared store lock that the JSON API, search, the web record pages and the job workers use. A slow docs read (for example the first `global` load with the database file out of the OS page cache, measured at 2.0 s) never delays those callers [Q5].
- R6 — Size and speed: the page for the largest repository scope (about 1,060 shown records) and for `global` (about 6,100) loads without blocking the server's API for long; see AC6.

## Edge cases and failures
- Scope with no shown records → not listed in the docs section; its URL shows a one-line empty state.
- Unknown scope in the URL → the existing not-found error page.
- A body with raw HTML, `<script>`, or a `javascript:` link → shown as text; no tag or script from a body reaches the page.
- A Markdown link in a body → shown as text or as a link that passes the existing page rules (no `href="http` in pages, tests/web.rs:540).
- Very long body or line → wraps; nothing is cut off.

## Must not change
- The records list, search, filters and record page, including the numbered body lines used to mark lines inaccurate — `src/web/view.rs:449` `lines_table`, tests/web.rs.
- Pages stay self-contained: no script, no external resource, one inline `<style>` — tests/web.rs:506-568, :1183.
- Hostile text is escaped everywhere — tests/web.rs:1586 `user_text_is_escaped_everywhere`.
- Login, session and security headers — src/web/mod.rs:22, :144-190, src/web/auth.rs:124.
- The JSON API and `ck` CLI behavior.

## Acceptance criteria
- [ ] AC1 [R1] — Logged in, the top bar shows the docs section; it lists `Global` first, then each owner with its repositories and counts, in name order. Logged out, the docs URLs redirect to login like `/records`.
- [ ] AC2 [R2] — On a seeded store, a scope page shows every shown record of that scope exactly once, each closed by default and opening to its body, ordered by kind, then confirmed before unverified, then newest first.
- [ ] AC9 [R7] — On a seeded store with vectors in two clearly separate subjects, records of each subject land in different topics with labels drawn from their titles; reloading gives identical topics; a record without a vector shows under "Not yet sorted"; a scope under 30 records shows no topic headings; with embeddings off the page groups by kind.
- [ ] AC11 [R8] — While another thread holds the shared store lock, `/docs` and a scope page still answer from the read-only connection; the read-only connection refuses a write; the docs pages show a change committed through the shared store on the next load.
- [ ] AC10 [R7] — On a copy of the owner's DB, the topic labels of `global` and the largest repository are listed in the build report for the owner to judge.
- [ ] AC3 [R3] — A body with inline code, a fenced block, bold, a list and line breaks renders as `<code>`, `<pre>`, `<strong>`, `<ul>/<ol>` and paragraphs.
- [ ] AC4 [R3] — The escaping test seeds `<script>`, raw HTML, and a `javascript:` Markdown link in a body; the docs pages contain none of them as live markup, and every page still passes the self-contained page test.
- [ ] AC5 [R4] — By default only confirmed, unverified and conflict records appear; the switches add outdated, then archived; index counts follow the switch.
- [ ] AC6 [R6, R7] — On a copy of the owner's DB (never the live one), the largest repository page and the `global` page each render in under 1 second of server time (topics included, measured on a repeat load and on the first load after a record change), and the HTML size is reported in the build report.
- [ ] AC7 [R5] — Each record on a docs page links to `/records/{id}`; the contents list jumps to each topic.
- [ ] AC8 [R1–R5, R7] — Screenshots of the docs index and a repository page from the synthetic demo seed (`tests/web_demo.rs`), posted on the PR.

## Out of scope
- Editing, confirming or marking lines on the docs pages (they stay on the record page).
- Static site export or changes to `ck export`.
- Changing how the extraction prompt formats bodies.
- Client-side search on the docs pages (search stays on `/records`).
- Owner-defined projects in config; LLM-written topic names.

## Questions
- Q1 [RESOLVED] — Page shape inside a scope — Decision: one-line titles that open in place to the formatted body, closed by default (owner, 2026-12-11).
- Q2 [RESOLVED] — Grouping inside a scope — Decision: automatic topics first (from the search vectors, labelled with title words, no LLM), kind as a badge and sort key inside a topic (owner, 2026-12-11).
- Q3 [RESOLVED] — Default statuses — Decision: confirmed, unverified and conflict; outdated and archived behind a switch (owner, 2026-12-11).
- Q5 [RESOLVED] — The check found the docs read holds the shared store lock (2.0 s on a cold `global` load) — Decision: give the docs pages their own read-only connection before shipping (owner, 2026-12-11).
- Q4 [RESOLVED] — Project grouping on the index — Decision: automatic, by repository owner; Global first (owner, 2026-12-11).
