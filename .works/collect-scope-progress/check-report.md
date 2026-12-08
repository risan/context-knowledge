# Collect scope by repo owner, and collect progress — check

Status: fixed
Diff: main...e4d34ca601407b8fb686f0de737da03af56d9f01
Contract: brief.md 2d8e9358b703994a7899acbb162ed349b07d9b3e, plan.md 536a8d6b9c4203155492afb0eb7aaa39f7dc79ff
Suite: `timeout 60m systemd-run --user --scope ... unshare -Urpf --mount-proc cargo test -j 2 -- --test-threads=2` → 1166 passed, 0 failed, 4 ignored (32 result lines, exit 0), run twice (before and after the fixes)
Run: the real `ck` binary under a PTY against a local test server (`tests/collect.rs` PTY cases: progress line, redirected streams, dry run, failed upload, zero candidates, include walk, 30 columns) → all pass
Verify: 2 rounds, Claude Sonnet (qa-verifier lens) + Codex sol — "The fixes pass this scoped re-verification." (round 1: "The implementation delivers the planned production behavior; resolve the two Minor test issues before final sign-off.")

## Fixed
- check commit 1 — PTY test scripts quote `"$CK"` as S8 specifies
- check commit 2 — the four discovery tests assert the full count sequence `[1, 2]`
- check commit 3 — both recorded under `## Changes after build` in plan.md

## Pushed back
- none

## Open
- none
