use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::{TestServer, TtyRun, ck_bin, ck_command, finish_stdin};

pub struct CollectHome {
    dir: tempfile::TempDir,
}

impl CollectHome {
    pub fn new() -> CollectHome {
        let dir = tempfile::Builder::new()
            .prefix("ck-home-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("cannot create the collection home");
        let home = dir.path();
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).expect("cannot create the stub bin directory");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}/systemctl.log\"\nexit \"$(cat \"{}/systemctl.exit\" 2>/dev/null || echo 0)\"\n",
            home.display(),
            home.display()
        );
        let path = bin.join("systemctl");
        std::fs::write(&path, script).expect("cannot write the systemctl stub");
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();

        CollectHome { dir }
    }

    pub fn home(&self) -> &Path {
        self.dir.path()
    }

    fn path_env(&self) -> String {
        format!(
            "{}:{}",
            self.home().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    pub fn command(&self) -> Command {
        let mut command = ck_command(self.home());
        command
            .current_dir(self.home())
            .env("PATH", self.path_env())
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.home().parent().unwrap_or(Path::new("/")),
            );

        command
    }

    pub fn ck(&self, server: &TestServer, args: &[&str], stdin: Option<&str>) -> Output {
        let mut command = self.command();
        command
            .args(args)
            .env("CK_SERVER", server.url())
            .env("CK_TOKEN", server.token());

        finish_stdin(command, "ck", stdin)
    }

    pub fn ck_tty(&self, env: &[(&str, &str)], script: &str) -> TtyRun {
        self.ck_tty_cols(80, env, script)
    }

    pub fn ck_tty_cols(&self, cols: u16, env: &[(&str, &str)], script: &str) -> TtyRun {
        let mut owned = super::test_env(self.home());
        owned.push(("CK".to_string(), super::ck_bin().to_string()));
        for (key, value) in env {
            owned.push((key.to_string(), value.to_string()));
        }
        let refs: Vec<(&str, &str)> = owned
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();

        super::run_tty_cols("sh", &["-c", script], &refs, self.home(), &[], 20, cols)
    }

    pub fn ck_plain(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Output {
        let mut command = self.command();
        command.args(args);
        for (key, value) in env {
            command.env(key, value);
        }

        finish_stdin(command, "ck", stdin)
    }

    pub fn run_unit(&self, manager_env: &[(&str, &str)]) -> Output {
        let service = self.home().join("config/systemd/user/ck-collect.service");
        let text = std::fs::read_to_string(&service).expect("cannot read the service unit");
        let mut command = Command::new(ck_bin());
        command
            .arg("collect")
            .current_dir("/")
            .env_clear()
            .env("HOME", self.home())
            .env("PATH", self.path_env());
        for (key, value) in manager_env {
            command.env(key, value);
        }
        let mut unsets = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Environment=") {
                let rest = rest.trim_matches('"');
                if let Some((key, value)) = rest.split_once('=') {
                    command.env(key, value);
                }
            }
            if let Some(rest) = line.strip_prefix("UnsetEnvironment=") {
                unsets.extend(rest.split_whitespace().map(str::to_string));
            }
        }
        for name in unsets {
            command.env_remove(name);
        }

        finish_stdin(command, "ck", None)
    }

    pub fn write_config(&self, text: &str) {
        let path = self.home().join("config/ck/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn mark_setup(&self, at: Timestamp) {
        let path = self.home().join(".local/state/ck/collect.db");
        let mut state =
            ck::collect::state::CollectState::open(&path).expect("cannot open the collect state");
        state.record_setup(at).unwrap();
    }

    pub fn systemctl_calls(&self) -> Vec<String> {
        match std::fs::read_to_string(self.home().join("systemctl.log")) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn set_systemctl_exit(&self, code: u8) {
        std::fs::write(self.home().join("systemctl.exit"), code.to_string()).unwrap();
    }

    pub fn work_dir(&self, name: &str) -> PathBuf {
        let path = self.home().join(name);
        std::fs::create_dir_all(&path).unwrap();

        path
    }

    fn git(&self, cwd: &Path, args: &[&str]) {
        // A cleared environment keeps the owner's Git config (signing, hooks) out.
        let mut command = super::base_command(self.home(), "git");
        command.args(args).current_dir(cwd);
        let finished = super::run_with_timeout(&mut command, 20);
        assert!(!finished.timed_out, "git {args:?} timed out");
        assert!(
            finished.output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&finished.output.stderr)
        );
    }

    pub fn repo(&self, name: &str, remote: &str) -> PathBuf {
        let path = super::git_repo(self.home(), name, Some(remote));
        self.git(
            &path,
            &[
                "-c",
                "user.name=ck",
                "-c",
                "user.email=ck@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );

        path
    }

    pub fn worktree(&self, repo: &Path, path: &Path) {
        self.git(repo, &["worktree", "add", "-q", path.to_str().unwrap()]);
    }
}

/// Leaves the state an earlier client version leaves: no touched tables in the
/// client state and no stored session repositories on the server.
pub fn forget_touched(home: &CollectHome, server: &TestServer) {
    let path = home.home().join(".local/state/ck/collect.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE touched_repos; DROP TABLE touched; PRAGMA user_version = 1;")
        .unwrap();
    drop(conn);
    let conn = Connection::open(server.db_path()).unwrap();
    conn.execute("DELETE FROM session_repos", []).unwrap();
}

pub enum FixtureTurn<'a> {
    User(&'a str),
    Assistant(&'a str),
    Thinking,
    ToolCall(&'a str, Value),
    ToolResult(&'a str),
    Injected(&'a str),
}

fn at(start: Timestamp, index: usize) -> Timestamp {
    start + jiff::SignedDuration::from_secs(index as i64)
}

fn encoded(cwd: &str) -> String {
    let mut text = cwd.replace(['/', '.'], "-");
    while text.len() > 200 {
        text.pop();
    }

    text
}

fn write_lines(path: &Path, lines: &[Value]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut text = String::new();
    for line in lines {
        text.push_str(&line.to_string());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

fn append_lines(path: &Path, lines: &[Value]) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
}

fn claude_lines(
    id: &str,
    cwd: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
    sidechain: bool,
) -> Vec<Value> {
    let mut lines = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        let timestamp = at(start, index).to_string();
        let uuid = format!("u{index}");
        let line = match turn {
            FixtureTurn::User(text) => json!({
                "type":"user","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,
                "message":{"role":"user","content":text}
            }),
            FixtureTurn::Assistant(text) => json!({
                "type":"assistant","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,
                "message":{"id":format!("m{index}"),"role":"assistant",
                    "content":[{"type":"text","text":text}]}
            }),
            FixtureTurn::Thinking => json!({
                "type":"assistant","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,
                "message":{"id":format!("m{index}"),"role":"assistant",
                    "content":[{"type":"thinking","thinking":"","signature":"s"}]}
            }),
            FixtureTurn::ToolCall(name, input) => json!({
                "type":"assistant","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,
                "message":{"id":format!("m{index}"),"role":"assistant",
                    "content":[{"type":"tool_use","id":format!("t{index}"),"name":name,"input":input}]}
            }),
            FixtureTurn::ToolResult(text) => json!({
                "type":"user","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,
                "message":{"role":"user",
                    "content":[{"type":"tool_result","tool_use_id":"t0","content":text}]}
            }),
            FixtureTurn::Injected(text) => json!({
                "type":"user","sessionId":id,"cwd":cwd,"timestamp":timestamp,
                "version":"2.1.337","uuid":uuid,"isSidechain":sidechain,"isMeta":true,
                "message":{"role":"user","content":text}
            }),
        };
        lines.push(line);
    }

    lines
}

pub fn claude_session(
    home: &Path,
    cwd: &str,
    id: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) -> PathBuf {
    let path = home
        .join(".claude/projects")
        .join(encoded(cwd))
        .join(format!("{id}.jsonl"));
    let mut lines = vec![
        json!({"type":"permission-mode","permissionMode":"default","sessionId":id}),
        json!({"type":"api-request-route","credential":"fixture-credential-zq9"}),
    ];
    lines.extend(claude_lines(id, cwd, start, turns, false));
    write_lines(&path, &lines);

    path
}

pub fn append_claude(
    path: &Path,
    cwd: &str,
    id: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) {
    append_lines(path, &claude_lines(id, cwd, start, turns, false));
}

pub fn claude_subagent(
    parent_file: &Path,
    agent: &str,
    cwd: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) -> PathBuf {
    let parent_id = parent_file.file_stem().unwrap().to_str().unwrap();
    let path = parent_file
        .parent()
        .unwrap()
        .join(parent_id)
        .join("subagents")
        .join(format!("agent-{agent}.jsonl"));
    write_lines(&path, &claude_lines(parent_id, cwd, start, turns, true));

    path
}

fn codex_lines(_cwd: &str, start: Timestamp, turns: &[FixtureTurn<'_>]) -> Vec<Value> {
    let mut lines = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        let timestamp = at(start, index).to_string();
        let line = match turn {
            FixtureTurn::User(text) => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":text}]}
            }),
            FixtureTurn::Assistant(text) => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"message","role":"assistant",
                    "content":[{"type":"output_text","text":text}]}
            }),
            FixtureTurn::Thinking => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"reasoning","encrypted_content":"","summary":[]}
            }),
            FixtureTurn::ToolCall(name, input) => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"custom_tool_call","name":name,"input":input.to_string()}
            }),
            FixtureTurn::ToolResult(text) => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"custom_tool_call_output","output":text}
            }),
            FixtureTurn::Injected(text) => json!({
                "timestamp":timestamp,"type":"response_item",
                "payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text",
                        "text":format!("<environment_context>{text}</environment_context>")}]}
            }),
        };
        lines.push(line);
    }

    lines
}

