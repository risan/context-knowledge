# Faster, cheaper, more accurate session extraction — check

Status: fixed
Diff: main...ece1afbc33dc05a505523a64a7ebaa5dd30348cf
Contract: brief.md 2a1ee9c4063f3bf467ead91fe229111c3f50b794, plan.md 46de7eb52156d04ba6eec3b120c836d9e271dacf
Suite: `cargo test -j 2 -- --test-threads=2` → 32 binaries `test result: ok.`, 1360 passed; 0 failed; 6 ignored (on ece1afb; `cargo clippy --all-targets -j 2 -- -D warnings` and `cargo fmt --check` clean)
Run: throwaway `ck serve --config <synthetic: one fake deepseek provider at a local HTTP 402 stub, workers = 2, embedding none, consolidation off> --db <new temp DB, 2 seeded sessions> --listen 127.0.0.1:18780` (38e98fc) → both built-in slots claimed a job at once, each got 402; `ck status` printed `tokens: 0 input (0 cached), 0 output` and `provider fake paused: out of credit (HTTP 402); next try at 2026-12-09T11:44:32Z`; `ck status --json` carried `tokens`, `paused_providers` [fake, out_of_credit, since, next_try_at] and `waiting_for_earlier: 0`; both jobs `pending` at `extract`, `failures` 0, `admitted`, `job_failure_events` 0. Server and stub stopped.
Verify: 2 rounds, Claude Opus 5.5 + Codex sol (high) — "All three original findings are closed; correct the Minor token-total precision regression before full sign-off."

## Fixed
- b353b49 — HTTP 402 kept `kind = out_of_credit` only when its body read cleanly; a 402 with an unreadable or oversized body became an ordinary failure (R9). Now set from the status on every error path; new test `http_402_with_an_unreadable_body_is_still_out_of_credit` (fails without the fix).
- 4004f67 — a reported count above `i64::MAX` was stored as a SQLite REAL and made `jobs_status` (and `ck status`) fail for good; integer `SUM` could overflow; `TokenUsage::add` could overflow. `add` now saturates at `i64::MAX` and the totals use `TOTAL`; new tests `token_counts_saturate_at_the_largest_sqlite_integer`, `huge_reported_token_counts_keep_the_status_working` (fails without the fix).
- ece1afb — docs/json.md described `answered` as "the provider sent an answer", which a remote worker could read as true for an HTTP 429/500 body and so clear a pause; now matches D7 (a fully read 2xx response).

## Pushed back
- r2 Minor: `TOTAL` sums in floating point, so totals above 2^53 tokens (about 9.0e15) round — every stored count is already capped at `i64::MAX` by design, and totals stay exact up to 9.0e15 tokens, about seven orders of magnitude above the owner's whole backlog (433M chars, roughly 1e8 tokens); an exact saturating sum needs a per-row Rust loop for no reachable gain — not re-argued (no further round).

## Verdict
- Delivered: R1–R13 and AC1–AC17 by the named tests (all present and green); AC18 and AC19 recorded in measure.md (keep 0 digests equal the 7fa71ed baseline; keep 1000: 68 parts and 7.57M chars against 118 and 14.54M; 0 prompts over budget).
- Deferred by the plan, not code: AC20 and AC21 (post-merge), deploy, the rollback probe, and retrying the jobs that failed with 402.
- Deviations: the build report's mechanical test-literal changes and the extra `trim` helpers are justified; Codex agreed.
- Own lens, no defect: concurrency (slots share the store mutex; admission, ordered finalization and the 200-row window are computed inside the claim transaction; lease releases keep `admitted`; `set_failed` drops it), usage counted once (after `check_lease`, in the report's transaction), older `ck worker` bodies parse and stay ordinary failures, and keep 0 renders byte-for-byte (no `shown`, unchanged system text; the S12 digests match).
- Observation (matches R13 and docs/json.md): once a wait ends, the pause line stays, showing a past `next try at`, until a step claimed after the wait gets an answer.
