use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::jsonl::JsonlReader;
use super::state::CollectState;
use super::touched;
use super::{
    ContentValue, Discovery, Found, IN_MEMORY_LINE, READ_CHUNK_TURNS, SessionHeader, SourceRecord,
    SourceRef, ToolCall, TurnsRead, content_text, major_version, make_turn, parse_timestamp,
    tool_text,
};
use crate::api::UnknownFormatSession;
use crate::model::{Author, Harness};

pub const CLAUDE_KNOWN_MAJOR: i64 = 2;

#[derive(Debug, Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    uuid: Option<String>,
    #[serde(rename = "isMeta", default)]
    is_meta: bool,
    #[serde(rename = "isCompactSummary", default)]
    is_compact_summary: bool,
    #[serde(default)]
    message: Option<ClaudeMessage>,
}

/// Only the version of a line, read when the whole line does not parse: a newer
/// version may have changed the shape, and must stop the read rather than be
/// skipped as malformed (D8).
#[derive(Debug, Deserialize)]
struct ClaudeVersion {
    #[serde(default)]
    version: Option<String>,
}

fn newer_version(version: Option<&str>) -> Option<String> {
    let version = version?;
    if major_version(version)? > CLAUDE_KNOWN_MAJOR {
        return Some(version.to_string());
    }

    None
}

#[derive(Debug, Deserialize)]
struct ClaudeMessage {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    content: Option<ContentValue>,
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
    for encoded in encoded_dirs {
        let files = match child_files(&encoded) {
            Ok(files) => files,
            Err(error) => {
                note_error(&mut discovery, &encoded, error);

                Vec::new()
            }
        };
        for file in files {
            if is_jsonl(&file) {
                add_session(&file, false, None, None, state, &mut discovery);
                on_session(discovery.sessions());
            }
        }

        let subdirs = match child_dirs(&encoded) {
            Ok(subdirs) => subdirs,
            Err(error) => {
                note_error(&mut discovery, &encoded, error);

                continue;
            }
        };
        for sid_dir in subdirs {
            let subagents = sid_dir.join("subagents");
            if !subagents.is_dir() {
                continue;
            }
            let Some(sid) = sid_dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            let files = match child_files(&subagents) {
                Ok(files) => files,
                Err(error) => {
                    note_error(&mut discovery, &subagents, error);

                    continue;
                }
            };
            for file in files {
                if !is_jsonl(&file) {
                    continue;
                }
                let Some(stem) = file
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                add_session(
                    &file,
                    true,
                    Some(sid.clone()),
                    Some(format!("{sid}/{stem}")),
                    state,
                    &mut discovery,
                );
                on_session(discovery.sessions());
            }
        }
    }

    discovery
}

/// Keeps the first I/O error of a discovery as the harness error, so the run is
/// `partial`. A directory removed since it was listed is not an error.
pub(crate) fn note_error(discovery: &mut Discovery, path: &Path, error: std::io::Error) {
    if error.kind() == std::io::ErrorKind::NotFound || discovery.error.is_some() {
        return;
    }

    discovery.error = Some(format!("cannot read {}: {error}", path.display()));
}

