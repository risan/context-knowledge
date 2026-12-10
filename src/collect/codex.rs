use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::jsonl::JsonlReader;
use super::state::CollectState;
use super::touched;
use super::{
    ContentValue, Discovery, Found, IN_MEMORY_LINE, READ_CHUNK_TURNS, SessionHeader, SourceRecord,
    SourceRef, ToolCall, TurnsRead, content_text, major_version, make_turn, parse_timestamp,
    tool_input_text, tool_text,
};
use crate::api::UnknownFormatSession;
use crate::model::{Author, Harness};

pub const CODEX_KNOWN_MAJOR: i64 = 0;

#[derive(Debug, Deserialize)]
struct CodexLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    payload: Option<CodexPayload>,
}

#[derive(Debug, Deserialize)]
struct CodexPayload {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(rename = "cli_version", default)]
    cli_version: Option<String>,
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    source: Option<Value>,
    #[serde(default)]
    git: Option<CodexGit>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    content: Option<ContentValue>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Value>,
    #[serde(default)]
    input: Option<Value>,
    #[serde(default)]
    output: Option<ContentValue>,
}

/// Only the type and CLI version of a line, read when the whole line does not
/// parse, so a newer `session_meta` stops the read (D8).
#[derive(Debug, Deserialize)]
struct CodexVersion {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    payload: Option<CodexVersionPayload>,
}

#[derive(Debug, Deserialize)]
struct CodexVersionPayload {
    #[serde(default)]
    cli_version: Option<String>,
}

fn newer_version(version: Option<&str>) -> Option<String> {
    let version = version?;
    if major_version(version)? > CODEX_KNOWN_MAJOR {
        return Some(version.to_string());
    }

    None
}

#[derive(Debug, Deserialize)]
struct CodexGit {
    #[serde(default)]
    repository_url: Option<String>,
}

enum CodexHeader {
    Known(SessionHeader),
    Unknown {
        session: String,
        version: Option<String>,
        header: Option<SessionHeader>,
    },
}

fn jsonl_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            jsonl_files(&path, files)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }

    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn is_subagent_source(source: Option<&Value>) -> bool {
    matches!(source, Some(Value::Object(map)) if map.contains_key("subagent"))
}

pub fn discover(
    root: &Path,
    state: &mut CollectState,
    on_session: &mut dyn FnMut(usize),
) -> Discovery {
    let mut discovery = Discovery::new(root.is_dir());
    if !discovery.installed {
        return discovery;
    }

    let mut files = Vec::new();
    if let Err(error) = jsonl_files(root, &mut files) {
        discovery.error = Some(format!("cannot read {}: {error}", root.display()));

        return discovery;
    }
    files.sort();

    for path in files {
        let header = match read_header(&path, state) {
            Ok(header) => header,
            Err(error) => {
                if discovery.error.is_none() {
                    discovery.error = Some(error);
                }

                continue;
            }
        };
        let end = match std::fs::metadata(&path) {
            Ok(metadata) => metadata.len() as i64,
            Err(error) => {
                if discovery.error.is_none() {
                    discovery.error = Some(format!("cannot read {}: {error}", path.display()));
                }

                continue;
            }
        };
        match header {
            CodexHeader::Known(header) => discovery.found.push(Found {
                header,
                source: SourceRef::File(path),
                end,
            }),
            CodexHeader::Unknown {
                session,
                version,
                header,
            } => {
                discovery.unknown.push(UnknownFormatSession {
                    harness: Harness::Codex,
                    session,
                    version,
                });
                if let Some(header) = header {
                    discovery.unknown_headers.push(header);
                }
            }
        }
        on_session(discovery.sessions());
    }

    discovery
}

