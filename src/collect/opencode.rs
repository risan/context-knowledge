use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;

use super::touched;
use super::{
    ContentValue, Discovery, Found, SessionHeader, SourceRecord, SourceRef, ToolCall, TurnsRead,
    content_text, major_version, make_turn, timestamp_from_millis, tool_text,
};
use crate::api::UnknownFormatSession;
use crate::model::{Author, Harness};

pub const OPENCODE_KNOWN_MAJOR: i64 = 2;
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);
/// An unfinished assistant message with a later message after it counts as
/// done once nothing touched it for this long.
const ABANDONED_AFTER: Duration = Duration::from_secs(3600);
const READ_MESSAGES: usize = 500;

#[derive(Debug, Deserialize)]
struct MessageData {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    content: Option<Vec<InlineBlock>>,
    #[serde(default)]
    time: Option<MessageTime>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct MessageTime {
    #[serde(default)]
    completed: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct InlineBlock {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    state: Option<PartState>,
}

#[derive(Debug, Deserialize)]
struct PartState {
    #[serde(default)]
    input: Option<serde_json::Value>,
    #[serde(default)]
    content: Option<ContentValue>,
}

#[derive(Debug, Deserialize)]
struct PartData {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    state: Option<PartState>,
}

pub(crate) fn open_read_only(db: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("cannot open {}: {error}", db.display()))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| format!("cannot set the busy timeout for {}: {error}", db.display()))?;

    Ok(conn)
}

pub(crate) fn has_columns(
    conn: &Connection,
    table: &str,
    columns: &[&str],
) -> Result<bool, String> {
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|error| format!("cannot read the schema of {table}: {error}"))?;
    let names: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|error| format!("cannot read the schema of {table}: {error}"))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("cannot read the schema of {table}: {error}"))?;

    Ok(columns
        .iter()
        .all(|column| names.iter().any(|name| name == column)))
}

fn schema_is_supported(conn: &Connection) -> Result<bool, String> {
    let supported = has_columns(
        conn,
        "session_v2",
        &["id", "parent_id", "directory", "version", "time_created"],
    )? && has_columns(
        conn,
        "session_message",
        &["id", "session_id", "type", "seq", "time_created", "data"],
    )? && has_columns(
        conn,
        "session_part",
        &[
            "message_id",
            "session_id",
            "ordinal",
            "type",
            "time_created",
            "data",
        ],
    )?;

    Ok(supported)
}

pub fn discover(db: &Path, on_session: &mut dyn FnMut(usize)) -> Discovery {
    let mut discovery = Discovery::new(db.is_file());
    if discovery.installed
        && let Err(error) = read_discovery(db, &mut discovery, on_session)
    {
        discovery.error = Some(error);
    }

    discovery
}

fn read_discovery(
    db: &Path,
    discovery: &mut Discovery,
    on_session: &mut dyn FnMut(usize),
) -> Result<(), String> {
    let conn = open_read_only(db)?;
    if !schema_is_supported(&conn)? {
        discovery.unknown.push(UnknownFormatSession {
            harness: Harness::Opencode,
            session: "*".to_string(),
            version: None,
        });

        return Ok(());
    }

    let mut statement = conn
        .prepare(
            "SELECT s.id, s.parent_id, s.directory, s.version, s.time_created,
                    (SELECT MAX(m.seq) FROM session_message m WHERE m.session_id = s.id)
             FROM session_v2 s ORDER BY s.time_created, s.id",
        )
        .map_err(|error| format!("cannot read the sessions: {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<i64>>(5)?,
            ))
        })
        .map_err(|error| format!("cannot read the sessions: {error}"))?;

    for row in rows {
        let (id, parent, directory, version, created, max_seq) =
            row.map_err(|error| format!("cannot read a session: {error}"))?;
        let Some(started_at) = timestamp_from_millis(created) else {
            continue;
        };
        let header = SessionHeader {
            harness: Harness::Opencode,
            native_id: id.clone(),
            parent: parent.clone(),
            cwd: directory,
            started_at,
            version: Some(version.clone()),
            repo_hint: None,
            child: parent.is_some(),
        };
        if major_version(&version).is_some_and(|major| major > OPENCODE_KNOWN_MAJOR) {
            discovery.unknown.push(UnknownFormatSession {
                harness: Harness::Opencode,
                session: id,
                version: Some(version),
            });
            discovery.unknown_headers.push(header);
            on_session(discovery.sessions());

            continue;
        }

        discovery.found.push(Found {
            header,
            source: SourceRef::OpenCode {
                db: db.to_path_buf(),
                session: id,
            },
            end: max_seq.unwrap_or(-1),
        });
        on_session(discovery.sessions());
    }

    Ok(())
}