fn add_session(
    path: &Path,
    child: bool,
    parent: Option<String>,
    native_id: Option<String>,
    state: &CollectState,
    discovery: &mut Discovery,
) {
    let header = match read_header(path, state) {
        Ok(Some(header)) => header,
        Ok(None) => return,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(error);
            }

            return;
        }
    };
    let mut header = header;
    if child {
        header.child = true;
        header.parent = parent;
        if let Some(native_id) = native_id {
            header.native_id = native_id;
        }
    }
    let end = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len() as i64,
        Err(error) => {
            if discovery.error.is_none() {
                discovery.error = Some(format!("cannot read {}: {error}", path.display()));
            }

            return;
        }
    };
    let over_version = header
        .version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major > CLAUDE_KNOWN_MAJOR);
    if over_version {
        discovery.unknown.push(UnknownFormatSession {
            harness: Harness::Claude,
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

fn read_header(path: &Path, state: &CollectState) -> Result<Option<SessionHeader>, String> {
    if let Some(header) = state.cached_header(path) {
        return Ok(Some(header));
    }
    let mut reader = JsonlReader::open(path, 0, IN_MEMORY_LINE)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    while let Some(line) = reader
        .next_line()
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
    {
        let parsed: ClaudeLine = match reader.parse(&line) {
            Ok(parsed) => parsed,
            Err(_) => continue,
        };
        if parsed.kind != "user" && parsed.kind != "assistant" {
            continue;
        }
        let (Some(session_id), Some(cwd), Some(timestamp)) =
            (&parsed.session_id, &parsed.cwd, &parsed.timestamp)
        else {
            continue;
        };
        let Some(started_at) = parse_timestamp(timestamp) else {
            continue;
        };
        let header = SessionHeader {
            harness: Harness::Claude,
            native_id: session_id.clone(),
            parent: None,
            cwd: cwd.clone(),
            started_at,
            version: parsed.version.clone(),
            repo_hint: None,
            child: false,
        };
        let known = header
            .version
            .as_deref()
            .and_then(major_version)
            .is_none_or(|major| major <= CLAUDE_KNOWN_MAJOR);
        if known {
            state.cache_header(path, &header);
        }

        return Ok(Some(header));
    }

    Ok(None)
}

pub fn read_turns(source: &SourceRef, from: i64, child: bool) -> Result<TurnsRead, String> {
    read_with_limit(source, from, child, IN_MEMORY_LINE)
}

pub(crate) fn read_with_limit(
    source: &SourceRef,
    from: i64,
    child: bool,
    in_memory: u64,
) -> Result<TurnsRead, String> {
    let SourceRef::File(path) = source else {
        return Err("the claude reader reads files".to_string());
    };
    let start = from.max(0) as u64;
    let mut reader = JsonlReader::open(path, start, in_memory)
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
        let parsed: ClaudeLine = match reader.parse(&line) {
            Ok(parsed) => parsed,
            Err(_) => {
                let version = reader
                    .parse::<ClaudeVersion>(&line)
                    .ok()
                    .and_then(|envelope| newer_version(envelope.version.as_deref()));
                if let Some(version) = version {
                    read.unknown_version = Some(version);
                    read.end = line_start;

                    break;
                }
                read.malformed += 1;
                read.end = line_end;

                continue;
            }
        };
        if let Some(version) = newer_version(parsed.version.as_deref()) {
            read.unknown_version = Some(version);
            read.end = line_start;

            break;
        }
        read.end = line_end;
        if parsed.kind != "user" && parsed.kind != "assistant" {
            continue;
        }
        if parsed.is_meta || parsed.is_compact_summary {
            continue;
        }
        let kind = parsed.kind.clone();
        let uuid = parsed.uuid.clone();
        let at = parsed.timestamp.as_deref().and_then(parse_timestamp);
        let Some(message) = parsed.message else {
            read.malformed += 1;

            continue;
        };
        let Some(content) = message.content else {
            read.malformed += 1;

            continue;
        };
        let message_key = match kind.as_str() {
            "assistant" => message.id.clone().or_else(|| uuid.clone()),
            _ => uuid.clone(),
        }
        .unwrap_or_else(|| format!("line:{line_end}"));

        let mut turns = Vec::new();
        let mut calls = Vec::new();
        if let Some(text) = content.text {
            let author = text_author(&kind, &text, child);
            if let Some(turn) = make_turn(author, at, text) {
                turns.push(turn);
            }
        } else {
            for block in &content.blocks {
                match block.kind.as_deref() {
                    Some("text") => {
                        if let Some(text) = &block.text {
                            let author = text_author(&kind, text, child);
                            if let Some(turn) = make_turn(author, at, text.clone()) {
                                turns.push(turn);
                            }
                        }
                    }
                    Some("tool_use") => {
                        if let Some(text) = tool_text(block.name.as_deref(), block.input.as_ref())
                            && let Some(turn) = make_turn(Author::Tool, at, text)
                        {
                            turns.push(turn);
                        }
                        if let Some(input) = block.input.as_ref() {
                            let candidates = touched::input_candidates(input);
                            if !candidates.is_empty() {
                                calls.push(ToolCall {
                                    turn: turns.len() - 1,
                                    candidates,
                                });
                            }
                        }
                    }
                    Some("tool_result") => {
                        if let Some(text) = block.content.as_ref().and_then(content_text)
                            && let Some(turn) = make_turn(Author::Tool, at, text)
                        {
                            turns.push(turn);
                        }
                    }
                    _ => {}
                }
            }
        }

        chunk_turns += turns.len();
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

fn text_author(kind: &str, text: &str, child: bool) -> Author {
    if kind == "assistant" {
        return Author::Assistant;
    }
    const OUTPUT_TAGS: [&str; 8] = [
        "<task-notification>",
        "<local-command-stdout>",
        "<local-command-stderr>",
        "<local-command-caveat>",
        "<bash-stdout>",
        "<bash-stderr>",
        "<system-reminder>",
        "<artifact-content-authored-by-others>",
    ];
    if OUTPUT_TAGS.iter().any(|tag| text.starts_with(tag)) {
        return Author::Tool;
    }
    if child {
        Author::Assistant
    } else {
        Author::User
    }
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

    fn append_lines(path: &Path, lines: &[Value]) {
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn conversation(kind: &str, uuid: &str, ts: &str, content: Value) -> Value {
        json!({
            "type": kind,
            "sessionId": "s1",
            "cwd": "/work/widgets",
            "timestamp": ts,
            "version": "2.1.337",
            "uuid": uuid,
            "isSidechain": false,
            "message": {"role": kind, "content": content}
        })
    }

    fn user(uuid: &str, ts: &str, content: Value) -> Value {
        conversation("user", uuid, ts, content)
    }

    fn assistant(uuid: &str, ts: &str, content: Value) -> Value {
        conversation("assistant", uuid, ts, content)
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
    fn root_session_turns_in_order_with_authors() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/s1.jsonl");
        write_lines(
            &path,
            &[
                json!({"type":"permission-mode","permissionMode":"default","sessionId":"s1"}),
                json!({"type":"api-request-route","credential":"fixture-credential-zq9"}),
                user("u1", "2026-12-01T10:00:01Z", json!("hi")),
                assistant(
                    "a1",
                    "2026-12-01T10:00:02Z",
                    json!([{"type":"thinking","thinking":"","signature":"s"}]),
                ),
                assistant(
                    "a1",
                    "2026-12-01T10:00:03Z",
                    json!([{"type":"text","text":"hello"}]),
                ),
                assistant(
                    "a1",
                    "2026-12-01T10:00:04Z",
                    json!([{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]),
                ),
                user(
                    "u2",
                    "2026-12-01T10:00:05Z",
                    json!([{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]),
                ),
                user(
                    "u3",
                    "2026-12-01T10:00:06Z",
                    json!("<task-notification>done</task-notification>"),
                ),
                json!({
                    "type":"user","sessionId":"s1","cwd":"/work/widgets",
                    "timestamp":"2026-12-01T10:00:07Z","version":"2.1.337","uuid":"u4",
                    "isMeta":true,"message":{"role":"user","content":"injected meta"}
                }),
                json!({
                    "type":"user","sessionId":"s1","cwd":"/work/widgets",
                    "timestamp":"2026-12-01T10:00:08Z","version":"2.1.337","uuid":"u5",
                    "isCompactSummary":true,"message":{"role":"user","content":"summary"}
                }),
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
                (
                    Author::Tool,
                    "<task-notification>done</task-notification>".to_string()
                ),
            ]
        );
        assert_eq!(read.malformed, 0);
        for (_, text) in turns(&read) {
            assert!(!text.contains("fixture-credential-zq9"));
        }
    }

    #[test]
    fn header_is_the_first_conversation_line() {
        let temp = temp();
        let projects = temp.path().join("projects");
        write_lines(
            &projects.join("-work-widgets/s1.jsonl"),
            &[
                json!({"type":"permission-mode","permissionMode":"default"}),
                user("u1", "2026-12-01T10:00:01Z", json!("hi")),
            ],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&projects, &mut state, &mut |_| {});

        assert!(discovery.installed);
        assert_eq!(discovery.found.len(), 1);
        let header = &discovery.found[0].header;
        assert_eq!(header.harness, crate::model::Harness::Claude);
        assert_eq!(header.native_id, "s1");
        assert_eq!(header.cwd, "/work/widgets");
        assert_eq!(header.started_at, "2026-12-01T10:00:01Z".parse().unwrap());
        assert_eq!(header.version.as_deref(), Some("2.1.337"));
        assert!(!header.child);
    }

    #[test]
    fn subagent_is_a_child_with_assistant_prompts() {
        let temp = temp();
        let projects = temp.path().join("projects");
        write_lines(
            &projects.join("-work-widgets/s1.jsonl"),
            &[user("u1", "2026-12-01T10:00:01Z", json!("hi"))],
        );
        let child = projects.join("-work-widgets/s1/subagents/agent-x.jsonl");
        write_lines(
            &child,
            &[json!({
                "type":"user","sessionId":"s1","cwd":"/work/widgets",
                "timestamp":"2026-12-01T10:00:02Z","version":"2.1.337","uuid":"c1",
                "isSidechain":true,"message":{"role":"user","content":"do the thing"}
            })],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&projects, &mut state, &mut |_| {});

        let found = discovery
            .found
            .iter()
            .find(|found| found.header.child)
            .expect("the subagent is found");
        assert_eq!(found.header.native_id, "s1/agent-x");
        assert_eq!(found.header.parent.as_deref(), Some("s1"));
        assert_eq!(
            turns(&read(&child, 0, true)),
            vec![(Author::Assistant, "do the thing".to_string())]
        );
    }

    #[test]
    fn discover_reports_sessions_found_so_far() {
        let temp = temp();
        let projects = temp.path().join("projects");
        write_lines(
            &projects.join("-work-widgets/s1.jsonl"),
            &[user("u1", "2026-12-01T10:00:01Z", json!("hi"))],
        );
        write_lines(
            &projects.join("-work-widgets/s1/subagents/agent-x.jsonl"),
            &[json!({
                "type":"user","sessionId":"s1","cwd":"/work/widgets",
                "timestamp":"2026-12-01T10:00:02Z","version":"2.1.337","uuid":"c1",
                "isSidechain":true,"message":{"role":"user","content":"do the thing"}
            })],
        );
        let mut state = CollectState::open_in_memory().unwrap();
        let mut counts = Vec::new();

        let discovery = discover(&projects, &mut state, &mut |count| counts.push(count));

        assert_eq!(counts, vec![1, 2]);
        assert_eq!(counts.last().copied(), Some(discovery.sessions()));
        assert_eq!(discovery.sessions(), 2);
    }

    #[test]
    fn discovery_finds_roots_and_subagents_only() {
        let temp = temp();
        let projects = temp.path().join("projects");
        let encoded = projects.join("-work-widgets");
        write_lines(
            &encoded.join("s1.jsonl"),
            &[user("u1", "2026-12-01T10:00:01Z", json!("hi"))],
        );
        write_lines(
            &encoded.join("s1/subagents/agent-x.jsonl"),
            &[user("u1", "2026-12-01T10:00:02Z", json!("child"))],
        );
        std::fs::create_dir_all(encoded.join("memory")).unwrap();
        std::fs::write(encoded.join("memory/MEMORY.md"), "notes").unwrap();
        std::fs::write(encoded.join("s1.meta.json"), "{}").unwrap();
        std::fs::create_dir_all(encoded.join("tool-results")).unwrap();
        std::fs::write(encoded.join("tool-results/t.jsonl"), "{}\n").unwrap();
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&projects, &mut state, &mut |_| {});

        let mut ids: Vec<&str> = discovery
            .found
            .iter()
            .map(|found| found.header.native_id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, ["s1", "s1/agent-x"]);
    }

    #[test]
    fn file_without_conversation_lines_is_not_a_session_yet() {
        let temp = temp();
        let projects = temp.path().join("projects");
        write_lines(
            &projects.join("-work-widgets/s1.jsonl"),
            &[json!({"type":"permission-mode","permissionMode":"default"})],
        );
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&projects, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert!(discovery.unknown.is_empty());
    }

    #[test]
    fn major_version_3_is_unknown_format() {
        let temp = temp();
        let projects = temp.path().join("projects");
        let mut line = user("u1", "2026-12-01T10:00:01Z", json!("hi"));
        line["version"] = json!("3.0.0");
        write_lines(&projects.join("-work-widgets/s1.jsonl"), &[line]);
        let mut state = CollectState::open_in_memory().unwrap();

        let discovery = discover(&projects, &mut state, &mut |_| {});

        assert!(discovery.found.is_empty());
        assert_eq!(discovery.unknown.len(), 1);
        assert_eq!(discovery.unknown[0].session, "s1");
        assert_eq!(discovery.unknown[0].version.as_deref(), Some("3.0.0"));
    }

    #[test]
    fn malformed_line_is_counted_and_skipped() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = String::new();
        text.push_str(&user("u1", "2026-12-01T10:00:01Z", json!("hi")).to_string());
        text.push('\n');
        text.push_str("{not json\n");
        text.push_str(&user("u2", "2026-12-01T10:00:02Z", json!("again")).to_string());
        text.push('\n');
        std::fs::write(&path, text).unwrap();

        let read = read(&path, 0, false);

        assert_eq!(read.malformed, 1);
        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "hi".to_string()),
                (Author::User, "again".to_string())
            ]
        );
    }

    #[test]
    fn turn_time_is_rounded_and_missing_time_is_unknown() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        write_lines(
            &path,
            &[
                user("u1", "2026-12-01T10:00:01.700Z", json!("hi")),
                json!({
                    "type":"user","sessionId":"s1","cwd":"/work/widgets","version":"2.1.337",
                    "uuid":"u2","message":{"role":"user","content":"no time"}
                }),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(
            read.records[0].turns[0].at,
            Some("2026-12-01T10:00:02Z".parse().unwrap())
        );
        assert_eq!(read.records[1].turns[0].at, None);
    }

    #[test]
    fn assistant_lines_of_one_message_share_its_key() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        let mut first = assistant(
            "a1",
            "2026-12-01T10:00:01Z",
            json!([{"type":"text","text":"one"}]),
        );
        first["message"]["id"] = json!("m1");
        let mut second = assistant(
            "a2",
            "2026-12-01T10:00:02Z",
            json!([{"type":"text","text":"two"}]),
        );
        second["message"]["id"] = json!("m1");
        let mut thinking = assistant(
            "a3",
            "2026-12-01T10:00:03Z",
            json!([{"type":"thinking","thinking":"","signature":"s"}]),
        );
        thinking["message"]["id"] = json!("m1");
        write_lines(
            &path,
            &[
                first,
                second,
                thinking,
                user("u1", "2026-12-01T10:00:04Z", json!("mine")),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(read.records.len(), 4);
        assert_eq!(read.records[0].message, "m1");
        assert_eq!(read.records[1].message, "m1");
        assert_eq!(read.records[2].message, "m1");
        assert!(read.records[2].turns.is_empty());
        assert_eq!(read.records[3].message, "u1");
    }

    #[test]
    fn user_array_gives_a_turn_per_text_block() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        write_lines(
            &path,
            &[user(
                "u1",
                "2026-12-01T10:00:01Z",
                json!([
                    {"type":"text","text":"one"},
                    {"type":"image","source":{"type":"base64","data":"AAAA"}},
                    {"type":"text","text":"two"}
                ]),
            )],
        );

        let read = read(&path, 0, false);

        assert_eq!(read.records.len(), 1);
        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "one".to_string()),
                (Author::User, "two".to_string())
            ]
        );
    }

    #[test]
    fn read_stops_after_a_chunk() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        let lines: Vec<Value> = (0..2001)
            .map(|index| {
                user(
                    &format!("u{index}"),
                    "2026-12-01T10:00:01Z",
                    json!(format!("turn {index}")),
                )
            })
            .collect();
        write_lines(&path, &lines);

        let first = read(&path, 0, false);
        assert_eq!(first.records.len(), 2000);
        assert!(first.more);
        let second = read(&path, first.end, false);
        assert_eq!(second.records.len(), 1);
        assert!(!second.more);
        assert_eq!(
            turns(&second),
            vec![(Author::User, "turn 2000".to_string())]
        );
    }

    #[test]
    fn large_mixed_line_keeps_its_text() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        let image = "A".repeat(2 * 1024 * 1024);
        write_lines(
            &path,
            &[user(
                "u1",
                "2026-12-01T10:00:01Z",
                json!([
                    {"type":"image","source":{"type":"base64","data":image}},
                    {"type":"text","text":"the text"}
                ]),
            )],
        );

        let read = read_with_limit(&SourceRef::File(path), 0, false, 1024).unwrap();

        assert_eq!(turns(&read), vec![(Author::User, "the text".to_string())]);
    }

    #[test]
    fn newer_version_on_a_later_line_stops_the_read() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        let mut newer = user("u4", "2026-12-01T10:00:04Z", json!("newer"));
        newer["version"] = json!("3.0.0");
        write_lines(
            &path,
            &[
                user("u1", "2026-12-01T10:00:01Z", json!("one")),
                user("u2", "2026-12-01T10:00:02Z", json!("two")),
                user("u3", "2026-12-01T10:00:03Z", json!("three")),
                newer.clone(),
            ],
        );
        let newer_line_start = {
            let text = std::fs::read_to_string(&path).unwrap();
            text.find(&newer.to_string()).unwrap() as i64
        };

        let read = read(&path, 0, false);

        assert_eq!(
            turns(&read),
            vec![
                (Author::User, "one".to_string()),
                (Author::User, "two".to_string()),
                (Author::User, "three".to_string())
            ]
        );
        assert_eq!(read.unknown_version.as_deref(), Some("3.0.0"));
        assert_eq!(read.end, newer_line_start);
    }

    #[test]
    fn newer_version_with_a_changed_shape_stops_the_read() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        // Version 3 changed `message.content` to an object: the line does not
        // parse as version 2, and must stop the read instead of being skipped.
        let mut newer = user("u2", "2026-12-01T10:00:02Z", json!("unused"));
        newer["version"] = json!("3.0.0");
        newer["message"]["content"] = json!({"parts":[{"text":"newer"}]});
        write_lines(
            &path,
            &[
                user("u1", "2026-12-01T10:00:01Z", json!("one")),
                newer.clone(),
            ],
        );
        let newer_line_start = {
            let text = std::fs::read_to_string(&path).unwrap();
            text.find(&newer.to_string()).unwrap() as i64
        };

        let read = read(&path, 0, false);

        assert_eq!(turns(&read), vec![(Author::User, "one".to_string())]);
        assert_eq!(read.unknown_version.as_deref(), Some("3.0.0"));
        assert_eq!(read.end, newer_line_start);
        assert_eq!(read.malformed, 0);
    }

    #[test]
    fn reading_resumes_at_the_saved_offset() {
        let temp = temp();
        let path = temp.path().join("s1.jsonl");
        write_lines(
            &path,
            &[
                user("u1", "2026-12-01T10:00:01Z", json!("one")),
                user("u2", "2026-12-01T10:00:02Z", json!("two")),
            ],
        );
        let first = read(&path, 0, false);
        append_lines(
            &path,
            &[
                user("u3", "2026-12-01T10:00:03Z", json!("three")),
                user("u4", "2026-12-01T10:00:04Z", json!("four")),
            ],
        );

        let second = read(&path, first.end, false);

        assert_eq!(
            turns(&second),
            vec![
                (Author::User, "three".to_string()),
                (Author::User, "four".to_string())
            ]
        );
    }

    #[test]
    fn tool_use_inputs_give_call_candidates() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/s1.jsonl");
        write_lines(
            &path,
            &[
                user("u1", "2026-12-01T10:00:01Z", json!("hi")),
                assistant(
                    "a1",
                    "2026-12-01T10:00:02Z",
                    json!([
                        {"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/abs/a/x.rs"}},
                        {"type":"tool_use","id":"t2","name":"Bash","input":{"command":"cd ../c && make"}}
                    ]),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert_eq!(
            read.records[1].calls,
            vec![
                ToolCall {
                    turn: 0,
                    candidates: vec!["/abs/a/x.rs".to_string()],
                },
                ToolCall {
                    turn: 1,
                    candidates: vec!["../c".to_string()],
                },
            ]
        );
    }

    #[test]
    fn tool_results_and_text_give_no_calls() {
        let temp = temp();
        let path = temp.path().join("-work-widgets/s1.jsonl");
        write_lines(
            &path,
            &[
                user(
                    "u1",
                    "2026-12-01T10:00:01Z",
                    json!([{"type":"tool_result","tool_use_id":"t1","content":"{\"file_path\": \"/abs/x\"}"}]),
                ),
                user("u2", "2026-12-01T10:00:02Z", json!("see /abs/x")),
                assistant(
                    "a1",
                    "2026-12-01T10:00:03Z",
                    json!([{"type":"text","text":"look at /abs/x"}]),
                ),
            ],
        );

        let read = read(&path, 0, false);

        assert!(read.records.iter().all(|record| record.calls.is_empty()));
    }
}