pub fn codex_session(
    home: &Path,
    cwd: &str,
    id: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
    parent: Option<&str>,
    repository_url: Option<&str>,
) -> PathBuf {
    let zoned = start.to_zoned_datetime(TimeZone::UTC);
    let directory = format!(
        "{:04}/{:02}/{:02}",
        zoned.year(),
        zoned.month(),
        zoned.day()
    );
    let file_start = start.to_string().replace(':', "-");
    let path = home
        .join(".codex/sessions")
        .join(directory)
        .join(format!("rollout-{file_start}-{id}.jsonl"));
    let mut payload = json!({
        "id": id,
        "cwd": cwd,
        "timestamp": start.to_string(),
        "cli_version": "0.174.0",
        "source": if parent.is_some() {
            json!({"subagent": {"other": "guardian"}})
        } else {
            json!("exec")
        }
    });
    if let Some(parent) = parent {
        payload["parent_thread_id"] = json!(parent);
    }
    if let Some(repository_url) = repository_url {
        payload["git"] = json!({"repository_url": repository_url});
    }
    let mut lines = vec![
        json!({"timestamp": start.to_string(), "type": "session_meta", "payload": payload}),
        json!({
            "timestamp": start.to_string(), "type": "response_item",
            "payload": {"type":"message","role":"user",
                "content":[{"type":"input_text",
                    "text":format!("# AGENTS.md instructions for {cwd}")}]}
        }),
        json!({
            "timestamp": start.to_string(), "type": "response_item",
            "payload": {"type":"message","role":"developer",
                "content":[{"type":"input_text","text":"developer rules"}]}
        }),
    ];
    lines.extend(codex_lines(cwd, start, turns));
    write_lines(&path, &lines);

    path
}

