# Core server, store and agent CLI — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/core-server in /home/risan/code/context-knowledge/.claude/worktrees/core-server — base main @ 91ce8037ea976f8e5ef308a5ddfdabb66f4faffc
Builder: DeepSeek (opencode run, deepseek/deepseek-flash#high)
Tests: `cargo test -j 2 -- --test-threads=2` → 180 passed, 0 failed (lib 102, cli_basics 2, cli_edit 10, cli_read 21, cli_write 20, owner 10, server_api 15); `cargo clippy -j 2 --all-targets -- -D warnings` and `cargo fmt --check` clean. Rerun by the orchestrator inside `unshare -Urpf --mount-proc`.

## Steps
- S1 — ebc4990 — Package skeleton, domain model and IDs
- S2 — 55639ed — Repo identity from `git remote -v`, canonicalized to host/path
- S3 — 9764402 — Store schema, versions, links, views and conflict sides
- S4 — 00ef292 — Keyword search with exact groups, tiers and repo boost
- S5 — 14e0489 — Device tokens, hashed, revocable
- S6 — fb62425 — Server, auth and admin commands
- S11 — 846d23d — Owner password, throttled Argon2 gate, owner-gated confirm and restore
- S7 — 5e4694a — Client and read commands: status, search, get, related, docs/json.md
- S8 — 0cfd4da — Write commands: add, link, confirm, restore
- S9 — 1643f49 — `ck edit` with Markdown and TOML front matter
- S10 — e0125ad — README and release check (release binary, smoke run, suite, lint, fmt)

## Deviations
- Tests kill a child's process group with `libc::kill(-pgid, SIGKILL)` (guarded against pid 0 and 1) instead of spawning `kill -KILL -<pid>`. Root cause, proven under strace: procps-ng 4.0.4 parses `kill -KILL -12345` as `kill(-1, SIGKILL)` (it keeps only the first digit), so the earlier harness killed every process of the user whenever a test server's pid began with 1. That caused the four session-wide SIGKILLs during this build.
- `rusqlite` added as a dev-dependency — integration tests open the server's database and hold `BEGIN EXCLUSIVE`; the plan's C2 omits it.
- `Store::open` retries the `journal_mode = WAL` pragma on `SQLITE_BUSY` for the busy timeout — that pragma ignores the busy timeout and returns busy at once, so the S3 `concurrent_open_migrates_once` test failed deterministically on this filesystem.
- `search_json_has_documented_shape` compares the result keys as a set — `serde_json` serializes object keys sorted, so the C6 field order is not observable in the bytes (the shape itself is exact).
