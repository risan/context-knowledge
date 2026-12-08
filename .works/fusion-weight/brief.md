# Search fusion weight for the v2 paraphrase gate

Status: ready
Type: chore
Route: quick-change — one fusion constant chosen on TUNE questions only; the existing eval measures it
Next: build

## Request
After PR #10, the real-model v2 eval missed the paraphrased gate (33/39 = 0.846 < 0.85). Owner, 2026-12-09: "Just go ahead make this happen! I just want it to be done!"

## Goal
`ck eval` (questions v2) passes all four gates on the real model, with the change chosen without looking at HOLD questions.

## Target
`src/store/hybrid.rs` `VECTOR_WEIGHT` (reciprocal rank fusion: keyword 1/(K+rank), vector W/(K+rank), K 20).

## Selection (done before the build, TUNE only)
Probe with temporary env switches, on v2 with every HOLD question removed (96 questions; paraphrased TUNE 21), real multilingual-e5-small @ 761b726:
- vector floor 0.78 / 0.76 / 0.74 / 0.72 / 0.70 at K 20, W 2: identical, paraphrased TUNE 19/21 (0.90). The floor is not the limit on TUNE, so it stays 0.78 (it keeps absent topics empty, hybrid-search §10.7).
- K 20 W 3, K 10 W 2, floor 0.74 K 20 W 3: paraphrased TUNE 20/21 (0.95); every other type unchanged.
- Chosen: K 20, W 3 (one constant, the smallest change).

## Acceptance criteria
- AC1 — Real-model `ck eval` v2: all four gates pass; the build report records overall, paraphrased, TUNE, HOLD and cross-language hit@5, and states that HOLD did not drive the choice.
- AC2 — Real-model v1 still passes all four gates, no type below its PR #10 value; the ignored real-model test pins the new v1 table.
- AC3 — The fusion unit test states the new tie point (vector rank 43 ties a keyword rank 1; rank 42 beats it).
- AC4 — Full suite, fmt and clippy pass.

## Must not change
Questions, fixture, gate thresholds, the vector floor, RRF_K, the model, `ck search --json` shape, web/CLI ranking parity.

## Assumptions
- HOLD questions have been seen in two earlier measurements (PR #10) but were not used for this choice; the HOLD score is reported as the honest estimate for unseen paraphrases.
