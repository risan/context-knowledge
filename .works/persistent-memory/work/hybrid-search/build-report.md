# Hybrid search, evaluation and usage signals — build (Amendment 1: multilingual-e5-small)

Status: complete
Contract: brief.md, plan.md (including Amendment 1)
Branch: feat/hybrid-search in /home/risan/code/context-knowledge/.claude/worktrees/hybrid-search — base main @ 63a829c
Builder: implementer
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 561 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 13.25s

## Steps
- S1 — bb249fd — Preconditions and the WordPiece tokenizer
- S2 — fd625b1 — Embeddings, the static model, test-hash and the vector index
- S3 — 423679f — Embedding configuration and `ck model install`
- S4 — b76b88a — Schema, embedding queue, stored vectors and the engine object
- S5 — 2e59c8f — Engine lifecycle in `ck serve` and embedding status
- S6 — 5301869 — Hybrid search with keyword fallback
- S7 — 87a84e1 — Usage signals
- S8 — 49548dd — Merge candidates from hybrid similarity
- S9 — dd104ec — Eval fixture, questions and `ck eval`
- S10 — 5ed9b03 — Benchmark
- S11 — ea4c84a — Docs and real-model runs (static model; G3 failed)
- S12 — 21c99ad — SentencePiece Unigram tokenizer
- S13 — e9160ef — Embedder hooks, prepared passages, inference outside the store lock, weighted fusion
- S14 — 277b20d — e5 embedder on ONNX Runtime
- S15 — c6c3609 — Install, configuration and engine wiring; the static model removed
- S16 — 3e9c526 — Docs and real-model runs with e5

## Manual runs (S16)

### 1. Install and the real-model reference tests

`ck model install --from <the pinned Xenova repository>` into a temp data dir, no
network:

```
tokenizer.json: installed (16.3 MB, sha256 verified)
model_quantized.onnx: installed (112.8 MB, sha256 verified)
installed multilingual-e5-small in <temp>/data/ck/models/multilingual-e5-small; restart ck serve to load it
```

`CK_TEST_MODEL_DIR=<installed dir> cargo test -j 2 matches_reference -- --ignored --test-threads=1`:

```
test embedding::e5::tests::matches_reference_cosines_on_the_real_model ... ok
test embedding::unigram::tests::matches_reference_ids_on_the_real_vocab ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 562 filtered out; finished in 1.77s
```

The tokenizer reproduces all 33 golden rows of scout §10.9 and the four
reference cosines are within 0.005.

### 2. `ck eval` with e5 (release build) — gate passed

```
ck eval: fixture v1 (146 records), questions v1 (105), model multilingual-e5-small@761b726/384
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          30       0.33       0.43      0.47      0.93
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 105       0.66       0.72      0.78      0.97
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.97 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.93 >= 0.85: pass
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000053 r000000099 r000000047
  paraphrased "should I add React to the UI" expected r000000006, got r000000083 r000000007 r000000026 r000000018 r000000030
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000009 r000000000 r000000010 r000000015 r000000012
result: pass
```

Exit 0. No question and no constant was changed.

### 3. 50k bench, release build, real model

`ck bench prepare --dir <temp> --listen 127.0.0.1:7979` built 50 000 records
plus the 400-turn session in 3m26s (191 MB).

`ck bench run --findings 10` (certifying run; indexed to 50 000 first; the
first server run reached 44 032 vectors before its 90-minute timeout at
shutdown, and the rest resumed from the stored vectors on the next start):

```
searches: 200 (0 errors, 0 without results, 0 keyword fallbacks); p50 170.0 ms, p95 253.8 ms, max 301.8 ms
server memory: 329.3 MB resident, peak 329.3 MB
store: 50000 records; embedding multilingual-e5-small@761b726/384 ready
extraction: 12 steps during the searches (0 worker errors), 12 submits with 120 findings overlapping; job running at the end: yes; failed jobs: 0
target (p95 < 100 ms, peak resident < 300 MB): not met
R8 conditions: met
```

`ck bench run --findings 0` (baseline, same server, immediately after):

```
searches: 200 (9 errors, 0 without results, 0 keyword fallbacks); p50 170.3 ms, p95 355.9 ms, max 30723.9 ms
server memory: 345.6 MB resident, peak 345.6 MB
store: 50000 records; embedding multilingual-e5-small@761b726/384 ready
extraction: 10 steps during the searches (9 worker errors); job running at the end: yes; failed jobs: 0
target (p95 < 100 ms, peak resident < 300 MB): not met
R8 conditions: not met: 9 searches failed: ck: cannot reach ck server at http://127.0.0.1:7979: timeout: global; the extraction worker had 9 errors: Unreachable("cannot reach ck server at http://127.0.0.1:7979: timeout: global"); the extraction worker submitted no findings (--findings 0 is a baseline)
```

The baseline timed out on 9 searches against the still-running server (30 s
client timeout); it is reported as measured. The certifying run has every R8
condition met but misses both numeric targets: p95 253.8 ms (target < 100) and
peak resident 329.3 MB (target < 300).

### 4. Release binary

`ls -l target/release/ck` → 38 202 112 bytes (36.4 MB).
`ldd target/release/ck` lists `libstdc++.so.6`, `libgcc_s.so.1` and `libc.so.6`
beside the system loader.

