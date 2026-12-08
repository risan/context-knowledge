use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::claude::note_error;
use super::jsonl::JsonlReader;
use super::state::CollectState;
use super::touched;
use super::{
    ContentValue, Discovery, Found, IN_MEMORY_LINE, READ_CHUNK_TURNS, SessionHeader, SourceRecord,
    SourceRef, ToolCall, TurnsRead, content_text, major_version, make_turn, parse_timestamp,
    timestamp_from_millis, tool_text,
};
use crate::api::UnknownFormatSession;
use crate::model::{Author, Harness};

pub const OMP_KNOWN_FORMAT: i64 = 3;

#[derive(Debug, Deserialize)]
struct OmpLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    version: Option<i64>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    message: Option<OmpMessage>,
}

/// Only the type and format version of a record, read when the whole record
/// does not parse, so a newer `session` record stops the read (D8).
#[derive(Debug, Deserialize)]
struct OmpVersion {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    version: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct OmpMessage {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    content: Option<ContentValue>,
    #[serde(default)]
    attribution: Option<String>,
    #[serde(default)]
    timestamp: Option<i64>,
}

fn child_dirs(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();

    Ok(dirs)
}

fn child_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() {
            files.push(path);
        }
    }
    files.sort();

    Ok(files)
}

fn is_jsonl(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some("jsonl")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn file_name_of(path: &Path) -> Option<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
}

fn file_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_string)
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

    let encoded_dirs = match child_dirs(root) {
        Ok(dirs) => dirs,
        Err(error) => {
            discovery.error = Some(format!("cannot read {}: {error}", root.display()));

            return discovery;
        }
    };
    let mut roots: HashMap<String, SessionHeader> = HashMap::new();
    let mut children = Vec::new();

    for encoded in &encoded_dirs {
        let files = match child_files(encoded) {
            Ok(files) => files,
            Err(error) => {
                note_error(&mut discovery, encoded, error);

                Vec::new()
            }
        };
        for file in files {
            if !is_jsonl(&file) {
                continue;
            }
            if let Some(header) = add_root(&file, state, &mut discovery)
                && let Some(stem) = file_stem(&file)
            {
                roots.insert(stem, header);
            }
            on_session(discovery.sessions());
        }

        let dirs = match child_dirs(encoded) {
            Ok(dirs) => dirs,
            Err(error) => {
                note_error(&mut discovery, encoded, error);

                continue;
            }
        };
        for dir in dirs {
            // The directory is named after the root file's whole stem, which
            // can itself contain dots, so its full name is the key.
            let Some(name) = file_name_of(&dir) else {
                continue;
            };
            let files = match child_files(&dir) {
                Ok(files) => files,
                Err(error) => {
                    note_error(&mut discovery, &dir, error);

                    continue;
                }
            };
            for file in files {
                if is_jsonl(&file) {
                    children.push((file, name.clone()));
                }
            }
        }
    }

    for (path, stem) in children {
        add_child(&path, &stem, &roots, state, &mut discovery);
        on_session(discovery.sessions());
    }

    discovery
}

fn read_header(path: &Path, state: &CollectState) -> Result<(Option<SessionHeader>, u64), String> {
    if let Some(header) = state.cached_header(path) {
        return Ok((Some(header), 0));
    }
    let mut reader = JsonlReader::open(path, 0, IN_MEMORY_LINE)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut records = 0;
    while records < 5 {
        let Some(line) = reader
            .next_line()
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?
        else {
            break;
        };
        records += 1;
        let parsed: OmpLine = match reader.parse(&line) {
            Ok(parsed) => parsed,
            Err(_) => continue,
        };
        if parsed.kind != "session" {
            continue;
        }
        let (Some(version), Some(id), Some(cwd), Some(timestamp)) = (
            parsed.version,
            parsed.id.clone(),
            parsed.cwd.clone(),
            parsed.timestamp.clone(),
        ) else {
            continue;
        };
        let Some(started_at) = parse_timestamp(&timestamp) else {
            continue;
        };
        let header = SessionHeader {
            harness: Harness::Omp,
            native_id: id,
            parent: None,
            cwd,
            started_at,
            version: Some(version.to_string()),
            repo_hint: None,
            child: false,
        };
        if version <= OMP_KNOWN_FORMAT {
            state.cache_header(path, &header);
        }

        return Ok((Some(header), records));
    }

    Ok((None, records))
}

