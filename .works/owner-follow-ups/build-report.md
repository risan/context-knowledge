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

## S10 — Real-model v2 measurement (orchestrator)
Run on 2026-12-09 by the orchestrator, after the build, with the pinned
multilingual-e5-small (int8 ONNX, revision 761b726, both SHA-256 values checked)
through `CK_TEST_MODEL_DIR=<dir> cargo test -j 2 --lib questions_v2_on_the_real_model -- --ignored --nocapture --test-threads=1`.
Pre-check: `git log --oneline -1 -- eval/questions-v2.toml` → `1615fbf Add the frozen v2 question set (S7)`;
`git status --porcelain eval/` empty. This is v2's first real-model run.
The test's v1 assertion passed: v1 matches the hybrid-search build-report table.

Hybrid hit@5: overall 0.93, paraphrased 0.82, cross-language 0.69,
paraphrased tune 0.90, paraphrased hold 0.72.

**Gate missed:** hybrid hit@5 paraphrased 0.82 < 0.85. Reported to the owner as
is; no question, constant or threshold was tuned (AC6). The other three gates pass.
`ck eval` now runs v2 by default, so on the real model it exits `1` until search
improves; `ck eval --questions v1` still passes.

```text
ck eval: fixture v1 (146 records), questions v2 (114), model multilingual-e5-small@761b726/384
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          39       0.21       0.33      0.51      0.82
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 114       0.59       0.67      0.77      0.93
paraphrased tune     21       0.24       0.33      0.38      0.90
paraphrased hold     18       0.17       0.33      0.67      0.72
cross-language       16       0.00       0.06      0.50      0.69
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.93 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.82 >= 0.85: fail
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000053 r000000099 r000000047
  paraphrased "should I add React to the UI" expected r000000006, got r000000083 r000000007 r000000026 r000000018 r000000030
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000009 r000000000 r000000010 r000000015 r000000012
  paraphrased "where should someone record a summary of a discussion and when" expected r000000091, got r000000097 r000000073 r000000004 r000000105 r000000078
  paraphrased "di mana tombol rilis disimpan" expected r000000012, got r000000020 r000000007 r000000028 r000000029 r000000010
  paraphrased "wie werden änderungen zusammengeführt und was passiert mit dem zweig" expected r000000013, got r000000115 r000000130
  paraphrased "in welchem abstand sammelt der überwacher messwerte" expected r000000081, got r000000082 r000000127 r000000012 r000000021 r000000028
  paraphrased "woraus erzeugt die pipeline die ankündigung für nutzer" expected r000000099, got nothing
result: fail
```

### Factual correction and remeasurement (2026-12-09)
The check's Codex gate found that the Indonesian HOLD question
`di mana tombol rilis disimpan` asks "where is the release button kept", while
its expected record r000000012 is about storefront feature toggles managed in
LaunchDarkly. That is a factual error in the question, so under the frozen-set
policy it was corrected to `di mana sakelar fitur untuk toko daring dikelola`
("where are the online store's feature switches managed"). The expected record,
split, origin and language are unchanged. The text was written before the
remeasurement. No other question, constant or threshold changed.

Remeasured with the same pinned model (SHA-256 checked) and command; v2
validation tests pass and the v1 assertion still holds.

Hybrid hit@5 after the correction: overall 0.94, paraphrased 0.846 (33/39,
printed 0.85), cross-language 0.75, paraphrased tune 0.90, paraphrased hold 0.78.

**Gate still missed:** paraphrased 33/39 = 0.846 < 0.85 (the render rounds it
to 0.85). Reported to the owner as is.

```text
ck eval: fixture v1 (146 records), questions v2 (114), model multilingual-e5-small@761b726/384
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          39       0.21       0.33      0.51      0.85
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 114       0.59       0.67      0.77      0.94
paraphrased tune     21       0.24       0.33      0.38      0.90
paraphrased hold     18       0.17       0.33      0.67      0.78
cross-language       16       0.00       0.06      0.50      0.75
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.94 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.85 >= 0.85: fail
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000053 r000000099 r000000047
  paraphrased "should I add React to the UI" expected r000000006, got r000000083 r000000007 r000000026 r000000018 r000000030
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000009 r000000000 r000000010 r000000015 r000000012
  paraphrased "where should someone record a summary of a discussion and when" expected r000000091, got r000000097 r000000073 r000000004 r000000105 r000000078
  paraphrased "wie werden änderungen zusammengeführt und was passiert mit dem zweig" expected r000000013, got r000000115 r000000130
  paraphrased "in welchem abstand sammelt der überwacher messwerte" expected r000000081, got r000000082 r000000127 r000000012 r000000021 r000000028
  paraphrased "woraus erzeugt die pipeline die ankündigung für nutzer" expected r000000099, got nothing
result: fail
```
