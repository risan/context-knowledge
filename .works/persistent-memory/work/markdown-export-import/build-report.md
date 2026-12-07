# Markdown export and import — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/markdown-export-import in /home/risan/code/context-knowledge/.claude/worktrees/markdown-export-import — base main @ cda7e47
Builder: DeepSeek V4.1 Flash 1017
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 400 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.25s (lib; every test binary green: 610 passed, 0 failed)

## Steps
- S1 — 0539bcc — File format and paths
- S2 — 970d073 — Store snapshot and import transaction
- S3 — 88af982 — `ck export` to a directory
- S4 — 3aa50b9 — `ck import`
- S5 — 19c3143 — `--push` commits and pushes
- S6 — 6bda449 — Docs and release check

## Deviations
- C4 `reset_record_work`: the merged extraction-worker lives in `src/store/jobs.rs`; `Progress` was already `pub`, and only `decide` needed the visibility-only `pub(crate)` edit. `decide` takes `&Connection`, so the import transaction is passed by deref, and the session scope is read from `sessions.repo` (the merged `JobSession` loader is private).
- C2/D6 unknown-key check: toml 1.2.3 has no `Table::try_from(&T)`; the typed header is converted with `toml::Value::try_from(&header)?.as_table()` and compared to the raw table. Same check, mechanical API difference.
- C7 byte check order: `ls-files` entries are visited with `records/` before `history/`, so a filter mismatch names a record file as the S5 tests expect. C7 does not prescribe an order.
- S2 judge fixtures: the extract step is claimed with a large provider budget and the judge step with the cost-sized budget, because one provider maximum sizes both prompts. The merged `claim_step`, `submit_step`, `fail_step` and `job` APIs are used.
- `seed_rich_store` is `#[allow(dead_code)]` in the S3 commit only (its fields are first read in S4).

## S2 table classification (D11)
- Cleared and rebuilt by `--replace` (`RECORD_TABLES`): `links`, `record_aliases`, `records_fts`, `record_versions`, `records`.
- Kept: `devices`, `owner`, `sessions`, `session_turns`, `collect_runs`, `jobs`, `session_summaries`.
- `every_table_is_classified` passes on the merged schema.
