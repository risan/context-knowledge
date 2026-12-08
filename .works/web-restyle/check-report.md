# Dense, easy-to-navigate web pages — check

Status: fixed
Diff: main...b2d0ef7
Contract: brief.md 9532a6ffa4dab4b493b3c7b5477cfd884a8d6e1d, plan.md 17e3ba16112630338505878ceb712873f3d422c5
Suite: `cargo test -j 2 -- --test-threads=2` (under systemd-run, 6 GB cap, unshare) → 1180 passed, 0 failed, 6 ignored (summed over all targets; first run on 296d877: 1179 passed). `cargo clippy -j 2 --all-targets -- -D warnings` and `cargo fmt --check` clean.
Run: `serve.sh` demo copy of the seeded fixture on 127.0.0.1:7981 with the branch binary; curl login (303), `/records` (200, 27,053 bytes, top bar with `aria-current="page"`, toolbar with the two GET forms, `td title` + linked title cells), record page (200; correction, retry, picker and confirm forms separate, indented `td class="pre"` lines intact, Retry link present), diff 200, run report 200. Port 7878 never used. Stopped afterwards.
Verify: 2 rounds, Claude Sonnet (own lens) + Codex sol (high) — "the five round-one follow-ups are resolved; sign-off stands within this re-verification scope."

## Fixed
- c5db94a — new test `each_action_form_owns_its_hidden_fields`: form-scoped hidden fields for the correction, confirm, retry, restore (both fingerprints), edit and both revert forms, plus the diff picker (round 1 Minor).
- e1903c1 — doc comment on `seed_demo` that it needs an offline database (round 1 Nit).
- b2d0ef7 — plan `## Changes after build`: `td[title]` width 40% (STYLE 5,822 bytes; final `/records` fixture page 27,529 bytes, M/N = 1.538 ≤ 1.75); D6 `title` sits on the `td` only; invariant 7 narrowed (a conflict counterpart's id can precede `links-out`) (round 1 Minor and two Nits, plan corrections).

## Pushed back
- none

## Open
- none. Note: `build-report.md` has no `Status: complete` line (the check skill asks for one); the caller stated the build is finished and its content is complete through S8, so the check went ahead.
