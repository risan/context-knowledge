# Search fusion weight — build

Status: complete
Contract: brief.md
Branch: feat/fusion-weight in /home/risan/code/context-knowledge/.claude/worktrees/fusion-weight — base main @ 983d9a7
Builder: orchestrator (quick-change)
Tests: `cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2`, then the ignored real-model test → 1134 passed, 0 failed (including `questions_v2_on_the_real_model`)

## Change
`VECTOR_WEIGHT` 2.0 → 3.0, chosen on TUNE questions only (probe in brief.md, raw log probe-tune.log). The fusion unit test and the real-model test's pinned v1 table follow.

## Real-model result (multilingual-e5-small @ 761b726, SHA-256 checked)
Hybrid hit@5, v2: overall 0.95, paraphrased 0.87 (34/39), TUNE 0.95, HOLD 0.78 (unchanged from PR #10), cross-language 0.75. All four gates pass. v1: overall 0.98, paraphrased 0.97; all four gates pass; no type lower than before.
HOLD did not drive the choice. HOLD stays at 0.78, which is the honest estimate for new paraphrases; the gate now passes because of a TUNE question.

```text
ck eval: fixture v1 (146 records), questions v2 (114), model multilingual-e5-small@761b726/384
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          39       0.21       0.33      0.54      0.87
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 114       0.59       0.67      0.78      0.95
paraphrased tune     21       0.24       0.33      0.43      0.95
paraphrased hold     18       0.17       0.33      0.67      0.78
cross-language       16       0.00       0.06      0.50      0.75
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.95 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.87 >= 0.85: pass
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000053 r000000099 r000000047
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000009 r000000000 r000000010 r000000015 r000000039
  paraphrased "where should someone record a summary of a discussion and when" expected r000000091, got r000000097 r000000073 r000000004 r000000105 r000000038
  paraphrased "wie werden änderungen zusammengeführt und was passiert mit dem zweig" expected r000000013, got r000000115 r000000130
  paraphrased "in welchem abstand sammelt der überwacher messwerte" expected r000000081, got r000000082 r000000127 r000000012 r000000021 r000000028
  paraphrased "woraus erzeugt die pipeline die ankündigung für nutzer" expected r000000099, got nothing
result: pass
```

```text
test eval::tests::questions_v2_on_the_real_model ... ck eval: fixture v1 (146 records), questions v1 (105), model multilingual-e5-small@761b726/384
type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          30       0.33       0.43      0.50      0.97
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 105       0.66       0.72      0.79      0.98
gate: exact IDs and aliases at rank 1 in both modes: pass
gate: hybrid hit@5 overall 0.98 >= 0.85: pass
gate: hybrid hit@5 paraphrased 0.97 >= 0.85: pass
gate: hybrid no worse than keyword-only at hit@5 on every type: pass
hybrid misses:
  relationship "which record does the widgets release checklist depend on" expected r000000032, got r000000040 r000000048 r000000053 r000000099 r000000047
  paraphrased "is the test environment turned off on weekends" expected r000000020, got r000000009 r000000000 r000000010 r000000015 r000000039
result: pass
```