### 5. Extraction contention with the real model

`#[ignore] prepared_extract_submit_on_the_real_model` (50 findings of about 512
tokens through `run_prepared`, no deadline):

```
preparation of 50 findings: 7024 ms; guarded submit: 100 ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 563 filtered out; finished in 8.44s
```

The guarded (store-locked) part is under 250 ms and takes no `NotPrepared`
round.

### Disk

`du -sh target`: 3.7 GB after S14 (suite wall 2m10s on that run), 5.1 GB after
S15, 5.7 GB after S16. Bench and eval temp data were deleted after recording.

## Deviations
- C12 lists `pub fn load(dir, spec)` in `e5.rs` and prose calls it
  `E5Model::load`; it is a free function `e5::load`, as C12 defines it.
- `search_hybrid_with` shares one private body with `search_hybrid` through an
  `Option<QueryVector>`, so both use exactly one pipeline.
- S16's 50k indexing took longer than the plan's ~64-minute estimate on this
  loaded machine: the first server run reached 44 032 of 50 000 vectors before
  `timeout 5400` ended it (an ONNX Runtime error during that shutdown ended the
  embedding thread, leaving its queue rows). The second start loaded those
  vectors and finished the remaining 5 968, as D8/D9 allow. No setting changed.
- The baseline `--findings 0` run had 9 search timeouts while sharing the
  server with the job's records; the certifying run is the un-polluted one.
- The earlier S11 build report's static-model stop is kept in the history
  (commit ea4c84a); Amendment 1 replaces that model.
- `git hash-object .works/persistent-memory/work/hybrid-search/plan.md` for the
  amended contract: a2ce1bd9ad90dbcf5a5df7c1a41a7b4efb2da88f.

## R8 rerun without strace (orchestrator, 2026-12-08)

The builder's S16 bench ran `ck serve` inside the build sandbox's `strace -f` (ptrace stops the server on its syscalls; strace itself used ~34% of a core), so its R8 numbers (p95 253.8 ms, 329.3 MB) measure the tracer, not `ck`. The orchestrator reran R8 without strace, in the same `unshare -Urpf` sandbox under a 6 GB systemd scope, on a shared machine (load average 5–16).

Certifying run, at 921a0b8 (after the check fixes and the C10 corpus fix adbd270, which adds the fixture's words to the filler vocabulary), with a fresh release build:
- Fresh `ck bench prepare` (50 000 records, 1 session of 400 turns) and `ck model install --from` the pinned files. First indexing of 50 000 records took about 60 minutes.
- `ck bench run --findings 10` → `searches: 200 (0 errors, 0 without results, 0 keyword fallbacks); p50 23.6 ms, p95 45.2 ms, max 498.5 ms` / `server memory: 261.3 MB resident, peak 261.3 MB` / `extraction: 2 steps during the searches (0 worker errors), 2 submits with 20 findings overlapping; job running at the end: yes; failed jobs: 0` / `target (p95 < 100 ms, peak resident < 300 MB): met` / `R8 conditions: met`.
- Baseline `ck bench run --findings 0` → `p50 19.2 ms, p95 24.3 ms, max 30.8 ms`, `266.6 MB resident, peak 266.6 MB`, target met (its conditions line says not met by design: a baseline submits no findings).

Earlier clean runs at 3e9c526 on the old corpus agreed: p95 59.9 ms with 281.9 MB (R8 conditions met), and p95 29.4 ms with 263.6 MB.

R8 is met on this machine. The memory margin is about 34–39 MB under 300 MB; R8 on the owner's host over the LAN remains a manual check (open item).

## Stopped at S16 (superseded by the rerun above)
R6 now passes with e5 (`ck eval` exit 0: paraphrased hit@5 0.93, overall 0.97,
exact IDs and aliases at rank 1). S16 stops on the R8 measurement instead
(D37): the certifying 50k run with `--findings 10` measured p95 253.8 ms against
the 100 ms target and peak resident 329.3 MB against the 300 MB target, while
every R8 condition (records, searches, pinned model, no search error or
fallback, worker steps, overlapping finding submits, job active, no failed job)
was met. The plan says a peak of 300 MB or more, or a p95 of 100 ms or more,
stops S16 and is reported for the owner; no setting or threshold was changed to
pass.

Built and green: S1–S16 are committed; the full suite is green (561 passed,
3 ignored — the real-model tokenizer, cosine and contention tests, all of which
pass when run explicitly); the golden ids and reference cosines pass on the
real model; `ck eval` passes R6; the 50k bench and the 50-finding contention
test ran and are reported above.

The contract must answer what happens to R8 on this machine: the memory budget
in D37 (session ~204 MB + 50k vectors + server base ≈ 258–270 MB estimated)
was exceeded at 329 MB, and the query latency under the D39 finding load is
2.5× the target. The owner may measure the server host over the LAN (the open
item), or decide whether the D39 load is the right reading of R8; the plan does
not change the load or the threshold to pass.

Attempted contract digest: `git hash-object .works/persistent-memory/work/hybrid-search/plan.md`
= a2ce1bd9ad90dbcf5a5df7c1a41a7b4efb2da88f.
