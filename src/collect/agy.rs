use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::claude::note_error;
use super::jsonl::JsonlReader;
use super::opencode::{has_columns, open_read_only};
use super::state::CollectState;
use super::touched;
use super::{
    Discovery, Found, IN_MEMORY_LINE, READ_CHUNK_TURNS, SessionHeader, SourceRecord, SourceRef,
    ToolCall, TurnsRead, make_turn, parse_timestamp, tool_text,
};
use crate::api::UnknownFormatSession;
use crate::model::{Author, Harness};

/// One step of `transcript_full.jsonl`, the untruncated, append-only log of a
/// conversation. `thinking` is never read.
#[derive(Debug, Deserialize)]
struct AgyStep {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    step_index: Option<i64>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<AgyToolCall>,
}

#[derive(Debug, Deserialize)]
struct AgyToolCall {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    args: Option<serde_json::Value>,
}

/// Only the time of a step, read to find when a conversation started.
#[derive(Debug, Deserialize)]
struct AgyStepTime {
    #[serde(default)]
    created_at: Option<String>,
}

fn transcript_path(root: &Path, conversation: &str) -> PathBuf {
    root.join("brain")
        .join(conversation)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl")
}

pub fn discover(
    root: &Path,
    state: &mut CollectState,
    on_session: &mut dyn FnMut(usize),
) -> Discovery {
    let mut discovery = Discovery::new(root.is_dir());
    let db = root.join("conversation_summaries.db");
    if discovery.installed
        && db.is_file()
        && let Err(error) = read_discovery(root, &db, state, &mut discovery, on_session)
    {
        discovery.error = Some(error);
    }

    discovery
}

fn read_discovery(
    root: &Path,
    db: &Path,
    state: &CollectState,
    discovery: &mut Discovery,
    on_session: &mut dyn FnMut(usize),
) -> Result<(), String> {
    let conn = open_read_only(db)?;
    let supported = has_columns(
        &conn,
        "conversation_summaries",
        &[
            "conversation_id",
            "workspace_uris",
            "parent_conversation_id",
        ],
    )?;
    if !supported {
        discovery.unknown.push(UnknownFormatSession {
            harness: Harness::Agy,
            session: "*".to_string(),
            version: None,
        });

        return Ok(());
    }

    let mut statement = conn
        .prepare(
            "SELECT conversation_id, workspace_uris, parent_conversation_id
             FROM conversation_summaries ORDER BY conversation_id",
        )
        .map_err(|error| format!("cannot read the conversations: {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| format!("cannot read the conversations: {error}"))?;

    for row in rows {
        let (id, workspaces, parent) =
            row.map_err(|error| format!("cannot read a conversation: {error}"))?;
        let Some(id) = id else {
            continue;
        };
        add_session(root, id, &workspaces, parent, state, discovery);
        on_session(discovery.sessions());
    }

    Ok(())
}

/// A conversation becomes a session once its transcript has a step; a
/// sub-agent conversation names its parent and is a child session.
fn add_session(
    root: &Path,
    id: String,
    workspaces: &str,
    parent: String,
    state: &CollectState,
    discovery: &mut Discovery,
) {
    let Some(cwd) = workspace_dir(workspaces) else {
        return;
    };
    let path = transcript_path(root, &id);
    let end = match std::fs::metadata(&path) {
        Ok(metadata) => metadata.len() as i64,
        Err(error) => {
            note_error(discovery, &path, error);

            return;
        }
    };
    let cached = state.cached_header(&path).map(|header| header.started_at);
    let started_at = match cached {
        Some(started_at) => started_at,
        None => match first_step_at(&path) {
            Ok(Some(started_at)) => started_at,
            Ok(None) => return,
            Err(error) => {
                if discovery.error.is_none() {
                    discovery.error = Some(error);
                }

                return;
            }
        },
    };
    let parent = (!parent.is_empty()).then_some(parent);
    let header = SessionHeader {
        harness: Harness::Agy,
        native_id: id,
        child: parent.is_some(),
        parent,
        cwd,
        started_at,
        version: None,
        repo_hint: None,
    };
    if cached.is_none() {
        state.cache_header(&path, &header);
    }

    discovery.found.push(Found {
        header,
        source: SourceRef::File(path),
        end,
    });
}

/// The directory of the first `file://` workspace, percent-decoded.
fn workspace_dir(workspaces: &str) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(workspaces).ok()?;
    let path = uris.iter().find_map(|uri| uri.strip_prefix("file://"))?;

    percent_decode(path)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = char::from(*bytes.get(index + 1)?).to_digit(16)?;
            let low = char::from(*bytes.get(index + 2)?).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }

    String::from_utf8(decoded).ok()
}

