# Hybrid search, evaluation and usage signals — build

Status: stopped
Contract: brief.md, plan.md
Branch: feat/hybrid-search in /home/risan/code/context-knowledge/.claude/worktrees/hybrid-search — base main @ 63a829c
Builder: implementer
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 520 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 11.00s

## Steps
- S1 — bb249fd — Preconditions and the WordPiece tokenizer (deps, normalize/pre_tokenize, golden test)
- S2 — fd625b1 — Embeddings, the static model, test-hash and the vector index
- S3 — 423679f — Embedding configuration and `ck model install`
- S4 — b76b88a — Schema, embedding queue, stored vectors and the engine object
- S5 — 2e59c8f — Engine lifecycle in `ck serve` and embedding status
- S6 — 5301869 — Hybrid search with keyword fallback
- S7 — 87a84e1 — Usage signals
- S8 — 49548dd — Merge candidates from hybrid similarity
- S9 — dd104ec — Eval fixture, questions and `ck eval`
- S10 — 5ed9b03 — Benchmark
- S11 — ea4c84a — Docs and real-model runs

## Manual runs (S11)

### 1. Model install and the real-vocab tokenizer test

`ck model install --from /home/risan/.cache/claude-tmp/.../model-dl/` into a temp
data dir (no network):

```
tokenizer.json: installed (2.4 MB, sha256 verified)
model.safetensors: installed (413.6 MB, sha256 verified)
installed static-similarity-mrl-multilingual-v1 in <temp>/data/ck/models/static-similarity-mrl-multilingual-v1; restart ck serve to load it
```

`CK_TEST_MODEL_DIR=<installed dir> cargo test -j 2 matches_reference_ids_on_the_real_vocab -- --ignored --test-threads=2`:

```
test embedding::wordpiece::tests::matches_reference_ids_on_the_real_vocab ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 520 filtered out; finished in 0.66s
```

The golden table of scout §3 passes on the real 105 879-token vocabulary
(Latin, accents, Cyrillic, Greek, CJK, kana, Arabic, Thai, punctuation,
controls, emoji, CJK compatibility and full-width forms).

### 2. `ck eval` with the real model (the stop)

```
ck eval: fixture v1 (146 records), questions v1 (105), model static-similarity-mrl-multilingual-v1@b68f412/512
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          30       0.33       0.43      0.53      0.73
time_scoped          10       1.00       1.00      1.00      1.00
superseded           10       0.20       0.30      0.80      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 105       0.66       0.72      0.80      0.91
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.91 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.73 >= 0.85: fail
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000051 r000000053 r000000042
  paraphrased "which weekday do we ship the gadget app to prod" expected r000000000, got r000000003 r000000025 r000000096 r000000011 r000000027
  paraphrased "where does the payments backend get its work items" expected r000000002, got r000000057 r000000034 r000000055 r000000066 r000000004
  paraphrased "which cloud credentials do I use for live systems" expected r000000003, got r000000088 r000000004 r000000087 r000000038 r000000030
  paraphrased "can I release something during christmas" expected r000000005, got r000000099 r000000135 r000000098 r000000017 r000000092
  paraphrased "should I add React to the UI" expected r000000006, got r000000104 r000000007 r000000083 r000000022 r000000025
  paraphrased "when do logged-in users get signed out" expected r000000017, got r000000080 r000000104 r000000025 r000000098 r000000105
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000014 r000000012 r000000092 r000000015 r000000009
  paraphrased "pada hari apa rilis ke produksi" expected r000000000, got r000000020 r000000003 r000000027 r000000131 r000000076
result: fail
```

Exit 1. The question set and every ranking constant were left unchanged
(D20: no tuning against the eval).

### 3. `ck bench prepare` + `ck serve` + `ck bench run` (50k, release build)

On this dev machine, loopback, release binary, real model, one extraction job
running through the job API. `prepare` took 3m05s for 50 000 records and the
400-turn session; the database is 199 MB.

```
timing 200 searches
searches: 200 (0 errors, 0 without results, 0 keyword fallbacks); p50 190.3 ms, p95 278.0 ms, max 384.8 ms
server memory: 121.7 MB resident, peak 121.7 MB
store: 50000 records; embedding static-similarity-mrl-multilingual-v1@b68f412/512 ready
extraction: 17 steps during the searches (0 worker errors); job running at the end: yes; failed jobs: 0
target (p95 < 100 ms, peak resident < 300 MB): not met
R8 conditions: met
```

Exit 1 because the p95 target is not met on this machine; memory (121.7 MB) is
under 300 MB and every R8 condition holds. This is a dev-machine proxy, not the
owner's server host over the LAN (Open items).

## Deviations
- S1: `normalize("東京")` is `" 東  京 "` (the reference BertNormalizer pads
  every CJK ideograph on both sides). The test was corrected to the reference;
  the tokenizer code follows the scout.
- S10/S11: `ck bench run` printed its `searches:` line twice (a progress report
  line plus `render`); it now prints once, from `render`. Found while running
  the S11 bench.
- The S11 bench was measured with the release build (`cargo build --release`),
  the plan names no profile; the earlier debug-build numbers are not reported.
- The eval v1 data has 146 records and 105 questions (the plan's minimums are
  exceeded). Before the real model first ran, the 30th paraphrase was reworded
  from an Indonesian Redis-TTL question to an Indonesian backups question; no
  question changed after the first real-model run.
- Where the merged code's names or shapes differed from the plan's citations
  (extraction-worker at the pre-check commit), the merged code was followed
  (e.g. `set_failed`, `fill_job_findings`, `candidates`, `decide`, `reset_record_work`).
  No behavioral gap was found.

## Stopped because
The S11 real-model quality gate fails: `ck eval` reports hybrid hit@5 on
paraphrased questions 0.73 (22/30), below R6's 0.85. G1 (exact IDs and aliases
at rank 1) passes, overall hybrid hit@5 is 0.91 (>= 0.85) and hybrid is no worse
than keyword-only at hit@5 on every type; only G3 fails. The table, the gate
lines and all misses are in the manual run above.

The plan fixes this as a stop (D20, S11): no question and no ranking constant
(`RRF_K`, `VECTOR_MIN_COSINE`, `OR_TERM_MAX_DOCS`, `REPO_BOOST`, candidate
budgets) was changed to pass. The likely cause is visible in the pipeline: with
50 keyword candidates (AND + OR over stop words) and 50 vector candidates, a
vector-only target that is ranked 2 in the vector list is pushed to rank 7 or
lower by RRF, while RRF with a smaller keyword candidate list (the probe's
setup) finds it. The target record for "which weekday do we ship the gadget app
to prod", for example, is vector rank 2 (cosine 0.34) but the hybrid top 5 is
five keyword-only records. The probe's 24/28 = 0.857 does not reproduce on the
146-record fixture with the merged ranking budgets.

Built and green: S1–S11 are committed; the full suite is green (520 passed,
1 ignored — the ignored one is the real-vocab test, which passes when run
explicitly); the golden tokenizer test, `ck model install --from`, the eval and
the 50k bench all ran. The bench's own open item is separate: p95 278 ms on
this dev machine (target < 100 ms), while peak resident is 121.7 MB and every
R8 condition holds.

The contract must answer: whether to accept a lower paraphrased gate, change the
gate, choose another model, or change the ranking candidate budgets — all are
owner decisions per the plan's Open items. It should also settle the R8
measurement on the owner's server host over the LAN.

Attempted contract digest: `git hash-object .works/persistent-memory/work/hybrid-search/plan.md`
= 7f2ce073fbef5769304f9149e9bb30e0c440a159.