fn read_header(path: &Path, state: &CollectState) -> Result<CodexHeader, String> {
    if let Some(header) = state.cached_header(path) {
        return Ok(CodexHeader::Known(header));
    }
    let mut reader = JsonlReader::open(path, 0, IN_MEMORY_LINE)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let name = file_name(path);
    let Some(line) = reader
        .next_line()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
    else {
        return Ok(CodexHeader::Unknown {
            session: name,
            version: None,
            header: None,
        });
    };
    let parsed: CodexLine = match reader.parse(&line) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Ok(CodexHeader::Unknown {
                session: name,
                version: None,
                header: None,
            });
        }
    };
    if parsed.kind != "session_meta" {
        return Ok(CodexHeader::Unknown {
            session: name,
            version: None,
            header: None,
        });
    }
    let Some(payload) = parsed.payload else {
        return Ok(CodexHeader::Unknown {
            session: name,
            version: None,
            header: None,
        });
    };
    let (Some(id), Some(cwd), Some(timestamp)) = (payload.id, payload.cwd, payload.timestamp)
    else {
        return Ok(CodexHeader::Unknown {
            session: name,
            version: None,
            header: None,
        });
    };
    let Some(started_at) = parse_timestamp(&timestamp) else {
        return Ok(CodexHeader::Unknown {
            session: name,
            version: None,
            header: None,
        });
    };
    let parent = payload.parent_thread_id;
    let child = parent.is_some() || is_subagent_source(payload.source.as_ref());
    let repo_hint = payload
        .git
        .as_ref()
        .and_then(|git| git.repository_url.as_deref())
        .and_then(crate::repo::normalize_remote);
    let header = SessionHeader {
        harness: Harness::Codex,
        native_id: id.clone(),
        parent,
        cwd,
        started_at,
        version: payload.cli_version.clone(),
        repo_hint,
        child,
    };
    let over_version = header
        .version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major > CODEX_KNOWN_MAJOR);
    if over_version {
        return Ok(CodexHeader::Unknown {
            session: id,
            version: header.version.clone(),
            header: Some(header),
        });
    }
    state.cache_header(path, &header);

    Ok(CodexHeader::Known(header))
}