fn add_root(path: &Path, state: &CollectState, discovery: &mut Discovery) -> Option<SessionHeader> {
    let (header, records) = match read_header(path, state) {
        Ok(read) => read,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(error);
            }

            return None;
        }
    };
    let end = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len() as i64,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(format!("cannot read {}: {error}", path.display()));
            }

            return None;
        }
    };
    let Some(header) = header else {
        if records >= 5 {
            discovery.unknown.push(UnknownFormatSession {
                harness: Harness::Omp,
                session: file_name(path),
                version: None,
            });
        }

        return None;
    };
    let over_version = header
        .version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major > OMP_KNOWN_FORMAT);
    if over_version {
        discovery.unknown.push(UnknownFormatSession {
            harness: Harness::Omp,
            session: header.native_id.clone(),
            version: header.version.clone(),
        });
        discovery.unknown_headers.push(header.clone());

        // Still the parent of its children, which follow its scope (D7).
        return Some(header);
    }

    discovery.found.push(Found {
        header: header.clone(),
        source: SourceRef::File(path.to_path_buf()),
        end,
    });

    Some(header)
}

fn add_child(
    path: &Path,
    root_stem: &str,
    roots: &HashMap<String, SessionHeader>,
    state: &CollectState,
    discovery: &mut Discovery,
) {
    let (header, _) = match read_header(path, state) {
        Ok(read) => read,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(error);
            }

            return;
        }
    };
    let Some(mut header) = header else {
        return;
    };
    let end = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len() as i64,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(format!("cannot read {}: {error}", path.display()));
            }

            return;
        }
    };
    header.child = true;
    header.parent = roots.get(root_stem).map(|root| root.native_id.clone());
    let over_version = header
        .version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major > OMP_KNOWN_FORMAT);
    if over_version {
        discovery.unknown.push(UnknownFormatSession {
            harness: Harness::Omp,
            session: header.native_id.clone(),
            version: header.version.clone(),
        });
        discovery.unknown_headers.push(header);

        return;
    }

    discovery.found.push(Found {
        header,
        source: SourceRef::File(path.to_path_buf()),
        end,
    });
}

