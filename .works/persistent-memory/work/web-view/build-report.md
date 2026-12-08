# Web view and line corrections — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/web-view in /home/risan/code/context-knowledge/.claude/worktrees/web-view — base main @ 9006203 (rebased from feat/hybrid-search @ ea4c84a after hybrid-search merged as #5)
Builder: DeepSeek worker
Tests: `cargo test -j 2 -- --test-threads=2` → 884 passed; 0 failed; 0 ignored across every target (last line verbatim: `test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`)

## Steps
- S1 — efdbf5d — Preconditions, dependencies, schema, `correct` action, `owner_edit`
- S2 — c6abd69 — Store reads: web sessions, browse, version list
- S3 — d0e0773 — Pure correction logic: marks, notes, remap, prompt, answer, apply
- S4 — 6b61fa8 — Correction jobs in the queue
- S5 — caafc0e — `ck flag` queues a correction job
- S6 — d972549 — Web login, sessions, CSRF and the records list
- S7 — 68a060a — Record page, history and differences
- S8 — ae9216e — Owner edit, confirm and restore in the web view
- S9 — 51cfe25 — Line corrections in the web view
- S10 — docs, release build and final suite (this commit)

## S4 audit of the merged job store
- `job_tick`'s automatic retry reset (`retry_at`, `progress.rejudges`) is now limited to `job_type = 'extraction'`; a failed correction is retried by its page or `ck jobs retry`, never by the tick.
- `retry_job` resets `progress.rejudges` only for extraction jobs and `progress.recomputes` for correction jobs.
- `jobs_status`'s finding sums already filtered `job_type = 'extraction'` (no change).
- `job()`/`jobs_status()` already list a job without `session_seq` (the session is `Option`, no join to lose the row; no change).
- `submit_step`'s session and extraction-`Progress` reads now happen after the correction branch, so a correction job never touches extraction progress.
- `release_worker_leases` and markdown-export-import's `reset_record_work` reset every running job to pending without reading its progress; a correction resumes from `CorrectionProgress`. No change.

## Deviations
- `src/store/records.rs::parse_time` became `pub(super)` (visibility only) so `src/store/web.rs` parses timestamps the same way. — mechanical, no behavior change.
- `src/web/view.rs::Applied` carries `#[allow(clippy::large_enum_variant)]`; the single variant returns the whole new head to one caller. — clippy gate, no behavior change.
- The S7 record page already renders the corrections section (job note, error, outcome) because S7's `user_text_is_escaped_everywhere` asserts those fields are escaped; S9 adds the correction form, the applied-diff link and the retry form. — the S7 test's requirement.
- `tests/common/web.rs`: `Web` also carries extra headers (`with_header`) and `WebResponse` has `header(name)`; the AC1 test needs `Authorization: Bearer` and the header test needs a case-insensitive lookup. — test harness beyond C10's listed methods.
- A failed correction with `retry_at` set stays failed until a manual retry (the S4 audit's consequence). Its `ck status` line may show `retry at <time>` although only `ck jobs retry` (or the page) re-queues it. — required by the audit of `job_tick`.
- The web search calls `server::routes::search` with `Device { name: "@web" }`, so owner web searches count as retrievals in the usage signals (plan Open items). — D8.
- HTML-escaped URLs: the applied-correction and compare links render as `?from=1&amp;to=2`; the tests assert the escaped form a browser sees. — maud escapes attribute values.
- `cargo clippy -j 2 --all-targets -- -D warnings` reports two cargo *manifest* warnings (`unused dependency maud/similar`) until S6/S7 use them; cargo exits 0. From S6 on there are no warnings. — S1 adds the dependencies before their first use.

## Pending manual check (owner, after the build)
- In a browser over Tailscale: log in, browse, open a record, compare two versions, mark two lines with a note and see the corrected version.

## Release build
- `cargo build --release -j 2` → one `ck` binary, `target/release/ck`, 14 634 104 bytes (about 13.96 MiB).
