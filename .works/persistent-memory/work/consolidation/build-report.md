# Consolidation, repo checks and server schedules — build

Status: complete
Contract: .works/persistent-memory/work/consolidation/brief.md, plan.md
Branch: feat/consolidation in /home/risan/code/context-knowledge/.claude/worktrees/consolidation — base main @ dfda2b0 (rebased from feat/web-view @ e28925e after hybrid-search #5 and web-view #6 merged)
Builder: deepseek (implementer)
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 673 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 13.82s

## Steps
- S1 — e6e5a95 — Schema, actions and table classes
- S2 — 1774e97 — Pure consolidation rules, prompts and answer parsing
- S3 — 3ba02a2 — A run in the queue: bind, review, expand, answer, apply
- S4 — 9004182 — Revert
- S5 — e9f96e1 — Repo check jobs on the server
- S6 — 5d735cc — Worker-side gather and the claim API
- S7 — 49bdd70 — API, CLI report and revert, status
- S8 — 6203a63 — Scheduler and scheduled export
- S9 — d5ca283 — Web pages for runs and revert
- S10 — 9bdca76 — Documentation

## Deviations
- `Batch` gained `prompt` and `start_record` fields, and `ConsolidationProgress` gained
  `conflicts`. The plan's type list has neither: a claimed batch must be replayable
  after a lost lease without consuming its records twice, and the conflicts found at
  the recompute limit must survive until the report is written.
- `config::load_check_repos(path)` keeps the planned signature; the test-facing
  `load_check_repos_with_home(path, home)` was added so `~/` expansion is tested
  without racing on the process environment.
- S6 `gather_runs_no_configured_helpers` stubs `gpg.program`, `core.fsmonitor` and
  `core.pager` and checks that none runs; it does not craft a `gpgsig` commit with
  `git hash-object`. The gather still reads the commit through `cat-file commit`.
- S6's integration test queues the run through `Store::start_consolidation`, because
  per the plan's step order the `ck consolidate` command is built in S7.
- S8's scheduler uses a running flag plus a `spawn_blocking` export task, and the
  store's `schedule_started`/`schedule_finished` take `Option<&Every>`. The plan
  names the functions but not their exact signatures.
- `ck consolidate revert` prints each refused change and then exits 2 with one extra
  `ck: some changes could not be reverted` line, because every `Failure` message is
  printed by the CLI entry point.
- `consolidation_report` reads its summary with a direct `WHERE job_id` query rather
  than listing every run, so the report path has no unbounded query.
- The web run page shows "changed since the run" for a change whose head version
  differs from `to_version`; the redirect after a refused revert carries only the
  notice code, so the page checks the head itself instead of trusting request text.

## Stopped because
