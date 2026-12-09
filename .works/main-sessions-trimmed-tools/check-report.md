# Main sessions only, shorter tool output — check

Status: fixed
Diff: main...5977ad359ab242ada87391fcd96c3b6ab9105bf2
Contract: brief.md ba61e7b8512a0ca4db006a5f720115160fef3f7e, plan.md 49a7ef960eec251639896bbcf8cabd895d36be82
Suite: `cargo test -j 2 -- --test-threads=2` → 1382 passed; 0 failed; 6 ignored (every `test result: ok`); `cargo clippy --all-targets -j 2 -- -D warnings` → clean; `cargo fmt --check` → clean
Run: temp root (HOME/XDG in a temp dir), `ck serve --db <temp>/ck.db --listen 127.0.0.1:48395` with `[jobs] subagents = false, tool_result_keep = "none"`, one main and two sub-agent sessions seeded → `ck status`: `jobs: 1 pending, 0 running, 0 failed, 0 done` and `skipped sub-agent sessions: 2 jobs`; `--json`: `counts.pending 1`, `skipped_subagent_jobs 2`, `pending` holds only the main job. Config `tool_result_keep = true` → `invalid [jobs] in <path>: tool_result_keep must be 0 or 500 to 20000, or "none" …`; `"all"` → `invalid [jobs] tool_result_keep in <path>: must be 0 or 500 to 20000, or "none"`
Verify: 2 rounds, Claude Opus + Codex sol (high) — "Both prior findings are resolved; no further changes are required for this re-verification."

## Verdict
- Delivered: every plan step S1–S7 and AC1–AC13 is in place. The skipped-job filter runs before `LIMIT 200`. The cap, the `blocked` gate and lease recovery are unchanged for admitted jobs, and failure ends admission. `"none"` renders markers. A left-out piece in progress goes as one marker turn, and the cursor is not rewritten. The default cut falls back to uncut pieces. `JobsStatus.skipped_subagent_jobs` has `#[serde(default)]`.
- Deviations: only the ones `build-report.md` declares (extra test helpers, call padding, compile-error first failures). All are justified.
- Undocumented additions: none. Nothing under `src/collect/`, consolidation or repo checks.
- Own review: no correctness findings. `SKIPPED_SUBAGENT` columns resolve to the outer `jobs`/`j` in all four users. `NULL session_seq` cannot occur for extraction jobs (`jobs_open_extraction`, insert path).

## Fixed
- 5977ad3 — test gaps from Codex r1 (both Minor): `failed_subagent_job_is_skipped_after_retry` now fails its jobs under `off`; `left_out_piece_in_progress_moves_past_the_turn` asserts the stored `next_char` stays 10,000; new `expired_left_out_lease_resumes_the_piece_in_whole_mode` checks that an expired lease resumes at char 10,000 in whole mode. A mutation that resets the cursor at claim fails both cursor tests. Recorded under the plan's `## Changes after build`.
