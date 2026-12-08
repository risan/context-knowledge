# Scout: context-knowledge

Checked 2026-12-07 on the development machine (WSL2 x86_64).

## Repo
- Empty project: only `.works/persistent-memory/` (brief, research) and `.claude/`. No code, no `Cargo.toml`, no tests.
- Commits: `8b06737 Initialize Recall Ledger`, `91ce803 Document Context Knowledge research and scope`.

## Toolchain
- `rustc 1.100.1 (2026-11-25)`, `cargo 1.100.1`; `rustup check` reports stable up to date.

## Harness session storage (inputs for `ck collect`)
| Harness | Version | Where sessions live | Shape |
|---|---|---|---|
| Claude Code | installed at `~/.local/bin/claude` | `~/.claude/projects/<encoded-cwd>/*.jsonl` | JSONL per session; ~2.8k JSON/JSONL files |
| Codex CLI | installed at `~/.local/bin/codex` | `~/.codex/sessions/YYYY/MM/DD/*.jsonl` | JSONL per session; ~960 files |
| Oh My Pi | `omp/19.4.6` | `~/.omp/agent/sessions/<encoded-cwd>/<iso-time>_<uuid>.jsonl` | JSONL per session; also `agent.db`, `history.db` |
| OpenCode | `opencode v2.4.5` | `~/.local/share/opencode/opencode.db` (SQLite, WAL) | Sessions in a SQLite DB, not files |

- Claude Code has many sessions under `~/.cache/workset-visuals/...` job directories: generated runs, not user work. Collection scope needs exclusion rules.
- OpenCode is also the DeepSeek worker harness (`opencode run ... --archived`), so its DB holds worker sessions as well as user sessions.

## Must not change
- Harness configs and instruction files belong to the user; `ck setup` may only add its own marked block — `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`, `~/.config/opencode/AGENTS.md`, `~/.omp/agent/config.yml`.

## Open decisions
- See brief questions.
