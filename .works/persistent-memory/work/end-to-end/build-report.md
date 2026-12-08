# End-to-end check — build

Status: complete
Contract: .works/persistent-memory/work/end-to-end/brief.md
Branch: feat/end-to-end in /home/risan/code/context-knowledge/.claude/worktrees/end-to-end — base main @ 7bc3d3a
Builder: DeepSeek V4.1 Flash 1017
Tests: `cargo test -j 2 -- --test-threads=2` → `test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s` (last line verbatim; 1094 passed, 0 failed, 3 ignored across every test target; `tests/end_to_end.rs::session_to_restored_export` passed in 11.29 s)

## Steps
- f4f98db — shared `no_network` and `views` moved from `tests/export_import.rs` into `tests/common/portable.rs`
- 1e97d3f — D1-D2: setup, timer/service assertions, scheduled collect, client worker extraction and judge
- 8d00556 — D3: four paraphrased queries reach their own record at rank 1 as `semantic`
- b938d55 — D8/AC2: collection while the server is down exits 2, keeps every checkpoint, then uploads and extracts the appended turns exactly once
- 1d400fb — D4: web correction and `ck flag` each add one version; both stay `unverified`
- c0de867 — D5: scheduled consolidation run archives the scratch record, scheduled export pushes the post-consolidation tree
- e358e3f — D6-D7: clone the pushed origin, import under `unshare --net`, start a fresh server on the restored database and compare every record, version and view

## Deviations
- `views` moved into `tests/common/portable.rs` alongside `no_network` — D7 names `tests/export_import.rs::views` as the comparison to reuse, so the two existing private helpers are shared once instead of duplicated.
- Added `item_handles` to `tests/common/consolidation.rs` — D2 requires consolidation responses to resolve handles from the prompt; `handles` also maps candidates, while a `trivial` proposal may only name the item's own record.

## Checks
- `cargo clippy -j 2 --all-targets -- -D warnings`: clean.
- `cargo fmt --check`: clean.
