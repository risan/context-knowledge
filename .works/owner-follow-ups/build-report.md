# Owner follow-ups — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/owner-follow-ups in /home/risan/code/context-knowledge/.claude/worktrees/owner-follow-ups — base main @ b0c2a63
Builder: DeepSeek Flash high (opencode), sandboxed

## Tests:
`cargo test -j 2 -- --test-threads=2` — every target green: lib 803 passed, 0 failed, 4 ignored (the two real-model tests are among them); every integration target passed, 0 failed; doc-tests 0. `cargo fmt --check` clean and `cargo clippy -j 2 --all-targets -- -D warnings` clean.

## Steps
- S1 — 124915c Submit store errors take the failure path: `fails_the_job`/`fail_on_store_error` wrap both submits; failures roll back, back off and stop at 6; lost lease and passage misses change nothing.
- S2 — f564eb0 The `ck worker` sees the failure end to end: exits 2 with the error, `ck status` shows it, and retry finishes; `--follow` reports it and keeps running.
- S3 — 0c6f8f7 A new run's first claim prepares its first review batch: `run_passages` binds a copy read-only and lists only the next 20-record window; over-budget preparation resumes without re-embedding.
- S4 — 05a12a3 Answer batches defer a query instead of cutting it: the packer keeps a prefix, cuts only a lone query, and the run note says how many candidates were left out.
- S5 — 1b91a36 The web search page says when results are keyword-only: one notice from the response's reason, with `/status` counts while indexing, and none with a ready model.
- S6 — cc07d99 The v2 word rule and validation: `words`/`reused_words` with the four frozen stop lists, per-question split/origin/lang rules and the 12 cross-language / 15 HOLD counts.
- S7 — 1615fbf Add the frozen v2 question set: 75 verbatim v1 non-paraphrases, the 21 v1 paraphrases that pass the word rule, and 18 new HOLD questions (6 en, 4 id, 4 es, 4 de).
- S8 — 3c5f6b7 `ck eval` runs questions v2 by default and v1 on request: report header names the set, three split/cross-language rows, v1 output byte-identical to the S6 baseline.
- S9 — b55516b Document the keyword notice, v2 eval, deferral and submit store failures in README.md and docs/json.md.
- Build report — this commit (with 6b5260a, a clippy-only while-let rewrite of an S4 test loop).

## Deviations
- S1 `submit_store_errors_back_off_then_wait_for_a_manual_retry` reuses `last_extract_lease`'s lease for the first failure instead of claiming again, so the `ck status` line shows `attempts 6` as the plan states; an extra claim from `last_extract_lease` would print 7.
- S7: one of the six new English HOLD questions expects the repo-scoped record `r000000045` (with `repo` set) so that rule is exercised; the other seventeen expect global records, where the rule is conditional.
- 6b5260a is a mechanical follow-up: clippy requires a `while let` loop instead of `loop { let Some(..) else break }` in an S4 test.
- S10 (the real-model v2 measurement) is the orchestrator's step; the builder never ran the real model or `ck eval` with v2. AC6's numbers are not in this report. v2 was committed in S7 (1615fbf) before any real-model run.