pub fn append_codex(path: &Path, cwd: &str, start: Timestamp, turns: &[FixtureTurn<'_>]) {
    append_lines(path, &codex_lines(cwd, start, turns));
}

fn omp_lines(id: &str, start: Timestamp, turns: &[FixtureTurn<'_>]) -> Vec<Value> {
    let mut lines = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        let timestamp = at(start, index);
        let millis = timestamp.as_millisecond();
        let line = match turn {
            FixtureTurn::User(text) => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"user","timestamp":millis,
                    "content":[{"type":"text","text":text}]}
            }),
            FixtureTurn::Assistant(text) => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"assistant","timestamp":millis,
                    "content":[{"type":"text","text":text}]}
            }),
            FixtureTurn::Thinking => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"assistant","timestamp":millis,
                    "content":[{"type":"thinking","thinking":""}]}
            }),
            FixtureTurn::ToolCall(name, input) => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"assistant","timestamp":millis,
                    "content":[{"type":"toolCall","id":format!("t{index}"),"name":name,"arguments":input}]}
            }),
            FixtureTurn::ToolResult(text) => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"toolResult","timestamp":millis,
                    "content":[{"type":"text","text":text},{"type":"image","source":{}}]}
            }),
            FixtureTurn::Injected(text) => json!({
                "type":"message","id":format!("m{index}"),"timestamp":timestamp.to_string(),
                "message":{"role":"user","attribution":"agent","timestamp":millis,
                    "content":[{"type":"text","text":text}]}
            }),
        };
        lines.push(line);
    }
    let _ = id;

    lines
}

