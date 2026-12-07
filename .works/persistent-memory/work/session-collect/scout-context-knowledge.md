# Scout: session-collect — harness session formats and base code

Checked 2026-12-07 on the development machine (WSL2 x86_64), read-only. Only
structure (record types, keys, value types, counts) was inspected; no session
content is recorded here.

## Base code
- `main` @ `8fe0d0e` "Core server, store and agent CLI (#1)" holds the whole
  `core-server` child (squash of `feat/core-server` @ `ef5b9d5`; only
  `check-report.md` differs). session-collect branches from `main`, not stacked.
- Suite (core-server check-report): `timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → 188 passed.
- Three store tests assert `user_version == 1` literally:
  `src/store/records.rs` `open_file_applies_migrations_once` (lines 1072, 1077)
  and `concurrent_open_migrates_once` (line 1120).
- `src/cli/output.rs` `status_text_lists_server_and_counts` (line 520) builds a
  `StatusResponse` literal; `tests/cli_read.rs` `documented_json_fields_appear_in_docs`
  (line 699) checks every key of `ck status --json` against `docs/json.md`.
- axum-core 0.5.6 default body limit is 2 MiB (`ext_traits/request.rs:319`);
  `axum::extract::DefaultBodyLimit::max` exists and compiles as a
  `MethodRouter` layer (probe in the scratchpad, 2026-12-07).
- Probed (scratch crate, rustc 1.100.1, edition 2024): `std::fs::File::try_lock`
  returns `Err(TryLockError::WouldBlock)` for a second open of a locked file;
  `std::io::IsTerminal` available; `toml_edit` 0.25.21 `DocumentMut` keeps
  comments and other tables when setting top-level keys; `regex` 1.13.2;
  `rusqlite` 0.43 `OpenFlags::SQLITE_OPEN_READ_ONLY` opens a WAL database.
- Probed (sqlite3 CLI): a `mode=ro` reader of a WAL database reads committed
  rows while another connection holds an open `BEGIN IMMEDIATE` write; the
  writer then commits normally. A read-only open creates `-wal`/`-shm` when
  absent (SQLite ≥ 3.22).
- systemd 255 user instance running (`systemctl --user is-system-running` →
  `running`), Linger=yes. `XDG_*`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR` unset.

## Claude Code (`~/.claude/projects/`)
- Layout: `projects/<encoded-cwd>/<sessionId>.jsonl` (root sessions);
  subagents in `projects/<encoded-cwd>/<sessionId>/subagents/agent-<id>.jsonl`
  (470 files) with a sibling `agent-<id>.meta.json`. Other entries
  (`memory/`, `tool-results/`, `session-memory/`, `*.json`) are not sessions.
  The encoded dir name is lossy (`/` and `.` → `-`); the real cwd is the `cwd`
  field.
- One JSON object per line, key `type`. Conversation lines: `user`,
  `assistant`. Every other type is metadata (`attachment`, `api-request`,
  `api-request-blob`, `api-request-route` (has a `credential` key),
  `permission-mode`, `mode`, `session-owner`, `ai-title`, `last-prompt`,
  `file-history-snapshot`, `tools-used`, `data-flow-records`, …).
- `user`/`assistant` lines carry `sessionId`, `cwd`, `timestamp` (RFC 3339
  string with ms), `version` (CLI version, e.g. major `2`; 149 537 lines
  sampled, all major 2), `uuid`, `parentUuid`, `isSidechain`, `message`.
- `message.role` + `message.content`: content is a string or an array of
  blocks. Assistant blocks: `text {text}`, `thinking {thinking, signature}`
  (thinking text empty in samples), `tool_use {id, name, input}`. User blocks:
  `text {text}`, `image {source}`, `tool_result {tool_use_id, content, is_error?}`
  where `content` is a string or an array of `{type: text, text}`.
- An assistant reply is split over several lines (one content block per
  line, same `message.id`).
- User flags: `isMeta: true` (880 of 21 528 sampled user lines: harness-
  injected text); `isCompactSummary: true` (93: compaction summaries).
- User string content that starts with a tag (sample of 200 files):
  `<task-notification>` 877, `<bash-input>` 89, `<bash-stdout>` 89,
  `<command-name>` 76, `<local-command-stdout>` 72,
  `<artifact-content-authored-by-others>` 46, `<command-message>` 2; plain
  text 1 492.
- Subagent lines: same `sessionId` as the parent file, `isSidechain: true`,
  an `agentId` field; the first `user` line is the parent agent's prompt.

## Codex CLI (`~/.codex/sessions/YYYY/MM/DD/rollout-<time>-<uuid>.jsonl`)
- 878 files; every first line is `type: session_meta` (878/878).
- Line keys: `timestamp` (RFC 3339), `type`, `ordinal`, `payload`
  (+ `metadata` on `response_item`).
- `session_meta.payload`: `id`, `session_id`, `timestamp`, `cwd`,
  `cli_version` (0.164–0.174 seen; major 0), `source` (`exec` 178, `vscode`,
  `cli`, or an object `{"subagent": {...}}` 62), `thread_source`, `git`
  (null, or `{branch, commit_hash, repository_url?}` — `repository_url` in
  16 of 50), `base_instructions` (large), child sessions also
  `parent_thread_id`.
- `response_item.payload.type`: `message {role: user|assistant|developer,
  content: [{type: input_text|output_text, text}]}`, `reasoning
  {encrypted_content, summary}`, `custom_tool_call {call_id, name, input:
  string}`, `custom_tool_call_output {call_id, output: string | [{type:
  input_text, text}]}`, `function_call {name, arguments: string}`,
  `function_call_output {output: string | array}`, `additional_tools`,
  `configuration_update`.