pub fn read_turns(source: &SourceRef, from: i64, child: bool) -> Result<TurnsRead, String> {
    let SourceRef::File(path) = source else {
        return Err("the codex reader reads files".to_string());
    };
    let start = from.max(0) as u64;
    let mut reader = JsonlReader::open(path, start, IN_MEMORY_LINE)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut read = TurnsRead {
        records: Vec::new(),
        end: from.max(0),
        malformed: 0,
        unknown_version: None,
        more: false,
    };
    let mut chunk_turns = 0;

    while let Some(line) = reader
        .next_line()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
    {
        let line_end = line.end() as i64;
        let line_start = line.start() as i64;
        let parsed: CodexLine = match reader.parse(&line) {
            Ok(parsed) => parsed,
            Err(_) => {
                let newer = reader
                    .parse::<CodexVersion>(&line)
                    .ok()
                    .filter(|envelope| envelope.kind.as_deref() == Some("session_meta"))
                    .and_then(|envelope| envelope.payload)
                    .and_then(|payload| newer_version(payload.cli_version.as_deref()));
                if let Some(version) = newer {
                    read.unknown_version = Some(version);
                    read.end = line_start;

                    break;
                }
                read.malformed += 1;
                read.end = line_end;

                continue;
            }
        };
        if parsed.kind == "session_meta"
            && let Some(version) = newer_version(
                parsed
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.cli_version.as_deref()),
            )
        {
            read.unknown_version = Some(version);
            read.end = line_start;

            break;
        }
        read.end = line_end;
        if parsed.kind != "response_item" {
            continue;
        }
        let at = parsed.timestamp.as_deref().and_then(parse_timestamp);
        let Some(payload) = parsed.payload else {
            read.malformed += 1;

            continue;
        };
        let Some(kind) = payload.kind.as_deref() else {
            read.malformed += 1;

            continue;
        };
        let mut turns = Vec::new();
        let mut calls = Vec::new();
        let is_record = match kind {
            "message" => {
                let Some(role) = payload.role.as_deref() else {
                    read.malformed += 1;

                    continue;
                };
                // Only user and assistant messages are conversation; developer,
                // system and any other role is harness text (D6).
                if matches!(role, "user" | "assistant") {
                    let Some(text) = payload.content.as_ref().and_then(content_text) else {
                        read.malformed += 1;

                        continue;
                    };
                    let injected = text.starts_with("# AGENTS.md instructions")
                        || text.starts_with("<environment_context>")
                        || text.starts_with("<user_instructions>")
                        || text.starts_with("<turn_aborted>");
                    if !(role == "user" && injected) {
                        let author = if role == "assistant" || child {
                            Author::Assistant
                        } else {
                            Author::User
                        };
                        if let Some(turn) = make_turn(author, at, text) {
                            turns.push(turn);
                        }
                    }
                }

                true
            }
            "function_call" => {
                if let Some(text) =
                    function_arguments_text(payload.name.as_deref(), payload.arguments.as_ref())
                    && let Some(turn) = make_turn(Author::Tool, at, text)
                {
                    turns.push(turn);
                }
                if let Some(arguments) = payload.arguments.as_ref() {
                    let candidates = touched::encoded_candidates(arguments);
                    if !candidates.is_empty() {
                        calls.push(ToolCall {
                            turn: turns.len() - 1,
                            candidates,
                        });
                    }
                }

                true
            }
            "custom_tool_call" => {
                if let Some(text) = tool_text(payload.name.as_deref(), payload.input.as_ref())
                    && let Some(turn) = make_turn(Author::Tool, at, text)
                {
                    turns.push(turn);
                }
                if let Some(input) = payload.input.as_ref() {
                    let candidates = touched::custom_candidates(payload.name.as_deref(), input);
                    if !candidates.is_empty() {
                        calls.push(ToolCall {
                            turn: turns.len() - 1,
                            candidates,
                        });
                    }
                }

                true
            }
            "function_call_output" | "custom_tool_call_output" => {
                let Some(output) = payload.output.as_ref() else {
                    read.malformed += 1;

                    continue;
                };
                if let Some(text) = content_text(output)
                    && let Some(turn) = make_turn(Author::Tool, at, text)
                {
                    turns.push(turn);
                }

                true
            }
            _ => false,
        };
        if !is_record {
            continue;
        }
        chunk_turns += turns.len();
        read.records.push(SourceRecord {
            end: line_end,
            message: line_end.to_string(),
            turns,
            calls,
        });
        if chunk_turns >= READ_CHUNK_TURNS {
            read.more = true;

            break;
        }
    }

    Ok(read)
}