pub fn omp_session(
    home: &Path,
    cwd: &str,
    id: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) -> PathBuf {
    let file_start = start.to_string().replace(':', "-");
    let path = home
        .join(".omp/agent/sessions")
        .join(encoded(cwd))
        .join(format!("{file_start}_{id}.jsonl"));
    let mut lines = vec![
        json!({"type":"title","v":1,"title":"fixture","source":"cli","updatedAt":start.to_string()}),
        json!({"type":"session","version":3,"id":id,"cwd":cwd,"timestamp":start.to_string()}),
    ];
    lines.extend(omp_lines(id, start, turns));
    write_lines(&path, &lines);

    path
}

pub fn append_omp(path: &Path, id: &str, start: Timestamp, turns: &[FixtureTurn<'_>]) {
    append_lines(path, &omp_lines(id, start, turns));
}

pub fn omp_child(
    root_file: &Path,
    name: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) -> PathBuf {
    let directory = root_file.with_extension("");
    let id = format!("child-{name}");
    let path = directory.join(format!("{name}.jsonl"));
    let mut lines = vec![json!({
        "type":"session","version":3,"id":id,"cwd":"/work/widgets",
        "timestamp":start.to_string()
    })];
    lines.extend(omp_lines(&id, start, turns));
    write_lines(&path, &lines);
    write_lines(
        &directory.join("changes.jsonl"),
        &[json!({"type":"change"}), json!({"type":"change"})],
    );

    path
}

pub fn opencode_db(home: &Path) -> Connection {
    let path = home.join("data/opencode/opencode.db");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(OPENCODE_DDL).unwrap();

    conn
}

const OPENCODE_DDL: &str = r#"
CREATE TABLE session_v2 (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    directory TEXT NOT NULL,
    title TEXT,
    version TEXT NOT NULL,
    time_created INTEGER NOT NULL,
    time_updated INTEGER NOT NULL
);
CREATE TABLE session_message (
    `id` text PRIMARY KEY,
    `session_id` text NOT NULL,
    `type` text NOT NULL,
    `seq` integer NOT NULL,
    `time_created` integer NOT NULL,
    `time_updated` integer NOT NULL,
    `data` text NOT NULL
);
CREATE TABLE session_part (
    `message_id` text NOT NULL,
    `session_id` text NOT NULL,
    `ordinal` integer NOT NULL,
    `type` text NOT NULL,
    `call_id` text,
    `time_created` integer NOT NULL,
    `time_updated` integer NOT NULL,
    `data` text NOT NULL,
    PRIMARY KEY(`message_id`, `ordinal`)
);
"#;

pub fn opencode_session(
    conn: &Connection,
    id: &str,
    parent: Option<&str>,
    cwd: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) {
    conn.execute(
        "INSERT INTO session_v2
         (id, project_id, parent_id, directory, title, version, time_created, time_updated)
         VALUES (?1, 'fixture', ?2, ?3, 'fixture', '2.4.5', ?4, ?4)",
        params![id, parent, cwd, start.as_millisecond()],
    )
    .unwrap();
    let mut seq = 0;
    let mut index = 0;
    while index < turns.len() {
        match &turns[index] {
            FixtureTurn::User(text) => {
                insert_message(
                    conn,
                    &format!("{id}-m{seq}"),
                    id,
                    "user",
                    seq,
                    at(start, index),
                    json!({"text":text,"time":{"created":at(start, index).as_millisecond()}}),
                );
                seq += 1;
                index += 1;
            }
            FixtureTurn::Injected(text) => {
                insert_message(
                    conn,
                    &format!("{id}-m{seq}"),
                    id,
                    "synthetic",
                    seq,
                    at(start, index),
                    json!({"text":text}),
                );
                seq += 1;
                index += 1;
            }
            _ => {
                let message_id = format!("{id}-m{seq}");
                let created = at(start, index);
                let mut parts = Vec::new();
                while index < turns.len() {
                    match &turns[index] {
                        FixtureTurn::User(_) | FixtureTurn::Injected(_) => break,
                        FixtureTurn::Assistant(text) => {
                            parts.push(("text".to_string(), json!({"type":"text","text":text})));
                        }
                        FixtureTurn::Thinking => {
                            parts.push((
                                "reasoning".to_string(),
                                json!({"type":"reasoning","text":"r"}),
                            ));
                        }
                        FixtureTurn::ToolCall(name, input) => {
                            let mut content = None;
                            if let Some(FixtureTurn::ToolResult(text)) = turns.get(index + 1) {
                                content = Some(json!([{"type":"text","text":text}]));
                                index += 1;
                            }
                            parts.push((
                                "tool".to_string(),
                                json!({
                                    "type":"tool","name":name,
                                    "state":{"status":"completed","input":input,"content":content}
                                }),
                            ));
                        }
                        FixtureTurn::ToolResult(text) => {
                            parts.push((
                                "tool".to_string(),
                                json!({
                                    "type":"tool","name":"tool",
                                    "state":{"status":"completed","content":[{"type":"text","text":text}]}
                                }),
                            ));
                        }
                    }
                    index += 1;
                }
                insert_message(
                    conn,
                    &message_id,
                    id,
                    "assistant",
                    seq,
                    created,
                    json!({"time":{"created":created.as_millisecond(),
                        "completed":created.as_millisecond()}}),
                );
                for (ordinal, (kind, data)) in parts.into_iter().enumerate() {
                    conn.execute(
                        "INSERT INTO session_part
                         (message_id, session_id, ordinal, type, time_created, time_updated, data)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
                        params![
                            message_id,
                            id,
                            ordinal as i64,
                            kind,
                            created.as_millisecond(),
                            data.to_string()
                        ],
                    )
                    .unwrap();
                }
                seq += 1;
            }
        }
    }
}

fn insert_message(
    conn: &Connection,
    message_id: &str,
    session: &str,
    kind: &str,
    seq: i64,
    created: Timestamp,
    data: Value,
) {
    conn.execute(
        "INSERT INTO session_message
         (id, session_id, type, seq, time_created, time_updated, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        params![
            message_id,
            session,
            kind,
            seq,
            created.as_millisecond(),
            data.to_string()
        ],
    )
    .unwrap();
}

pub fn append_opencode(
    conn: &Connection,
    session: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) {
    let seq: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(seq) + 1, 0) FROM session_message WHERE session_id = ?1",
            [session],
            |row| row.get(0),
        )
        .unwrap();
    for (index, turn) in turns.iter().enumerate() {
        let id = format!("{session}-appended-{index}");
        match turn {
            FixtureTurn::User(text) => insert_message(
                conn,
                &id,
                session,
                "user",
                seq + index as i64,
                at(start, index),
                json!({"text":text}),
            ),
            FixtureTurn::Assistant(text) => insert_message(
                conn,
                &id,
                session,
                "assistant",
                seq + index as i64,
                at(start, index),
                json!({"content":[{"type":"text","text":text}],
                    "time":{"created":at(start, index).as_millisecond(),
                        "completed":at(start, index).as_millisecond()}}),
            ),
            _ => {}
        }
    }
}

