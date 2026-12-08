# Owner follow-ups — check

Status: findings-remain
Diff: main...7ace6c38d69ebe3f85c16598f432244a4bef8174
Contract: brief.md 880b27ffece212d93c4515a96eca98753a11993c, plan.md 6fefc753183d69160beca1474d89c18967b1f2e4
Suite: `cd <worktree> && timeout 50m systemd-run --user --scope ... unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → fmt and clippy clean; 32 `test result` lines, 1133 passed, 0 failed, 4 ignored (exit 0; log /home/risan/.cache/claude-tmp/claude-1000/s/825253802737/scratchpad/check-followups/suite.log)
Run: `ck eval` and the worker/server paths are exercised end to end by tests/eval_cli.rs and tests/worker.rs inside the suite; no separate manual run (the real model was not run, by instruction)
Verify: 1 round, Claude Sonnet 5.5 + Codex sol (high, file-list mode; output /home/risan/.cache/claude-tmp/claude-1000/s/825253802737/scratchpad/check-followups/r1-out.md) — "withhold sign-off until the HOLD question is factually corrected and its remeasurement documented."

## Fixed
- none

## Pushed back
- Codex Major, S7/R3: HOLD question "di mana tombol rilis disimpan" (eval/questions-v2.toml:774, expects r000000012 "Feature flags live in LaunchDarkly") asks about a "release button" — contested, partly conceded: "tombol rilis" is a loose calque of "release toggle" (a feature flag) and a native reader may take it as a button, so the meaning is imprecise, but it is not an unambiguous factual error (the record's body says "runtime feature toggles"). Not changed: the set is frozen and was run on the real model, this question is one of its recorded misses, and a rewrite after seeing a miss needs a remeasurement the check may not run (no real model). Escalated below instead of fixed.

## Open
- Minor (owner decision) — the Indonesian HOLD question "di mana tombol rilis disimpan" is loosely worded (see above). If the owner wants it corrected (e.g. "di mana sakelar fitur dikelola"), it is a recorded factual correction with a remeasurement of v2; one more hit moves paraphrased hit@5 from 32/39 (0.82) to 33/39 (0.846), still under the 0.85 gate, so it cannot flip the gate on its own. Two other new questions are loose but match their record: German "überwacher" (non-standard word for the monitoring system, r000000081) and Spanish "se limpian los recursos estáticos" (purge, r000000077).
- Owner item (AC6, not a defect) — the v2 paraphrased gate missed on the real model (hybrid hit@5 0.82 < 0.85; build-report.md S10), so `ck eval` (v2 default) exits 1 on the real model until search improves; `ck eval --questions v1` still passes. Reported, not tuned.

## Changes after check
- 4c08fdf — the orchestrator accepted the Codex Major: the Indonesian HOLD question is corrected to `di mana sakelar fitur untuk toko daring dikelola` as a recorded factual correction, remeasured on the real model (build-report.md, "Factual correction and remeasurement"). Paraphrased hit@5 is now 33/39 = 0.846, still under the 0.85 gate; reported to the owner.