pub fn read_turns(source: &SourceRef, from: i64, child: bool) -> Result<TurnsRead, String> {
    let SourceRef::File(path) = source else {
        return Err("the omp reader reads files".to_string());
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
        let parsed: OmpLine = match reader.parse(&line) {
            Ok(parsed) => parsed,
            Err(_) => {
                let newer = reader.parse::<OmpVersion>(&line).ok().and_then(|envelope| {
                    envelope.version.filter(|version| {
                        envelope.kind.as_deref() == Some("session") && *version > OMP_KNOWN_FORMAT
                    })
                });
                if let Some(version) = newer {
                    read.unknown_version = Some(version.to_string());
                    read.end = line_start;

                    break;
                }
                read.malformed += 1;
                read.end = line_end;

                continue;
            }
        };
        if parsed.kind == "session"
            && parsed
                .version
                .is_some_and(|version| version > OMP_KNOWN_FORMAT)
        {
            read.unknown_version = parsed.version.map(|version| version.to_string());
            read.end = line_start;

            break;
        }
        read.end = line_end;
        if parsed.kind != "message" {
            continue;
        }
        let Some(message) = parsed.message else {
            read.malformed += 1;

            continue;
        };
        let Some(role) = message.role.as_deref() else {
            read.malformed += 1;

            continue;
        };
        let at = message
            .timestamp
            .and_then(timestamp_from_millis)
            .or_else(|| parsed.timestamp.as_deref().and_then(parse_timestamp));
        let mut turns = Vec::new();
        let mut calls = Vec::new();
        let reads_content = matches!(role, "user" | "assistant" | "toolResult");
        if reads_content && message.content.is_none() {
            read.malformed += 1;
        }

        match role {
            "user" => {
                if let Some(text) = message.content.as_ref().and_then(content_text) {
                    let typed = matches!(message.attribution.as_deref(), None | Some("user"));
                    let author = if typed && !child {
                        Author::User
                    } else {
                        Author::Assistant
                    };
                    if let Some(turn) = make_turn(author, at, text) {
                        turns.push(turn);
                    }
                }
            }
            "assistant" => {
                if let Some(content) = &message.content {
                    if let Some(text) = &content.text
                        && let Some(turn) = make_turn(Author::Assistant, at, text.clone())
                    {
                        turns.push(turn);
                    }
                    for block in &content.blocks {
                        match block.kind.as_deref() {
                            Some("text") => {
                                if let Some(text) = &block.text
                                    && let Some(turn) =
                                        make_turn(Author::Assistant, at, text.clone())
                                {
                                    turns.push(turn);
                                }
                            }
                            Some("toolCall") => {
                                if let Some(text) =
                                    tool_text(block.name.as_deref(), block.arguments.as_ref())
                                    && let Some(turn) = make_turn(Author::Tool, at, text)
                                {
                                    turns.push(turn);
                                }
                                if let Some(arguments) = block.arguments.as_ref() {
                                    let candidates = touched::input_candidates(arguments);
                                    if !candidates.is_empty() {
                                        calls.push(ToolCall {
                                            turn: turns.len() - 1,
                                            candidates,
                                        });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "toolResult" => {
                if let Some(text) = message.content.as_ref().and_then(content_text)
                    && let Some(turn) = make_turn(Author::Tool, at, text)
                {
                    turns.push(turn);
                }
            }
            _ => {}
        }

        chunk_turns += turns.len();
        let message_key = parsed
            .id
            .clone()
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

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use serde_json::{Value, json};

    use super::*;
    use crate::collect::state::CollectState;
    use crate::model::Author;

    fn write_lines(path: &Path, lines: &[Value]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut file = std::fs::File::create(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn session(id: &str, cwd: &str) -> Value {
        json!({
            "type": "session",
            "version": 3,
            "id": id,
            "cwd": cwd,
            "timestamp": "2026-12-01T10:00:00Z"
        })
    }

    fn message(id: &str, role: &str, content: Value) -> Value {
        json!({
            "type": "message",
            "id": id,
            "timestamp": "2026-12-01T10:00:01Z",
            "message": {"role": role, "content": content}
        })
    }

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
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
    fn turns_in_order_with_tool_calls_and_results() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        write_lines(
            &path,
            &[
                json!({"type":"title","v":1,"title":"T"}),
                session("o1", "/work/widgets"),
                message("m1", "user", json!([{"type":"text","text":"hi"}])),
                message(
                    "m2",
                    "assistant",
                    json!([
                        {"type":"thinking","thinking":"secret"},
                        {"type":"text","text":"hello"},
                        {"type":"toolCall","id":"t1","name":"Bash","arguments":{"command":"ls"}}
                    ]),
                ),
                message(
                    "m3",
                    "toolResult",
                    json!([{"type":"text","text":"a.txt"},{"type":"image","source":{}}]),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "hi".to_string()),
                (Author::Assistant, "hello".to_string()),
                (Author::Tool, "Bash {\"command\":\"ls\"}".to_string()),
                (Author::Tool, "a.txt".to_string()),
            ]
        );
    }

    #[test]
    fn agent_attribution_is_assistant() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        let mut injected = message("m2", "user", json!([{"type":"text","text":"agent wrote"}]));
        injected["message"]["attribution"] = json!("agent");
        write_lines(&path, &[session("o1", "/work/widgets"), injected]);

        let read = read(&path, 0, false);

        assert_eq!(
            turns(&read),
            vec![(Author::Assistant, "agent wrote".to_string())]
        );
    }

    #[test]
    fn unknown_attribution_is_not_user() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        let mut typed = message("m1", "user", json!([{"type":"text","text":"typed"}]));
        typed["message"]["attribution"] = json!("user");
        let mut other = message("m2", "user", json!([{"type":"text","text":"from a hook"}]));
        other["message"]["attribution"] = json!("hook");
        write_lines(&path, &[session("o1", "/work/widgets"), typed, other]);

        let read = read(&path, 0, false);

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "typed".to_string()),
                (Author::Assistant, "from a hook".to_string())
            ]
        );
    }

    #[test]
    fn custom_messages_and_other_roles_are_skipped() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        write_lines(
            &path,
            &[
                session("o1", "/work/widgets"),
                json!({"type":"custom","customType":"x"}),
                json!({"type":"custom_message","attribution":"agent","display":true}),
                json!({"type":"model_change","model":"m"}),
                json!({"type":"model_usage"}),
                message("m1", "developer", json!([{"type":"text","text":"dev"}])),
                message("m2", "user", json!([{"type":"text","text":"mine"}])),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(turns(&read), vec![(Author::User, "mine".to_string())]);
    }

    #[test]
    fn message_ms_timestamp_is_used() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        let mut line = message("m1", "user", json!([{"type":"text","text":"hi"}]));
        let expected = "2026-12-01T10:00:01Z";
        line["message"]["timestamp"] = json!(
            expected
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond()
        );
        write_lines(&path, &[session("o1", "/work/widgets"), line]);

        let read = read(&path, 0, false);

        assert_eq!(read.records[0].turns[0].at, Some(expected.parse().unwrap()));
    }

    #[test]
    fn child_file_has_own_id_and_root_parent() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let encoded = root.join("-work-widgets");
        let root_file = encoded.join("2026_x.jsonl");
        write_lines(&root_file, &[session("root1", "/work/widgets")]);
        let child = encoded.join("2026_x/Agent.jsonl");
        write_lines(
            &child,
            &[
                session("child1", "/work/widgets"),
                message("m1", "user", json!([{"type":"text","text":"prompt"}])),
            ],
        );

        let mut state = CollectState::open_in_memory().unwrap();
        let discovery = discover(&root, &mut state, &mut |_| {});

        assert_eq!(discovery.found.len(), 2);
        let child = discovery
            .found
            .iter()
            .find(|found| found.header.child)
            .expect("the child is found");
        assert_eq!(child.header.native_id, "child1");
        assert_eq!(child.header.parent.as_deref(), Some("root1"));
        assert_eq!(
            turns(&read_turns(&SourceRef::File(child_path(&discovery)), 0, true).unwrap()),
            vec![(Author::Assistant, "prompt".to_string())]
        );
    }

    #[test]
    fn child_of_a_dotted_root_name_finds_its_parent() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let encoded = root.join("-work-widgets");
        let root_file = encoded.join("2026-12-01T10-00-00.123Z_root1.jsonl");
        write_lines(&root_file, &[session("root1", "/work/widgets")]);
        let child = encoded.join("2026-12-01T10-00-00.123Z_root1/Agent.jsonl");
        write_lines(&child, &[session("child1", "/work/widgets")]);

        let mut state = CollectState::open_in_memory().unwrap();
        let discovery = discover(&root, &mut state, &mut |_| {});

        let child = discovery
            .found
            .iter()
            .find(|found| found.header.child)
            .expect("the child is found");
        assert_eq!(child.header.parent.as_deref(), Some("root1"));
    }

    #[test]
    fn discover_reports_sessions_found_so_far() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let encoded = root.join("-work-widgets");
        let mut newer = session("root1", "/work/widgets");
        newer["version"] = json!(4);
        write_lines(&encoded.join("2026_x.jsonl"), &[newer]);
        write_lines(
            &encoded.join("2026_x/Agent.jsonl"),
            &[session("child1", "/work/widgets")],
        );
        let mut state = CollectState::open_in_memory().unwrap();
        let mut counts = Vec::new();

        let discovery = discover(&root, &mut state, &mut |count| counts.push(count));

        assert_eq!(counts, vec![1, 2]);
        assert_eq!(counts.last().copied(), Some(discovery.sessions()));
        assert_eq!(discovery.sessions(), 2);
    }

    #[test]
    fn unknown_format_root_is_still_the_parent_of_its_child() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let encoded = root.join("-work-widgets");
        let mut newer = session("root1", "/work/widgets");
        newer["version"] = json!(4);
        write_lines(&encoded.join("2026_x.jsonl"), &[newer]);
        write_lines(
            &encoded.join("2026_x/Agent.jsonl"),
            &[session("child1", "/work/widgets")],
        );

        let mut state = CollectState::open_in_memory().unwrap();
        let discovery = discover(&root, &mut state, &mut |_| {});

        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown_headers[0].native_id, "root1");
        let child = discovery
            .found
            .iter()
            .find(|found| found.header.child)
            .expect("the child is found");
        assert_eq!(child.header.parent.as_deref(), Some("root1"));
    }

    fn child_path(discovery: &crate::collect::Discovery) -> std::path::PathBuf {
        discovery
            .found
            .iter()
            .find(|found| found.header.child)
            .and_then(|found| match &found.source {
                crate::collect::SourceRef::File(path) => Some(path.clone()),
                crate::collect::SourceRef::OpenCode { .. } => None,
            })
            .expect("a child file")
    }

    #[test]
    fn changes_file_is_not_a_session() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let encoded = root.join("-work-widgets");
        write_lines(
            &encoded.join("2026_x.jsonl"),
            &[session("o1", "/work/widgets")],
        );
        write_lines(
            &encoded.join("2026_x/changes.jsonl"),
            &[
                json!({"type":"change"}),
                json!({"type":"change"}),
                json!({"type":"change"}),
                json!({"type":"change"}),
                json!({"type":"change"}),
            ],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert_eq!(discovery.found.len(), 1);
        assert!(discovery.unknown.is_empty());
    }

    #[test]
    fn root_file_without_session_record_is_unknown_format() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let path = root.join("-work-widgets/2026_x.jsonl");
        write_lines(
            &path,
            &[
                json!({"type":"title","v":1}),
                json!({"type":"change"}),
                json!({"type":"change"}),
                json!({"type":"change"}),
                json!({"type":"change"}),
            ],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "2026_x.jsonl");
    }

    #[test]
    fn format_version_4_is_unknown_format() {
        let temp = temp();
        let root = temp.path().join("sessions");
        let path = root.join("-work-widgets/2026_x.jsonl");
        let mut header = session("o1", "/work/widgets");
        header["version"] = json!(4);
        write_lines(&path, &[header]);
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&root, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "o1");
        assert_eq!(discovery.unknown[0].version.as_deref(), Some("4"));
    }

    #[test]
    fn tool_call_arguments_give_call_candidates() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        write_lines(
            &path,
            &[
                session("o1", "/work/widgets"),
                message("m1", "user", json!([{"type":"text","text":"hi"}])),
                message(
                    "m2",
                    "assistant",
                    json!([
                        {"type":"text","text":"hello"},
                        {"type":"toolCall","id":"t1","name":"Read","arguments":{"file_path":"/abs/a/x.rs"}},
                        {"type":"toolCall","id":"t2","name":"Bash","arguments":{"command":"cd ../c && make"}}
                    ]),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(
            read.records[1].calls,
            vec![
                ToolCall {
                    turn: 1,
                    candidates: vec!["/abs/a/x.rs".to_string()],
                },
                ToolCall {
                    turn: 2,
                    candidates: vec!["../c".to_string()],
                },
            ]
        );
    }

    #[test]
    fn tool_results_and_text_give_no_calls() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/2026_x/o1.jsonl");
        write_lines(
            &path,
            &[
                session("o1", "/work/widgets"),
                message("m1", "user", json!([{"type":"text","text":"see /abs/x"}])),
                message(
                    "m2",
                    "toolResult",
                    json!([{"type":"text","text":"{\"file_path\": \"/abs/x\"}"}]),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert!(read.records.iter().all(|record| record.calls.is_empty()));
    }
}
