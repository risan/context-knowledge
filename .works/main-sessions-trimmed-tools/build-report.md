# Main sessions only, shorter tool output — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/main-sessions-trimmed-tools in /home/risan/code/context-knowledge/.claude/worktrees/main-sessions-trimmed-tools — base main @ 2b0f451
Builder: implementer (Claude Opus)
Tests: `cargo test -j 2 -- --test-threads=2` → 32 binaries: 1381 passed; 0 failed; 6 ignored (every `test result: ok`); `cargo clippy --all-targets -j 2 -- -D warnings` → clean; `cargo fmt --check` → clean

## Steps
- S1 — 9b6bd85 — `[jobs] subagents` (bool, default off) and the 2,000-char default cut; AC13 fallback test
- S2 — ae05866 — `ToolResults { Whole, Cut, LeftOut }`; `tool_result_keep = "none"` turns each tool result into a `[ck: N chars of tool output left out]` marker, with `EXTRACT_OMIT_RULES` in the system text
- S3 — d569529 — a left-out result whose piece was in progress goes as one whole marker turn; the stored cursor is not rewritten at claim
- S4 — 58c074d — `SKIPPED_SUBAGENT` filters the claim window before its `LIMIT 200`; cap, gate and lease recovery unchanged for admitted jobs
- S5 — f947b18 — `JobsStatus.skipped_subagent_jobs` (`#[serde(default)]`), skipped jobs out of `counts.pending`, `pending` and `waiting_for_earlier`; sub-agent sessions out of `waiting_sessions` while off; text line `skipped sub-agent sessions: N jobs`
- S6 — fcfbca9 — `ck serve` tests: setting follows restarts over HTTP, a pre-restart piece lease reports and the next claim omits the rest, the built-in worker never sends a sub-agent turn
- S7 — 9c588af — README `[jobs]` sample, extraction bullets and status sample; docs/json.md `skipped_subagent_jobs`. Check: no diff under `src/collect/`, `src/store/consolidation.rs`, `src/store/repo_checks.rs`

## Deviations
- S1, S2, S5: the new tests referencing the new field, type or status field first failed as compile errors (missing `subagents`, `ToolResults`, `skipped_subagent_jobs`), not as runtime assertions; the behavior tests in S1 (2,000 default, trim rules), S3 and S4 failed on their assertions before the change.
- S4 test helpers: besides `seed_child_at_time` (D11), added `seed_child` (multi-turn child, used by AC3's two-turn session), `job_of`, `subagents_on` and `empty_answer` in the src/store/jobs.rs tests; tests/jobs_api.rs gained `job_of`, `job_state_of` and `restart_with`.
- S2/S3 tests: the `Write {"content":"…"}` call is padded to exactly 50,000 chars (49,980 `w`), as the plan names a 50,000-char call.