- Other line types: `event_msg`, `token_usage_record`, `turn_context`,
  `world_state`.
- Injected `user` messages (root sessions, 40-file sample): text starting
  `# AGENTS.md instructions for ` (143) and `<environment_context>` (142);
  real user text 150; child sessions start with `>>> ` blocks written by the
  parent.

## Oh My Pi (`~/.omp/agent/sessions/`, omp 19.4.6)
- Agent dir default `~/.omp/agent`, overridable by `PI_CODING_AGENT_DIR`
  (omp help text).
- Layout: `sessions/<encoded-cwd>/<iso-time>_<uuid>.jsonl` (31 root
  sessions); children `sessions/<encoded-cwd>/<iso-time>_<uuid>/<AgentName>.jsonl`
  (46) with their own header and their own `id`; the same directory also
  holds non-session files (`changes.jsonl` whose lines are `type: change`,
  `*.bash-original.log`).
- Session files start `title {v, title, source, updatedAt, pad}` then
  `session {version: 3, id, timestamp, cwd}` (75/75 files have `version` 3).
- `message {id, parentId, timestamp (RFC 3339), message}`;
  `message.role`: `user` (content array of `text`), `assistant` (blocks
  `thinking`, `text`, `toolCall {id, name, arguments}`), `toolResult
  {toolCallId, toolName, content: [text|image], isError}`, plus rare
  `developer`, `custom`, `fileMention`. `message.timestamp` is epoch ms.
- `user` messages carry `attribution`: `user` (261) or `agent` (8 273 —
  parent-agent prompts and injected agent text).
- Other line types: `custom`, `custom_message {attribution: agent, display,
  customType}`, `model_usage`, `model_change`, `thinking_level_change`,
  `title_change`.
- Instruction file: strings in the omp binary show the native provider
  ("Native OMP configuration from ~/.omp and .omp/", `discovery/builtin.ts`)
  loading `join(<agent dir>, "AGENTS.md")` at level `user` → global file
  `~/.omp/agent/AGENTS.md` (does not exist on this machine yet; moderate
  confidence that `<agent dir>` is `~/.omp/agent`). OMP config is
  `~/.omp/agent/config.yml` (must not change).

## OpenCode (`~/.local/share/opencode/opencode.db`, opencode 2.4.5)
- SQLite, `journal_mode` = `wal`. A legacy `session`/`message`/`part` set
  exists (1 session, also present in `session_v2` with the same id); current
  data is in `session_v2`, `session_message`, `session_part`. A `migration`
  table lists applied migrations (70).
- `session_v2`: `id TEXT PK`, `project_id`, `parent_id TEXT NULL`,
  `directory TEXT NOT NULL` (cwd), `title`, `version TEXT NOT NULL`
  (`1.18.23` once, `2.4.5`), `time_created INTEGER NOT NULL` (epoch ms),
  `time_updated`, `time_archived`, … (16 rows, no children yet).
- DDL (verbatim):

```sql
CREATE TABLE IF NOT EXISTS "session_message" (
          `id` text PRIMARY KEY,
          `session_id` text NOT NULL,
          `type` text NOT NULL,
          `seq` integer NOT NULL,
          `time_created` integer NOT NULL,
          `time_updated` integer NOT NULL,
          `data` text NOT NULL,
          CONSTRAINT `fk_session_message_session_id_session_v2_id_fk` FOREIGN KEY (`session_id`) REFERENCES `session_v2`(`id`) ON DELETE CASCADE
        );
CREATE UNIQUE INDEX `session_message_session_seq_idx` ON `session_message` (`session_id`,`seq`);
CREATE TABLE `session_part` (
          `message_id` text NOT NULL,
          `session_id` text NOT NULL,
          `ordinal` integer NOT NULL,
          `type` text NOT NULL,
          `call_id` text,
          `time_created` integer NOT NULL,
          `time_updated` integer NOT NULL,
          `data` text NOT NULL,
          CONSTRAINT `session_part_pk` PRIMARY KEY(`message_id`, `ordinal`),
          CONSTRAINT `fk_session_part_message_id_session_message_id_fk` FOREIGN KEY (`message_id`) REFERENCES `session_message`(`id`) ON DELETE CASCADE,
          CONSTRAINT `fk_session_part_session_id_session_v2_id_fk` FOREIGN KEY (`session_id`) REFERENCES `session_v2`(`id`) ON DELETE CASCADE
        );
```

- `session_message.type`: `user` 30 (`data {text, time, files, agents}`),
  `assistant` 449 (`data {agent, model, content, snapshot, finish, cost,
  tokens, time {created, completed?, firstToken, streamed}, error,
  rawFinish}`), `synthetic` 5, `system` 7, `idle` 23. `time_created` is
  epoch ms.
- Assistant content lives either inline in `data.content` (38 messages,
  array of `{type: text|reasoning|tool, …}`) or in `session_part` rows (407
  messages), never both; 4 assistant messages have neither.
- `session_part.type`: `text {type, text}`, `reasoning {type, text, native,
  time}`, `tool {type, id, name, executed, state {status: completed|error|
  running, input (object), content [{type: text, text}], metadata, error},
  time}`. Order is `ordinal`.

## Instruction files (`ck setup`)
- Claude Code `~/.claude/CLAUDE.md`, Codex `~/.codex/AGENTS.md`, OpenCode
  `~/.config/opencode/AGENTS.md` (all exist on this machine), OMP
  `~/.omp/agent/AGENTS.md` (see above).