fn first_step_at(path: &Path) -> Result<Option<jiff::Timestamp>, String> {
    let mut reader = JsonlReader::open(path, 0, IN_MEMORY_LINE)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    while let Some(line) = reader
        .next_line()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
    {
        let at = reader
            .parse::<AgyStepTime>(&line)
            .ok()
            .and_then(|step| step.created_at)
            .and_then(|text| parse_timestamp(&text));
        if at.is_some() {
            return Ok(at);
        }
    }

    Ok(None)
}

pub fn read_turns(source: &SourceRef, from: i64, child: bool) -> Result<TurnsRead, String> {
    let SourceRef::File(path) = source else {
        return Err("the agy reader reads files".to_string());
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
        read.end = line_end;
        let step: AgyStep = match reader.parse(&line) {
            Ok(step) => step,
            Err(_) => {
                read.malformed += 1;

                continue;
            }
        };
        let at = step.created_at.as_deref().and_then(parse_timestamp);
        let mut turns = Vec::new();
        let mut calls = Vec::new();
        match step.kind.as_str() {
            "USER_INPUT" => match &step.content {
                Some(content) => {
                    let author = if child {
                        Author::Assistant
                    } else {
                        Author::User
                    };
                    if let Some(turn) = make_turn(author, at, user_request(content)) {
                        turns.push(turn);
                    }
                }
                None => read.malformed += 1,
            },
            "PLANNER_RESPONSE" => {
                if let Some(text) = &step.content
                    && let Some(turn) = make_turn(Author::Assistant, at, text.clone())
                {
                    turns.push(turn);
                }
                for call in &step.tool_calls {
                    if let Some(text) = tool_text(call.name.as_deref(), call.args.as_ref())
                        && let Some(turn) = make_turn(Author::Tool, at, text)
                    {
                        turns.push(turn);
                    }
                    if let Some(args) = call.args.as_ref() {
                        let candidates = touched::input_candidates(args);
                        if !candidates.is_empty() {
                            calls.push(ToolCall {
                                turn: turns.len() - 1,
                                candidates,
                            });
                        }
                    }
                }
            }
            "GENERIC" => match &step.content {
                Some(content) => {
                    if let Some(turn) = make_turn(Author::Tool, at, tool_output(content)) {
                        turns.push(turn);
                    }
                }
                None => read.malformed += 1,
            },
            // Injected system notices (a sub-agent's task among them),
            // compaction summaries, API errors and any newer step type.
            _ => continue,
        }

        chunk_turns += turns.len();
        let message_key = step
            .step_index
            .map(|index| format!("step:{index}"))
            .unwrap_or_else(|| format!("line:{line_end}"));
        read.records.push(SourceRecord {
            end: line_end,
            message: message_key,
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

/// The text the user typed: agy wraps it in `<USER_REQUEST>` and appends
/// blocks of its own (local time, setting changes, mentioned items) after it.
fn user_request(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    let Some(start) = content.find(OPEN) else {
        return content;
    };
    let request = &content[start + OPEN.len()..];
    let request = match request.rfind(CLOSE) {
        Some(end) => &request[..end],
        None => request,
    };
    let request = request.strip_prefix('\n').unwrap_or(request);

    request.strip_suffix('\n').unwrap_or(request)
}

/// A tool's output without the `Created At:`, `Completed At:` and
/// `Duration:` lines agy puts before it.
fn tool_output(content: &str) -> &str {
    const HEADER: [&str; 3] = ["Created At: ", "Completed At: ", "Duration: "];
    let mut output = content;
    while HEADER.iter().any(|prefix| output.starts_with(prefix)) {
        output = output.split_once('\n').map_or("", |(_, rest)| rest);
    }

    output
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use rusqlite::{Connection, params};
    use serde_json::{Value, json};

    use super::*;

    const DDL: &str = r#"
CREATE TABLE `conversation_summaries` (
    `conversation_id` text,
    `title` text NOT NULL DEFAULT "",
    `step_count` integer NOT NULL DEFAULT 0,
    `last_modified_time` datetime NOT NULL,
    `workspace_uris` text NOT NULL,
    `agent_name` text NOT NULL DEFAULT "",
    `parent_conversation_id` text NOT NULL DEFAULT "",
    `nesting_depth` integer NOT NULL DEFAULT 0,
    PRIMARY KEY (`conversation_id`)
);
"#;

    fn add_conversation(conn: &Connection, id: &str, workspaces: Value, parent: &str) {
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, last_modified_time, workspace_uris, parent_conversation_id)
             VALUES (?1, '2026-12-01 10:00:00+00:00', ?2, ?3)",
            params![id, workspaces.to_string(), parent],
        )
        .unwrap();
    }

    fn append_steps(path: &Path, steps: &[Value]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for step in steps {
            writeln!(file, "{step}").unwrap();
        }
    }

    fn step(index: i64, kind: &str, at: &str, fields: Value) -> Value {
        let mut step = json!({
            "step_index": index,
            "source": if kind == "USER_INPUT" { "USER_EXPLICIT" } else { "MODEL" },
            "type": kind,
            "status": "DONE",
            "created_at": at,
        });
        step.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());

        step
    }

    fn read(path: &Path, from: i64, child: bool) -> TurnsRead {
        read_turns(&SourceRef::File(path.to_path_buf()), from, child).unwrap()
    }

    fn turns(read: &TurnsRead) -> Vec<(Author, String)> {
        read.records
            .iter()
            .flat_map(|record| &record.turns)
            .map(|turn| (turn.author, turn.text.clone()))
            .collect()
    }

    #[test]
    fn discovers_conversations_and_sub_agents_with_their_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("antigravity-cli");
        std::fs::create_dir_all(&root).unwrap();
        let conn = Connection::open(root.join("conversation_summaries.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(DDL).unwrap();
        add_conversation(&conn, "a1", json!(["file:///work/my%20widgets"]), "");
        add_conversation(&conn, "a2", json!(["file:///work/my%20widgets"]), "a1");
        add_conversation(&conn, "a3", json!(["file:///work/empty"]), "");
        let user = step(
            0,
            "USER_INPUT",
            "2026-12-01T10:00:05Z",
            json!({"content": "<USER_REQUEST>\nhi\n</USER_REQUEST>"}),
        );
        append_steps(&transcript_path(&root, "a1"), &[user]);
        let task = step(
            0,
            "SYSTEM_MESSAGE",
            "2026-12-01T10:01:00Z",
            json!({"content": "task"}),
        );
        append_steps(&transcript_path(&root, "a2"), &[task]);
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert!(discovery.installed);
        assert_eq!(discovery.error, None);
        let found: Vec<(&str, Option<&str>, bool, &str, String)> = discovery
            .found
            .iter()
            .map(|found| {
                (
                    found.header.native_id.as_str(),
                    found.header.parent.as_deref(),
                    found.header.child,
                    found.header.cwd.as_str(),
                    found.header.started_at.to_string(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                (
                    "a1",
                    None,
                    false,
                    "/work/my widgets",
                    "2026-12-01T10:00:05Z".to_string()
                ),
                (
                    "a2",
                    Some("a1"),
                    true,
                    "/work/my widgets",
                    "2026-12-01T10:01:00Z".to_string()
                ),
            ]
        );
        let transcript = transcript_path(&root, "a1");
        assert_eq!(
            discovery.found[0].source,
            SourceRef::File(transcript.clone())
        );
        assert_eq!(
            discovery.found[0].end,
            std::fs::metadata(&transcript).unwrap().len() as i64
        );
    }

    #[test]
    fn keeps_user_text_answers_and_tool_traffic() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("transcript_full.jsonl");
        append_steps(
            &path,
            &[
                step(
                    0,
                    "USER_INPUT",
                    "2026-12-01T10:00:01Z",
                    json!({"content": "<USER_REQUEST>\nfix the build\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-01T17:00:01+07:00.\n</ADDITIONAL_METADATA>"}),
                ),
                step(
                    1,
                    "PLANNER_RESPONSE",
                    "2026-12-01T10:00:02Z",
                    json!({
                        "thinking": "secret reasoning",
                        "content": "Looking.",
                        "tool_calls": [
                            {"name": "run_command", "args": {"CommandLine": "cat /work/a/Makefile", "WaitMsBeforeAsync": 5000}},
                            {"name": "read_file", "args": {"Path": "/work/b/notes.md"}}
                        ]
                    }),
                ),
                step(
                    2,
                    "GENERIC",
                    "2026-12-01T10:00:03Z",
                    json!({"content": "Created At: 2026-12-01T17:00:03+07:00\nCompleted At: 2026-12-01T17:00:03+07:00\nDuration: 1s\nCommand exited with code 0.\n\nall: build\n"}),
                ),
                step(
                    3,
                    "SYSTEM_MESSAGE",
                    "2026-12-01T10:00:04Z",
                    json!({"content": "The following is a <SYSTEM_MESSAGE> not actually sent by the user."}),
                ),
                step(
                    4,
                    "CHECKPOINT",
                    "2026-12-01T10:00:05Z",
                    json!({"content": "# Resuming from a compaction"}),
                ),
                step(
                    5,
                    "ERROR_MESSAGE",
                    "2026-12-01T10:00:06Z",
                    json!({"error": "API error (attempt 1)"}),
                ),
                step(
                    6,
                    "PLANNER_RESPONSE",
                    "2026-12-01T10:00:07Z",
                    json!({"thinking": "only thinking", "content": "Done."}),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "fix the build".to_string()),
                (Author::Assistant, "Looking.".to_string()),
                (
                    Author::Tool,
                    "run_command {\"CommandLine\":\"cat /work/a/Makefile\",\"WaitMsBeforeAsync\":5000}"
                        .to_string()
                ),
                (
                    Author::Tool,
                    "read_file {\"Path\":\"/work/b/notes.md\"}".to_string()
                ),
                (
                    Author::Tool,
                    "Command exited with code 0.\n\nall: build\n".to_string()
                ),
                (Author::Assistant, "Done.".to_string()),
            ]
        );
        let calls: Vec<(usize, Vec<String>)> = read.records[1]
            .calls
            .iter()
            .map(|call| (call.turn, call.candidates.clone()))
            .collect();
        assert_eq!(
            calls,
            vec![
                (1, vec!["/work/a/Makefile".to_string()]),
                (2, vec!["/work/b/notes.md".to_string()]),
            ]
        );
        assert_eq!(
            read.records[0].turns[0].at,
            Some("2026-12-01T10:00:01Z".parse().unwrap())
        );
        assert_eq!(read.malformed, 0);
        assert_eq!(read.end, std::fs::metadata(&path).unwrap().len() as i64);

        let child = super::read_turns(&SourceRef::File(path), 0, true).unwrap();
        assert_eq!(
            turns(&child)[0],
            (Author::Assistant, "fix the build".to_string())
        );
    }

    #[test]
    fn reads_on_from_a_later_step() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("transcript_full.jsonl");
        let answer = |index: i64, text: &str| {
            step(
                index,
                "PLANNER_RESPONSE",
                "2026-12-01T10:00:02Z",
                json!({"content": text}),
            )
        };
        append_steps(&path, &[answer(0, "one"), answer(1, "two")]);
        let first = read(&path, 0, false);
        assert_eq!(turns(&first).len(), 2);

        append_steps(&path, &[answer(2, "three")]);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{{\"step_index\":3,\"type\":\"PLANNER_RESP").unwrap();

        let next = read(&path, first.end, false);

        assert_eq!(turns(&next), vec![(Author::Assistant, "three".to_string())]);
        assert_eq!(next.records[0].message, "step:2");
        assert_eq!(next.malformed, 0);
        // The step still being written is left for the next read.
        let unfinished = std::fs::metadata(&path).unwrap().len() as i64;
        assert!(next.end < unfinished);
        assert!(read(&path, next.end, false).records.is_empty());
    }
}