pub fn read_turns(source: &SourceRef, from: i64, child: bool) -> Result<TurnsRead, String> {
    let SourceRef::OpenCode { db, session } = source else {
        return Err("the opencode reader reads the database".to_string());
    };
    let conn = open_read_only(db)?;
    read_in_transaction(conn, session, from, child)
}

fn read_in_transaction(
    mut conn: Connection,
    session: &str,
    from: i64,
    child: bool,
) -> Result<TurnsRead, String> {
    let transaction = conn
        .transaction()
        .map_err(|error| format!("cannot start reading the sessions: {error}"))?;
    let rows = {
        let mut statement = transaction
            .prepare(
                "SELECT seq, id, type, data, time_created FROM session_message
                 WHERE session_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )
            .map_err(|error| format!("cannot read the messages: {error}"))?;
        statement
            .query_map(params![session, from, READ_MESSAGES as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|error| format!("cannot read the messages: {error}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("cannot read a message: {error}"))?
    };
    let total = rows.len();
    let mut read = TurnsRead {
        records: Vec::new(),
        end: from,
        malformed: 0,
        unknown_version: None,
        more: false,
    };

    for (seq, message_id, kind, data_text, created) in rows {
        let data: MessageData = match serde_json::from_str(&data_text) {
            Ok(data) => data,
            Err(_) => {
                read.malformed += 1;
                read.end = seq;

                continue;
            }
        };
        if kind == "assistant" {
            let complete = data.time.as_ref().and_then(|time| time.completed).is_some()
                || data.error.is_some()
                || abandoned(&transaction, session, seq, &message_id)?;
            if !complete {
                break;
            }
        }
        let parts = if kind == "assistant" && data.content.as_ref().is_none_or(Vec::is_empty) {
            let (parts, malformed) = load_parts(&transaction, &message_id)?;
            read.malformed += malformed;

            parts
        } else {
            Vec::new()
        };
        let at = timestamp_from_millis(created);
        let (turns, calls) = message_turns(&kind, &data, &parts, child, at);
        read.end = seq;
        read.records.push(SourceRecord {
            end: seq,
            message: message_id,
            turns,
            calls,
        });
    }

    transaction
        .commit()
        .map_err(|error| format!("cannot finish reading the sessions: {error}"))?;
    read.more = total == READ_MESSAGES;

    Ok(read)
}

/// Whether an unfinished assistant message was left behind: a later message
/// exists and nothing touched the message or its parts for `ABANDONED_AFTER`.
/// OpenCode keeps adding parts to an earlier message after a later one exists,
/// so a later message alone does not end it; `time.completed` does.
fn abandoned(
    transaction: &rusqlite::Transaction<'_>,
    session: &str,
    seq: i64,
    message_id: &str,
) -> Result<bool, String> {
    let last_change: Option<i64> = transaction
        .query_row(
            "SELECT max(m.time_updated, COALESCE(
                 (SELECT max(p.time_updated) FROM session_part p WHERE p.message_id = m.id), 0))
             FROM session_message m
             WHERE m.id = ?2
               AND EXISTS(SELECT 1 FROM session_message WHERE session_id = ?1 AND seq > ?3)",
            params![session, message_id, seq],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("cannot read the next message: {error}"))?;
    let Some(last_change) = last_change else {
        return Ok(false);
    };
    let now = jiff::Timestamp::now().as_millisecond();

    Ok(now - last_change > ABANDONED_AFTER.as_millis() as i64)
}

struct Part {
    kind: String,
    data: PartData,
    at: Option<jiff::Timestamp>,
}

/// The message's parts in order, and the number of parts whose data is not
/// valid JSON (skipped and counted as malformed).
fn load_parts(conn: &Connection, message_id: &str) -> Result<(Vec<Part>, i64), String> {
    let mut statement = conn
        .prepare(
            "SELECT type, data, time_created FROM session_part
             WHERE message_id = ?1 ORDER BY ordinal",
        )
        .map_err(|error| format!("cannot read the message parts: {error}"))?;
    let rows = statement
        .query_map([message_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| format!("cannot read the message parts: {error}"))?;
    let mut parts = Vec::new();
    let mut malformed = 0;
    for row in rows {
        let (kind, data, created) =
            row.map_err(|error| format!("cannot read a message part: {error}"))?;
        match serde_json::from_str::<PartData>(&data) {
            Ok(data) => parts.push(Part {
                kind,
                data,
                at: timestamp_from_millis(created),
            }),
            Err(_) => malformed += 1,
        }
    }

    Ok((parts, malformed))
}

fn message_turns(
    kind: &str,
    data: &MessageData,
    parts: &[Part],
    child: bool,
    at: Option<jiff::Timestamp>,
) -> (Vec<crate::model::Turn>, Vec<ToolCall>) {
    let mut turns = Vec::new();
    let mut calls = Vec::new();
    match kind {
        "user" => {
            if let Some(text) = &data.text {
                let author = if child {
                    Author::Assistant
                } else {
                    Author::User
                };
                if let Some(turn) = make_turn(author, at, text.clone()) {
                    turns.push(turn);
                }
            }
        }
        "assistant" => {
            if let Some(content) = data.content.as_ref().filter(|content| !content.is_empty()) {
                for block in content {
                    match block.kind.as_deref() {
                        Some("text") => {
                            if let Some(text) = &block.text
                                && let Some(turn) = make_turn(Author::Assistant, at, text.clone())
                            {
                                turns.push(turn);
                            }
                        }
                        Some("tool") => push_tool_turns(
                            &mut turns,
                            &mut calls,
                            block.name.as_deref(),
                            block.state.as_ref(),
                            at,
                        ),
                        _ => {}
                    }
                }
            } else {
                for part in parts {
                    match part.kind.as_str() {
                        "text" => {
                            if let Some(text) = &part.data.text
                                && let Some(turn) =
                                    make_turn(Author::Assistant, part.at, text.clone())
                            {
                                turns.push(turn);
                            }
                        }
                        "tool" => push_tool_turns(
                            &mut turns,
                            &mut calls,
                            part.data.name.as_deref(),
                            part.data.state.as_ref(),
                            part.at,
                        ),
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }

    (turns, calls)
}

fn push_tool_turns(
    turns: &mut Vec<crate::model::Turn>,
    calls: &mut Vec<ToolCall>,
    name: Option<&str>,
    state: Option<&PartState>,
    at: Option<jiff::Timestamp>,
) {
    if let Some(text) = tool_text(name, state.and_then(|state| state.input.as_ref()))
        && let Some(turn) = make_turn(Author::Tool, at, text)
    {
        turns.push(turn);
    }
    if let Some(input) = state.and_then(|state| state.input.as_ref()) {
        let candidates = touched::input_candidates(input);
        if !candidates.is_empty() {
            calls.push(ToolCall {
                turn: turns.len() - 1,
                candidates,
            });
        }
    }
    if let Some(text) = state
        .and_then(|state| state.content.as_ref())
        .and_then(content_text)
        && let Some(turn) = make_turn(Author::Tool, at, text)
    {
        turns.push(turn);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use rusqlite::{Connection, params};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::model::Author;

    const DDL: &str = r#"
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

    fn millis(text: &str) -> i64 {
        text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    fn open_db(path: &Path) -> Connection {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(DDL).unwrap();

        conn
    }

    fn add_session(
        conn: &Connection,
        id: &str,
        parent: Option<&str>,
        version: &str,
        created: &str,
    ) {
        conn.execute(
            "INSERT INTO session_v2
             (id, project_id, parent_id, directory, title, version, time_created, time_updated)
             VALUES (?1, 'p', ?2, '/work/widgets', 'T', ?3, ?4, ?4)",
            params![id, parent, version, millis(created)],
        )
        .unwrap();
    }

    fn add_message(
        conn: &Connection,
        id: &str,
        session: &str,
        kind: &str,
        seq: i64,
        created: &str,
        data: Value,
    ) {
        conn.execute(
            "INSERT INTO session_message
             (id, session_id, type, seq, time_created, time_updated, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            params![id, session, kind, seq, millis(created), data.to_string()],
        )
        .unwrap();
    }

    fn add_part(
        conn: &Connection,
        message: &str,
        session: &str,
        ordinal: i64,
        kind: &str,
        data: Value,
    ) {
        conn.execute(
            "INSERT INTO session_part
             (message_id, session_id, ordinal, type, time_created, time_updated, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            params![
                message,
                session,
                ordinal,
                kind,
                millis("2026-12-01T10:00:01Z"),
                data.to_string()
            ],
        )
        .unwrap();
    }

    fn source(db: &Path, session: &str) -> SourceRef {
        SourceRef::OpenCode {
            db: db.to_path_buf(),
            session: session.to_string(),
        }
    }

    fn turns(read: &TurnsRead) -> Vec<(Author, String)> {
        read.records
            .iter()
            .flat_map(|record| &record.turns)
            .map(|turn| (turn.author, turn.text.clone()))
            .collect()
    }

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("data/opencode/opencode.db");
        let conn = open_db(&db);

        (temp, db, conn)
    }

    #[test]
    fn reads_user_text_and_assistant_parts_in_order() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "user",
            0,
            "2026-12-01T10:00:01Z",
            json!({"text":"hi","time":{"created":millis("2026-12-01T10:00:01Z")}}),
        );
        add_message(
            &conn,
            "m2",
            "s1",
            "assistant",
            1,
            "2026-12-01T10:00:02Z",
            json!({"time":{"created":millis("2026-12-01T10:00:02Z"),"completed":millis("2026-12-01T10:00:03Z")}}),
        );
        add_part(
            &conn,
            "m2",
            "s1",
            0,
            "reasoning",
            json!({"text":"thinking"}),
        );
        add_part(&conn, "m2", "s1", 1, "text", json!({"text":"hello"}));

        let discovery = discover(&db, &mut |_| {});
        assert!(discovery.installed);
        assert_eq!(discovery.found.len(), 1);
        assert_eq!(discovery.found[0].header.native_id, "s1");
        assert_eq!(discovery.found[0].header.cwd, "/work/widgets");
        assert_eq!(
            discovery.found[0].header.started_at,
            "2026-12-01T10:00:00Z".parse().unwrap()
        );
        assert_eq!(discovery.found[0].end, 1);

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "hi".to_string()),
                (Author::Assistant, "hello".to_string())
            ]
        );
        assert_eq!(read.end, 1);
        // A user message keeps its own time; a part keeps the part's time, not
        // its message's (10:00:02).
        let times: Vec<Option<jiff::Timestamp>> = read
            .records
            .iter()
            .flat_map(|record| record.turns.iter().map(|turn| turn.at))
            .collect();
        assert_eq!(
            times,
            vec![
                Some("2026-12-01T10:00:01Z".parse().unwrap()),
                Some("2026-12-01T10:00:01Z".parse().unwrap())
            ]
        );
    }

    #[test]
    fn malformed_part_is_counted_and_the_rest_read() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({"time":{"created":millis("2026-12-01T10:00:01Z"),"completed":millis("2026-12-01T10:00:02Z")}}),
        );
        conn.execute(
            "INSERT INTO session_part
             (message_id, session_id, ordinal, type, time_created, time_updated, data)
             VALUES ('m1', 's1', 0, 'text', 0, 0, '{not json')",
            [],
        )
        .unwrap();
        add_part(&conn, "m1", "s1", 1, "text", json!({"text":"kept"}));

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(turns(&read), vec![(Author::Assistant, "kept".to_string())]);
        assert_eq!(read.malformed, 1);
    }

    #[test]
    fn inline_content_is_used_when_there_are_no_parts() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({
                "content":[{"type":"text","text":"inline"}],
                "time":{"created":millis("2026-12-01T10:00:01Z"),"completed":millis("2026-12-01T10:00:02Z")}
            }),
        );

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(
            turns(&read),
            vec![(Author::Assistant, "inline".to_string())]
        );
    }

    #[test]
    fn tool_part_gives_call_and_result_turns() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({"time":{"created":millis("2026-12-01T10:00:01Z"),"completed":millis("2026-12-01T10:00:02Z")}}),
        );
        add_part(
            &conn,
            "m1",
            "s1",
            0,
            "tool",
            json!({
                "type":"tool",
                "name":"Bash",
                "state":{
                    "status":"completed",
                    "input":{"command":"ls"},
                    "content":[{"type":"text","text":"a.txt"}]
                }
            }),
        );

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(
            turns(&read),
            vec![
                (Author::Tool, "Bash {\"command\":\"ls\"}".to_string()),
                (Author::Tool, "a.txt".to_string())
            ]
        );
    }

    #[test]
    fn reasoning_synthetic_system_and_idle_are_skipped() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        for (index, kind) in ["synthetic", "system", "idle"].iter().enumerate() {
            add_message(
                &conn,
                &format!("m{index}"),
                "s1",
                kind,
                index as i64,
                "2026-12-01T10:00:01Z",
                json!({"text":"skipped"}),
            );
        }
        add_message(
            &conn,
            "m3",
            "s1",
            "assistant",
            3,
            "2026-12-01T10:00:02Z",
            json!({"time":{"created":millis("2026-12-01T10:00:02Z"),"completed":millis("2026-12-01T10:00:03Z")}}),
        );
        add_part(&conn, "m3", "s1", 0, "reasoning", json!({"text":"r"}));

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert!(turns(&read).is_empty());
        assert_eq!(read.end, 3);
    }

    #[test]
    fn incomplete_last_assistant_waits() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "user",
            0,
            "2026-12-01T10:00:01Z",
            json!({"text":"hi"}),
        );
        let mut assistant = json!({"time":{"created":millis("2026-12-01T10:00:02Z")}});
        add_message(
            &conn,
            "m2",
            "s1",
            "assistant",
            1,
            "2026-12-01T10:00:02Z",
            assistant.clone(),
        );
        add_part(&conn, "m2", "s1", 0, "text", json!({"text":"not yet"}));

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();
        assert_eq!(turns(&read), vec![(Author::User, "hi".to_string())]);
        assert_eq!(read.end, 0);

        assistant["time"]["completed"] = json!(millis("2026-12-01T10:00:05Z"));
        conn.execute(
            "UPDATE session_message SET data = ?1 WHERE id = 'm2'",
            [assistant.to_string()],
        )
        .unwrap();
        let read = read_turns(&source(&db, "s1"), read.end, false).unwrap();
        assert_eq!(
            turns(&read),
            vec![(Author::Assistant, "not yet".to_string())]
        );
    }

    #[test]
    fn superseded_assistant_with_a_recent_part_waits() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({"time":{"created":millis("2026-12-01T10:00:01Z")}}),
        );
        add_part(
            &conn,
            "m1",
            "s1",
            0,
            "text",
            json!({"text":"still streaming"}),
        );
        add_message(
            &conn,
            "m2",
            "s1",
            "user",
            1,
            "2026-12-01T10:00:02Z",
            json!({"text":"next"}),
        );
        let now = jiff::Timestamp::now().as_millisecond();
        conn.execute(
            "UPDATE session_part SET time_updated = ?1 WHERE message_id = 'm1'",
            [now],
        )
        .unwrap();

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert!(turns(&read).is_empty(), "{:?}", turns(&read));
        assert_eq!(read.end, -1);
    }

    #[test]
    fn errored_or_superseded_assistant_counts_as_complete() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({"time":{"created":millis("2026-12-01T10:00:01Z")},"error":"boom"}),
        );
        add_part(&conn, "m1", "s1", 0, "text", json!({"text":"errored"}));
        add_message(
            &conn,
            "m2",
            "s1",
            "assistant",
            1,
            "2026-12-01T10:00:02Z",
            json!({"time":{"created":millis("2026-12-01T10:00:02Z")}}),
        );
        add_part(&conn, "m2", "s1", 1, "text", json!({"text":"superseded"}));
        add_message(
            &conn,
            "m3",
            "s1",
            "user",
            2,
            "2026-12-01T10:00:03Z",
            json!({"text":"later"}),
        );

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(
            turns(&read),
            vec![
                (Author::Assistant, "errored".to_string()),
                (Author::Assistant, "superseded".to_string()),
                (Author::User, "later".to_string()),
            ]
        );
    }

    #[test]
    fn discover_reports_sessions_found_so_far() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "p1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_session(&conn, "c1", Some("p1"), "2.4.5", "2026-12-01T10:00:02Z");
        let mut counts = Vec::new();

        let discovery = discover(&db, &mut |count| counts.push(count));

        assert_eq!(counts, vec![1, 2]);
        assert_eq!(counts.last().copied(), Some(discovery.sessions()));
        assert_eq!(discovery.sessions(), 2);
    }

    #[test]
    fn child_session_has_parent_and_assistant_prompts() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "p1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_session(&conn, "c1", Some("p1"), "2.4.5", "2026-12-01T10:00:02Z");
        add_message(
            &conn,
            "m1",
            "c1",
            "user",
            0,
            "2026-12-01T10:00:03Z",
            json!({"text":"prompt"}),
        );

        let discovery = discover(&db, &mut |_| {});
        let child = discovery
            .found
            .iter()
            .find(|found| found.header.native_id == "c1")
            .expect("the child is found");
        assert!(child.header.child);
        assert_eq!(child.header.parent.as_deref(), Some("p1"));

        let read = read_turns(&source(&db, "c1"), -1, true).unwrap();
        assert_eq!(
            turns(&read),
            vec![(Author::Assistant, "prompt".to_string())]
        );
    }

    #[test]
    fn missing_tables_are_one_unknown_format_entry() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("opencode.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE other (id TEXT)").unwrap();

        let discovery = discover(&db, &mut |_| {});

        assert!(discovery.installed);
        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "*");
        assert_eq!(discovery.unknown[0].version, None);
    }

    #[test]
    fn major_version_3_is_unknown_format() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "3.0.0", "2026-12-01T10:00:00Z");

        let discovery = discover(&db, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "s1");
        assert_eq!(discovery.unknown[0].version.as_deref(), Some("3.0.0"));
    }

    #[test]
    fn missing_database_is_not_installed() {
        let temp = tempfile::tempdir().unwrap();

        let discovery = discover(&temp.path().join("missing.db"), &mut |_| {});

        assert!(!discovery.installed);
        assert!(discovery.found.is_empty());
        assert!(discovery.unknown.is_empty());
    }

    #[test]
    fn reads_while_a_writer_holds_a_transaction() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "user",
            0,
            "2026-12-01T10:00:01Z",
            json!({"text":"committed"}),
        );

        let writer = Connection::open(&db).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        writer
            .execute(
                "INSERT INTO session_message
                 (id, session_id, type, seq, time_created, time_updated, data)
                 VALUES ('m2', 's1', 'user', 1, 0, 0, '{\"text\":\"pending\"}')",
                [],
            )
            .unwrap();

        let started = Instant::now();
        let discovery = discover(&db, &mut |_| {});
        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();
        let elapsed = started.elapsed();

        assert!(elapsed < Duration::from_secs(1), "reads took {elapsed:?}");
        assert_eq!(discovery.found.len(), 1);
        assert_eq!(turns(&read), vec![(Author::User, "committed".to_string())]);

        writer.execute_batch("COMMIT").unwrap();
        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();
        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "committed".to_string()),
                (Author::User, "pending".to_string())
            ]
        );
    }

    #[test]
    fn reading_leaves_the_database_unchanged() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "user",
            0,
            "2026-12-01T10:00:01Z",
            json!({"text":"hi"}),
        );
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(conn);

        let before = hash(&db);
        discover(&db, &mut |_| {});
        read_turns(&source(&db, "s1"), -1, false).unwrap();
        let after = hash(&db);

        assert_eq!(before, after);
    }

    fn hash(path: &Path) -> String {
        let bytes = std::fs::read(path).unwrap();

        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn tool_part_input_gives_call_candidates() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "assistant",
            0,
            "2026-12-01T10:00:01Z",
            json!({
                "content":[
                    {"type":"text","text":"hello"},
                    {"type":"tool","name":"Read","state":{"input":{"file_path":"/abs/a/x.rs"}}}
                ],
                "time":{"created":millis("2026-12-01T10:00:01Z"),"completed":millis("2026-12-01T10:00:02Z")}
            }),
        );
        add_message(
            &conn,
            "m2",
            "s1",
            "assistant",
            1,
            "2026-12-01T10:00:03Z",
            json!({"time":{"created":millis("2026-12-01T10:00:03Z"),"completed":millis("2026-12-01T10:00:04Z")}}),
        );
        add_part(
            &conn,
            "m2",
            "s1",
            0,
            "tool",
            json!({"type":"tool","name":"Bash","state":{"input":{"command":"cd ../c && make"}}}),
        );

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert_eq!(
            read.records[0].calls,
            vec![ToolCall {
                turn: 1,
                candidates: vec!["/abs/a/x.rs".to_string()],
            }]
        );
        assert_eq!(
            read.records[1].calls,
            vec![ToolCall {
                turn: 0,
                candidates: vec!["../c".to_string()],
            }]
        );
    }

    #[test]
    fn tool_output_and_text_give_no_calls() {
        let (_temp, db, conn) = fixture();
        add_session(&conn, "s1", None, "2.4.5", "2026-12-01T10:00:00Z");
        add_message(
            &conn,
            "m1",
            "s1",
            "user",
            0,
            "2026-12-01T10:00:01Z",
            json!({"text":"see /abs/x"}),
        );
        add_message(
            &conn,
            "m2",
            "s1",
            "assistant",
            1,
            "2026-12-01T10:00:02Z",
            json!({"time":{"created":millis("2026-12-01T10:00:02Z"),"completed":millis("2026-12-01T10:00:03Z")}}),
        );
        add_part(
            &conn,
            "m2",
            "s1",
            0,
            "tool",
            json!({
                "type":"tool",
                "name":"Read",
                "state":{"content":[{"type":"text","text":"{\"file_path\": \"/abs/x\"}"}]}
            }),
        );

        let read = read_turns(&source(&db, "s1"), -1, false).unwrap();

        assert!(read.records.iter().all(|record| record.calls.is_empty()));
    }
}