/// One agy conversation: its row in `conversation_summaries.db` (a sub-agent
/// names its parent) and its `transcript_full.jsonl`.
pub fn agy_conversation(
    home: &Path,
    id: &str,
    parent: Option<&str>,
    cwd: &str,
    start: Timestamp,
    turns: &[FixtureTurn<'_>],
) -> PathBuf {
    let root = home.join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&root).unwrap();
    let conn = Connection::open(root.join("conversation_summaries.db")).unwrap();
    conn.execute_batch(AGY_DDL).unwrap();
    conn.execute(
        "INSERT INTO conversation_summaries
         (conversation_id, last_modified_time, workspace_uris, parent_conversation_id,
          last_user_input_time)
         VALUES (?1, ?2, ?3, ?4, ?2)",
        params![
            id,
            start.to_string(),
            json!([format!("file://{cwd}")]).to_string(),
            parent.unwrap_or_default()
        ],
    )
    .unwrap();

    let path = root.join(format!(
        "brain/{id}/.system_generated/logs/transcript_full.jsonl"
    ));
    let mut lines = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        let created_at = at(start, index).to_string();
        let step = |kind: &str, source: &str, fields: Value| {
            let mut step = json!({
                "step_index": index, "source": source, "type": kind,
                "status": "DONE", "created_at": created_at
            });
            step.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());

            step
        };
        lines.push(match turn {
            FixtureTurn::User(text) => step(
                "USER_INPUT",
                "USER_EXPLICIT",
                json!({"content": format!(
                    "<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: {created_at}.\n</ADDITIONAL_METADATA>"
                )}),
            ),
            FixtureTurn::Assistant(text) => {
                step("PLANNER_RESPONSE", "MODEL", json!({"content": text}))
            }
            FixtureTurn::Thinking => step(
                "PLANNER_RESPONSE",
                "MODEL",
                json!({"thinking": "fixture thinking"}),
            ),
            FixtureTurn::ToolCall(name, input) => step(
                "PLANNER_RESPONSE",
                "MODEL",
                json!({"tool_calls": [{"name": name, "args": input}]}),
            ),
            FixtureTurn::ToolResult(text) => step(
                "GENERIC",
                "MODEL",
                json!({"content": format!(
                    "Created At: {created_at}\nCompleted At: {created_at}\n{text}"
                )}),
            ),
            FixtureTurn::Injected(text) => step(
                "SYSTEM_MESSAGE",
                "SYSTEM",
                json!({"content": text}),
            ),
        });
    }
    write_lines(&path, &lines);

    path
}

const AGY_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS `conversation_summaries` (
    `conversation_id` text,
    `title` text NOT NULL DEFAULT "",
    `preview` text NOT NULL DEFAULT "",
    `step_count` integer NOT NULL DEFAULT 0,
    `last_modified_time` datetime NOT NULL,
    `workspace_uris` text NOT NULL,
    `status` text NOT NULL DEFAULT "",
    `agent_name` text NOT NULL DEFAULT "",
    `parent_conversation_id` text NOT NULL DEFAULT "",
    `nesting_depth` integer NOT NULL DEFAULT 0,
    `last_user_input_time` datetime NOT NULL,
    PRIMARY KEY (`conversation_id`)
);
"#;

pub fn append_raw(path: &Path, line: Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut text = String::new();
    text.push_str(&line.to_string());
    text.push('\n');
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}