fn function_arguments_text(name: Option<&str>, arguments: Option<&Value>) -> Option<String> {
    let arguments = match arguments {
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(parsed @ (Value::Object(_) | Value::Array(_))) => tool_input_text(&parsed),
            _ => text.clone(),
        },
        Some(value) => tool_input_text(value),
        None => String::new(),
    };

    tool_text(name, Some(&Value::String(arguments)))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use serde_json::{Value, json};

    use super::*;
    use crate::collect::SessionHeader;
    use crate::collect::state::CollectState;
    use crate::model::{Author, Harness};

    fn write_lines(path: &Path, lines: &[Value]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut file = std::fs::File::create(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn session_meta(
        id: &str,
        parent: Option<&str>,
        source: Value,
        repository_url: Option<&str>,
    ) -> Value {
        let mut payload = json!({
            "id": id,
            "cwd": "/work/widgets",
            "timestamp": "2026-12-01T10:00:00Z",
            "cli_version": "0.174.0",
            "source": source
        });
        if let Some(parent) = parent {
            payload["parent_thread_id"] = json!(parent);
        }
        if let Some(repository_url) = repository_url {
            payload["git"] = json!({"repository_url": repository_url});
        }
        json!({"timestamp": "2026-12-01T10:00:00Z", "type": "session_meta", "payload": payload})
    }

    fn response_item(ts: &str, payload: Value) -> Value {
        json!({"timestamp": ts, "type": "response_item", "payload": payload})
    }

    fn message(role: &str, text: &str) -> Value {
        json!({"type": "message", "role": role, "content": [{"type": "input_text", "text": text}]})
    }

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn read(path: &Path, from: i64) -> TurnsRead {
        read_turns(&SourceRef::File(path.to_path_buf()), from, false).unwrap()
    }

    fn turns(read: &TurnsRead) -> Vec<(Author, String)> {
        read.records
            .iter()
            .flat_map(|record| &record.turns)
            .map(|turn| (turn.author, turn.text.clone()))
            .collect()
    }

    fn found_header(root: &Path) -> SessionHeader {
        let mut state = CollectState::open_in_memory().unwrap();
        let discovery = discover(root, &mut state, &mut |_| {});

        discovery.found[0].header.clone()
    }

    #[test]
    fn skips_developer_injected_and_reasoning() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    message("user", "# AGENTS.md instructions for /work/widgets"),
                ),
                response_item(
                    "2026-12-01T10:00:01Z",
                    message(
                        "user",
                        "# AGENTS.md instructions\n\n<INSTRUCTIONS>be brief</INSTRUCTIONS>",
                    ),
                ),
                response_item("2026-12-01T10:00:01Z", message("user", "<turn_aborted>")),
                response_item("2026-12-01T10:00:02Z", message("developer", "be careful")),
                response_item("2026-12-01T10:00:03Z", message("user", "hi")),
                response_item("2026-12-01T10:00:04Z", message("assistant", "hello")),
                response_item(
                    "2026-12-01T10:00:05Z",
                    json!({"type":"reasoning","encrypted_content":"xxx","summary":[]}),
                ),
                response_item(
                    "2026-12-01T10:00:06Z",
                    message("user", "<environment_context>cwd</environment_context>"),
                ),
                response_item(
                    "2026-12-01T10:00:07Z",
                    message("user", "<user_instructions>do</user_instructions>"),
                ),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "hi".to_string()),
                (Author::Assistant, "hello".to_string())
            ]
        );
    }

    #[test]
    fn function_call_arguments_are_parsed_and_written_unescaped() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    json!({
                        "type":"function_call",
                        "name":"shell",
                        "arguments":"{\"cmd\":\"export P=\\\"x1\\\"\"}"
                    }),
                ),
                response_item(
                    "2026-12-01T10:00:02Z",
                    json!({"type":"function_call","name":"shell","arguments":"not json"}),
                ),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(
            turns(&read),
            vec![
                (
                    Author::Tool,
                    "shell {\"cmd\":\"export P=\"x1\"\"}".to_string()
                ),
                (Author::Tool, "shell not json".to_string())
            ]
        );
    }

    #[test]
    fn tool_calls_and_both_output_shapes_are_tool_turns() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    json!({"type":"function_call","name":"shell","arguments":{"cmd":"ls"}}),
                ),
                response_item(
                    "2026-12-01T10:00:02Z",
                    json!({"type":"custom_tool_call","name":"apply","input":"raw input"}),
                ),
                response_item(
                    "2026-12-01T10:00:03Z",
                    json!({"type":"function_call_output","output":"first out"}),
                ),
                response_item(
                    "2026-12-01T10:00:04Z",
                    json!({
                        "type":"custom_tool_call_output",
                        "output":[{"type":"input_text","text":"second out"}]
                    }),
                ),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(
            turns(&read),
            vec![
                (Author::Tool, "shell {\"cmd\":\"ls\"}".to_string()),
                (Author::Tool, "apply raw input".to_string()),
                (Author::Tool, "first out".to_string()),
                (Author::Tool, "second out".to_string()),
            ]
        );
    }

    #[test]
    fn repository_url_becomes_repo_hint() {
        let temp = temp();
        let path = temp.path().join("sessions/2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[session_meta(
                "c1",
                None,
                json!("exec"),
                Some("https://github.com/acme/Widgets.git"),
            )],
        );

        let header = found_header(&temp.path().join("sessions"));

        assert_eq!(header.repo_hint.as_deref(), Some("github.com/acme/widgets"));
    }

    #[test]
    fn subagent_source_is_a_child_with_parent_and_assistant_prompts() {
        let temp = temp();
        let path = temp.path().join("sessions/2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta(
                    "c2",
                    Some("c1"),
                    json!({"subagent": {"other": "guardian"}}),
                    None,
                ),
                response_item("2026-12-01T10:00:01Z", message("user", "do it")),
            ],
        );

        let header = found_header(&temp.path().join("sessions"));
        assert!(header.child);
        assert_eq!(header.parent.as_deref(), Some("c1"));
        assert_eq!(
            turns(&read_turns(&SourceRef::File(path), 0, true).unwrap()),
            vec![(Author::Assistant, "do it".to_string())]
        );
    }

    #[test]
    fn subagent_source_without_parent_thread_id_is_a_child_without_parent() {
        let temp = temp();
        let path = temp.path().join("sessions/2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[session_meta(
                "c2",
                None,
                json!({"subagent": {"other": "guardian"}}),
                None,
            )],
        );

        let header = found_header(&temp.path().join("sessions"));

        assert!(header.child);
        assert_eq!(header.parent, None);
    }

    #[test]
    fn discover_reports_sessions_found_so_far() {
        let temp = temp();
        let root = temp.path().join("sessions");
        write_lines(
            &root.join("2026/12/08/rollout-good.jsonl"),
            &[session_meta("c1", None, json!("exec"), None)],
        );
        write_lines(
            &root.join("2026/12/08/rollout-a.jsonl"),
            &[response_item("2026-12-01T10:00:01Z", message("user", "hi"))],
        );
        let mut state = CollectState::open_in_memory().unwrap();
        let mut counts = Vec::new();

        let discovery = discover(&root, &mut state, &mut |count| counts.push(count));

        assert_eq!(counts, vec![1, 2]);
        assert_eq!(counts.last().copied(), Some(discovery.sessions()));
        assert_eq!(discovery.found.len(), 1);
        assert_eq!(discovery.unknown.len(), 1);
    }

    #[test]
    fn first_line_not_session_meta_is_unknown_format() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let path = root.join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[response_item("2026-12-01T10:00:01Z", message("user", "hi"))],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "rollout-a.jsonl");
        assert_eq!(discovery.unknown[0].harness, Harness::Codex);
        assert_eq!(discovery.unknown[0].version, None);
    }

    #[test]
    fn cli_major_1_is_unknown_format() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let path = root.join("2026/12/08/rollout-a.jsonl");
        let mut line = session_meta("c1", None, json!("exec"), None);
        line["payload"]["cli_version"] = json!("1.2.3");
        write_lines(&path, &[line]);
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].version.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn later_session_meta_with_major_1_stops_the_read() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        let mut newer = session_meta("c1", None, json!("exec"), None);
        newer["payload"]["cli_version"] = json!("1.0.0");
        let newer_line = newer.to_string();
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item("2026-12-01T10:00:01Z", message("user", "hi")),
                newer,
            ],
        );
        let newer_line_start = {
            let text = std::fs::read_to_string(&path).unwrap();
            text.find(&newer_line).unwrap() as i64
        };

        let read = read(&path, 0);

        assert_eq!(turns(&read), vec![(Author::User, "hi".to_string())]);
        assert_eq!(read.unknown_version.as_deref(), Some("1.0.0"));
        assert_eq!(read.end, newer_line_start);
    }

    #[test]
    fn later_session_meta_with_a_changed_shape_stops_the_read() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        let mut newer = session_meta("c1", None, json!("exec"), None);
        newer["payload"]["cli_version"] = json!("1.0.0");
        newer["payload"]["git"] = json!("now a string");
        let newer_line = newer.to_string();
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item("2026-12-01T10:00:01Z", message("user", "hi")),
                newer,
            ],
        );
        let newer_line_start = {
            let text = std::fs::read_to_string(&path).unwrap();
            text.find(&newer_line).unwrap() as i64
        };

        let read = read(&path, 0);

        assert_eq!(turns(&read), vec![(Author::User, "hi".to_string())]);
        assert_eq!(read.unknown_version.as_deref(), Some("1.0.0"));
        assert_eq!(read.end, newer_line_start);
        assert_eq!(read.malformed, 0);
    }

    #[test]
    fn system_and_other_roles_are_not_user_turns() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item("2026-12-01T10:00:01Z", message("system", "injected")),
                response_item("2026-12-01T10:00:02Z", message("tool", "also injected")),
                response_item("2026-12-01T10:00:03Z", message("user", "typed")),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(turns(&read), vec![(Author::User, "typed".to_string())]);
    }

    #[test]
    fn discovery_recurses_dated_dirs() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let path = root.join("2026/11/30/rollout-b.jsonl");
        write_lines(&path, &[session_meta("c2", None, json!("cli"), None)]);
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert_eq!(discovery.found.len(), 1);
        assert_eq!(discovery.found[0].header.native_id, "c2");
    }

    #[test]
    fn function_call_arguments_give_call_candidates() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    json!({
                        "type":"function_call",
                        "name":"shell",
                        "arguments":"{\"command\":[\"bash\",\"-lc\",\"cd ../c && make\"],\"workdir\":\"/w\"}"
                    }),
                ),
                response_item(
                    "2026-12-01T10:00:02Z",
                    json!({
                        "type":"function_call",
                        "name":"exec_command",
                        "arguments":"{\"cmd\":\"ls /abs/x\"}"
                    }),
                ),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(
            read.records[0].calls,
            vec![ToolCall {
                turn: 0,
                candidates: vec!["../c".to_string(), "/w".to_string()],
            }]
        );
        assert_eq!(
            read.records[1].calls,
            vec![ToolCall {
                turn: 0,
                candidates: vec!["/abs/x".to_string()],
            }]
        );
    }

    #[test]
    fn apply_patch_headers_give_call_candidates() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    json!({
                        "type":"custom_tool_call",
                        "name":"apply_patch",
                        "input":"*** Begin Patch\n*** Update File: ../patch/src/lib.rs\n+*** Update File: evil.rs\n*** End Patch\n"
                    }),
                ),
            ],
        );

        let read = read(&path, 0);

        assert_eq!(
            read.records[0].calls,
            vec![ToolCall {
                turn: 0,
                candidates: vec!["../patch/src/lib.rs".to_string()],
            }]
        );
    }

    #[test]
    fn malformed_arguments_and_outputs_give_no_calls() {
        let temp = temp();
        let path = temp.path().join("2026/12/08/rollout-a.jsonl");
        write_lines(
            &path,
            &[
                session_meta("c1", None, json!("exec"), None),
                response_item(
                    "2026-12-01T10:00:01Z",
                    json!({"type":"function_call","name":"shell","arguments":"{\"path\":\"/abs/x\""}),
                ),
                response_item(
                    "2026-12-01T10:00:02Z",
                    json!({"type":"function_call_output","output":"{\"file_path\": \"/abs/x\"}"}),
                ),
                response_item(
                    "2026-12-01T10:00:03Z",
                    json!({
                        "type":"custom_tool_call_output",
                        "output":[{"type":"input_text","text":"{\"file_path\": \"/abs/x\"}"}]
                    }),
                ),
                response_item("2026-12-01T10:00:04Z", message("user", "see /abs/x")),
            ],
        );

        let read = read(&path, 0);

        assert!(read.records.iter().all(|record| record.calls.is_empty()));
    }
}
