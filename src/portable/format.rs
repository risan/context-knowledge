use std::collections::HashSet;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::ids;
use crate::model::{self, Action, Change, Link, RecordContent, RecordState, Source, Status};
use crate::store::StoredRecord;

pub const MARKER: &str = "ck-export.toml";
pub const MARKER_TEXT: &str = "# Context Knowledge export. ck import <this directory> rebuilds a ck store from it.\nformat = 1\n";

pub const GIT_ATTRIBUTES: &str = "# Written by ck export: Git stores these files byte for byte.\n* -text -filter -ident -working-tree-encoding\n";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    format: i64,
}

pub fn parse_marker(text: &str) -> Result<(), String> {
    let marker: Marker = toml::from_str(text)
        .map_err(|error| format!("invalid export marker: {}", error.message()))?;
    if marker.format != 1 {
        return Err(format!("unsupported export format {}", marker.format));
    }

    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionHeader {
    id: String,
    version: i64,
    kind: String,
    title: String,
    scope: String,
    status: Status,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_from: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_until: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<Timestamp>,
    updated_at: Timestamp,
    action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_from: Option<i64>,
    #[serde(default)]
    links: Vec<Link>,
    #[serde(default)]
    sources: Vec<Source>,
}

#[derive(Debug)]
pub struct ParsedFile {
    pub id: String,
    pub version: i64,
    pub created_at: Option<Timestamp>,
    pub updated_at: Timestamp,
    pub state: RecordState,
    pub change: Change,
}

fn header_of(record: &StoredRecord, current: bool) -> VersionHeader {
    let StoredRecord {
        id,
        version,
        current_version: _,
        state,
        created_at,
        updated_at,
        change,
    } = record;
    let RecordState {
        content,
        status,
        sources,
        links,
    } = state;
    let RecordContent {
        kind,
        title,
        body: _,
        aliases,
        scope,
        valid_from,
        valid_until,
    } = content;
    let Change {
        action,
        device,
        restored_from,
    } = change;

    VersionHeader {
        id: id.clone(),
        version: *version,
        kind: kind.clone(),
        title: title.clone(),
        scope: scope.clone(),
        status: *status,
        aliases: aliases.clone(),
        valid_from: *valid_from,
        valid_until: *valid_until,
        created_at: current.then_some(*created_at),
        updated_at: *updated_at,
        action: *action,
        device: device.clone(),
        restored_from: *restored_from,
        links: links.clone(),
        sources: sources.clone(),
    }
}

pub fn render(record: &StoredRecord, current: bool) -> Result<String, String> {
    let header = header_of(record, current);
    let header = toml::to_string(&header)
        .map_err(|error| format!("cannot render the record header: {error}"))?;
    let body = &record.state.content.body;

    Ok(format!("+++\n{header}+++\n{body}\n"))
}

fn header_error(error: &toml::de::Error, header: &str) -> String {
    match error.span() {
        Some(span) => {
            let end = span.start.min(header.len());
            let line = 2 + header[..end].matches('\n').count();
            format!("line {line}: {}", error.message())
        }
        None => error.message().to_string(),
    }
}

fn split_document(text: &str) -> Result<(&str, toml::Table, &str), String> {
    let Some(rest) = text.strip_prefix("+++\n") else {
        return Err("the file must start with a +++ line".to_string());
    };
    let mut first_error: Option<String> = None;
    let mut start = 0;
    loop {
        let end = rest[start..].find('\n').map(|index| start + index);
        let line = match end {
            Some(end) => &rest[start..end],
            None => &rest[start..],
        };
        if line == "+++" {
            let prefix = &rest[..start];
            match prefix.parse::<toml::Table>() {
                Ok(table) => {
                    let body = match end {
                        Some(end) => &rest[end + 1..],
                        None => "",
                    };
                    return Ok((prefix, table, body));
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(header_error(&error, prefix));
                    }
                }
            }
        }
        match end {
            Some(end) => start = end + 1,
            None => break,
        }
    }

    match first_error {
        Some(error) => Err(error),
        None => Err("missing the closing +++ line".to_string()),
    }
}

fn unknown_keys(raw: &toml::Table, typed: &toml::Table, path: &str, problems: &mut Vec<String>) {
    for (key, value) in raw {
        let full = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        match typed.get(key) {
            Some(typed_value) => compare_values(value, typed_value, &full, problems),
            None => problems.push(format!("unknown key {full}")),
        }
    }
}

fn compare_values(raw: &toml::Value, typed: &toml::Value, path: &str, problems: &mut Vec<String>) {
    match (raw, typed) {
        (toml::Value::Table(raw), toml::Value::Table(typed)) => {
            unknown_keys(raw, typed, path, problems);
        }
        (toml::Value::Array(raw), toml::Value::Array(typed)) => {
            for (index, value) in raw.iter().enumerate() {
                if let Some(typed_value) = typed.get(index) {
                    let full = format!("{path}[{index}]");
                    compare_values(value, typed_value, &full, problems);
                }
            }
        }
        _ => {}
    }
}

pub fn parse(text: &str) -> Result<ParsedFile, String> {
    let (header_text, raw, body_text) = split_document(text)?;
    let mut header: VersionHeader =
        toml::from_str(header_text).map_err(|error| header_error(&error, header_text))?;

    let typed_value = toml::Value::try_from(&header)
        .map_err(|error| format!("cannot inspect the record header: {error}"))?;
    let typed = typed_value
        .as_table()
        .ok_or_else(|| "the record header is not a table".to_string())?;
    let mut unknown = Vec::new();
    unknown_keys(&raw, typed, "", &mut unknown);
    if let Some(path) = unknown.into_iter().next() {
        return Err(path);
    }

    let body = body_text
        .strip_suffix('\n')
        .unwrap_or(body_text)
        .to_string();
    let content = RecordContent {
        kind: header.kind,
        title: header.title,
        body,
        aliases: header.aliases,
        scope: header.scope,
        valid_from: header.valid_from,
        valid_until: header.valid_until,
    }
    .normalize()
    .map_err(|error| format!("invalid record: {error}"))?;

    if !ids::is_valid_id(&header.id) {
        return Err(format!("invalid id {:?}", header.id));
    }
    if header.version < 1 {
        return Err("version must be at least 1".to_string());
    }
    if let Some(restored) = header.restored_from
        && (restored < 1 || restored >= header.version)
    {
        return Err(format!(
            "restored_from {restored} must be between 1 and {}",
            header.version - 1
        ));
    }

    let mut seen = HashSet::new();
    for link in &mut header.links {
        let link_type = model::validate_link_type(&link.link_type)
            .map_err(|_| format!("invalid link type {:?}", link.link_type))?;
        if !ids::is_valid_id(&link.target) {
            return Err(format!("invalid link target {:?}", link.target));
        }
        if link.target == header.id {
            return Err("links to itself".to_string());
        }
        if !seen.insert((link_type.clone(), link.target.clone())) {
            return Err(format!("duplicate link {link_type} {}", link.target));
        }
        link.link_type = link_type;
    }

    Ok(ParsedFile {
        id: header.id,
        version: header.version,
        created_at: header.created_at,
        updated_at: header.updated_at,
        state: RecordState {
            content,
            status: header.status,
            sources: header.sources,
            links: header.links,
        },
        change: Change {
            action: header.action,
            device: header.device,
            restored_from: header.restored_from,
        },
    })
}

fn scope_segment(segment: &str) -> String {
    let mut text: String = segment
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
                byte as char
            } else {
                '_'
            }
        })
        .collect();
    if text.is_empty() || text.starts_with('.') {
        text.insert(0, '_');
    }
    text.truncate(100);
    if text.ends_with(".md") {
        text.push('_');
    }

    text
}

fn scope_dir(scope: &str) -> PathBuf {
    if scope == "global" {
        return PathBuf::from("global");
    }

    let mut path = PathBuf::from("repos");
    for segment in scope.split('/') {
        path.push(scope_segment(segment));
    }

    path
}

fn record_file_name(title: &str, id: &str) -> String {
    let mut slug = String::new();
    let mut after_dash = false;
    for character in title.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
            after_dash = false;
        } else if !after_dash {
            slug.push('-');
            after_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.len() > 60 { &slug[..60] } else { slug };
    let slug = slug.trim_end_matches('-');

    if slug.is_empty() {
        format!("{id}.md")
    } else {
        format!("{slug}-{id}.md")
    }
}

pub fn record_path(scope: &str, title: &str, id: &str) -> PathBuf {
    PathBuf::from("records")
        .join(scope_dir(scope))
        .join(record_file_name(title, id))
}

pub fn history_path(id: &str, version: i64) -> PathBuf {
    PathBuf::from("history")
        .join(id)
        .join(format!("{version:04}.md"))
}

pub fn id_from_record_file_name(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".md")?;
    let start = stem.len().checked_sub(10)?;
    let id = stem.get(start..)?;
    if !ids::is_valid_id(id) {
        return None;
    }
    if start != 0 && !stem[..start].ends_with('-') {
        return None;
    }

    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Author, Quote};
    use serde::Serialize;
    use std::path::Path;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(kind: &str, title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: kind.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn plain_record(body: &str) -> StoredRecord {
        StoredRecord {
            id: "abcdefghjk".to_string(),
            version: 1,
            current_version: 1,
            state: RecordState::new_from_client(
                content("fact", "Title", body),
                "dev",
                at("2026-12-01T00:00:00Z"),
            ),
            created_at: at("2026-12-01T00:00:00Z"),
            updated_at: at("2026-12-02T00:00:00Z"),
            change: Change {
                action: Action::Add,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        }
    }

    fn plain_record_with_link(body: &str) -> StoredRecord {
        let mut record = plain_record(body);
        record.state.links = vec![Link {
            link_type: "consumes".to_string(),
            target: "0123456789".to_string(),
        }];

        record
    }

    fn test_table<T: Serialize>(value: &T) -> toml::Table {
        let value = toml::Value::try_from(value).unwrap();

        value.as_table().unwrap().clone()
    }

    fn document(header: &VersionHeader, body: &str) -> String {
        format!("+++\n{}+++\n{body}\n", toml::to_string(header).unwrap())
    }

    fn document_from(table: &toml::Table, body: &str) -> String {
        format!("+++\n{}+++\n{body}\n", toml::to_string(table).unwrap())
    }

    #[test]
    fn render_then_parse_round_trips_every_source_kind() {
        let added = at("2026-11-01T00:00:00Z");
        let state = RecordState {
            content: RecordContent {
                kind: "decision".to_string(),
                title: "Kafka retention".to_string(),
                body: "body\nwith a second line".to_string(),
                aliases: vec!["retention".to_string(), "seven days".to_string()],
                scope: "github.com/acme/api".to_string(),
                valid_from: Some(at("2026-11-01T00:00:00Z")),
                valid_until: Some(at("2026-11-30T00:00:00Z")),
            },
            status: Status::Confirmed,
            sources: vec![
                Source::Client {
                    device: "laptop".to_string(),
                    added_at: added,
                },
                Source::Owner {
                    note: None,
                    added_at: added,
                },
                Source::Owner {
                    note: Some("checked".to_string()),
                    added_at: added,
                },
                Source::Session {
                    harness: "claude".to_string(),
                    session: "s-1".to_string(),
                    quotes: vec![
                        Quote {
                            author: Author::User,
                            at: Some(added),
                            text: "we keep seven days".to_string(),
                        },
                        Quote {
                            author: Author::Assistant,
                            at: None,
                            text: "noted".to_string(),
                        },
                    ],
                    added_at: added,
                },
                Source::RepoCheck {
                    repo: "github.com/acme/api".to_string(),
                    commit: "0123abc".to_string(),
                    paths: Vec::new(),
                    result: "pass".to_string(),
                    added_at: added,
                },
            ],
            links: vec![Link {
                link_type: "consumes".to_string(),
                target: "0123456789".to_string(),
            }],
        };
        let change = Change {
            action: Action::Restore,
            device: Some("laptop".to_string()),
            restored_from: Some(2),
        };
        let record = StoredRecord {
            id: "abcdefghjk".to_string(),
            version: 3,
            current_version: 3,
            state: state.clone(),
            created_at: added,
            updated_at: at("2026-12-02T00:00:00Z"),
            change: change.clone(),
        };

        let text = render(&record, true).unwrap();
        let parsed = parse(&text).unwrap();

        assert_eq!(parsed.id, record.id);
        assert_eq!(parsed.version, 3);
        assert_eq!(parsed.created_at, Some(record.created_at));
        assert_eq!(parsed.updated_at, record.updated_at);
        assert_eq!(parsed.state, state);
        assert_eq!(parsed.change, change);
    }

    #[test]
    fn quoted_fence_line_stays_in_the_header() {
        let added = at("2026-11-01T00:00:00Z");
        let mut record = plain_record("body");
        record.state.sources = vec![
            Source::Session {
                harness: "claude".to_string(),
                session: "s-1".to_string(),
                quotes: vec![Quote {
                    author: Author::User,
                    at: Some(added),
                    text: "we keep 7 days\n+++\nreally".to_string(),
                }],
                added_at: added,
            },
            Source::Owner {
                note: Some("a\n+++\nb".to_string()),
                added_at: added,
            },
        ];

        let text = render(&record, true).unwrap();
        let fences: Vec<&str> = text.lines().filter(|line| *line == "+++").collect();

        assert!(fences.len() >= 4, "raw fences: {fences:?}");
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed.state, record.state);
    }

    #[test]
    fn body_round_trips_edge_cases() {
        for body in [
            "",
            "\nstarts blank",
            "a\n+++\nb",
            "---\nx",
            "tab\tand  spaces",
        ] {
            let record = plain_record(body);

            let text = render(&record, true).unwrap();
            let parsed = parse(&text).unwrap();

            assert_eq!(parsed.state.content.body, body, "body {body:?}");
        }
    }

    #[test]
    fn render_is_deterministic_and_omits_none() {
        let record = plain_record("body");
        let first = render(&record, false).unwrap();
        let second = render(&record, false).unwrap();

        assert_eq!(first, second);
        assert!(!first.lines().any(|line| line.starts_with("created_at =")));
        assert!(!first.lines().any(|line| line.starts_with("valid_until =")));
        assert!(
            !first
                .lines()
                .any(|line| line.starts_with("restored_from ="))
        );

        let mut without_device = plain_record("body");
        without_device.change.device = None;
        without_device.state.sources = Vec::new();
        let text = render(&without_device, false).unwrap();
        assert!(!text.lines().any(|line| line.starts_with("device =")));
    }

    #[test]
    fn record_file_has_created_at_and_history_file_has_none() {
        let record = plain_record("body");

        let current = render(&record, true).unwrap();
        let history = render(&record, false).unwrap();

        assert!(current.contains("created_at"));
        assert!(!history.contains("created_at"));
    }

    #[test]
    fn padded_link_type_is_trimmed() {
        let mut record = plain_record("body");
        record.state.links = vec![Link {
            link_type: " consumes ".to_string(),
            target: "0123456789".to_string(),
        }];

        let text = render(&record, true).unwrap();
        let parsed = parse(&text).unwrap();

        // The store writes the type `ck link` writes, so a hand edit to either
        // spelling lands on one relation.
        assert_eq!(parsed.state.links[0].link_type, "consumes");
    }

    #[test]
    fn unknown_keys_are_rejected_with_their_path() {
        let record = plain_record_with_link("body");
        let header = header_of(&record, true);

        let mut top = test_table(&header);
        top.insert("bogus".to_string(), toml::Value::Integer(1));
        let error = parse(&document_from(&top, "body")).unwrap_err();
        assert!(error.contains("bogus"), "{error}");

        let mut links = test_table(&header);
        let entries = links.get_mut("links").unwrap().as_array_mut().unwrap();
        entries[0]
            .as_table_mut()
            .unwrap()
            .insert("bogus".to_string(), toml::Value::Integer(1));
        let error = parse(&document_from(&links, "body")).unwrap_err();
        assert_eq!(error, "unknown key links[0].bogus");

        let mut sources = test_table(&header);
        let entries = sources.get_mut("sources").unwrap().as_array_mut().unwrap();
        entries[0]
            .as_table_mut()
            .unwrap()
            .insert("bogus".to_string(), toml::Value::Integer(1));
        let error = parse(&document_from(&sources, "body")).unwrap_err();
        assert_eq!(error, "unknown key sources[0].bogus");

        let mut quoted = plain_record("body");
        quoted.state.sources = vec![Source::Session {
            harness: "claude".to_string(),
            session: "s-1".to_string(),
            quotes: vec![
                Quote {
                    author: Author::User,
                    at: None,
                    text: "one".to_string(),
                },
                Quote {
                    author: Author::Assistant,
                    at: None,
                    text: "two".to_string(),
                },
            ],
            added_at: at("2026-11-01T00:00:00Z"),
        }];
        let mut quotes = test_table(&header_of(&quoted, true));
        let entries = quotes.get_mut("sources").unwrap().as_array_mut().unwrap();
        let quote_entries = entries[0]
            .as_table_mut()
            .unwrap()
            .get_mut("quotes")
            .unwrap()
            .as_array_mut()
            .unwrap();
        quote_entries[1]
            .as_table_mut()
            .unwrap()
            .insert("bogus".to_string(), toml::Value::Integer(1));
        let error = parse(&document_from(&quotes, "body")).unwrap_err();
        assert_eq!(error, "unknown key sources[0].quotes[1].bogus");
    }

    #[test]
    fn toml_errors_name_the_file_line() {
        let record = plain_record("body");
        let text = render(&record, true).unwrap();
        let text = text.replace("status = \"unverified\"", "status = \"robot\"");

        let error = parse(&text).unwrap_err();

        assert!(error.starts_with("line 7:"), "{error}");
        assert!(error.contains("unverified"), "{error}");
    }

    #[test]
    fn invalid_fields_are_rejected() {
        assert_eq!(
            parse("no fence here\n").unwrap_err(),
            "the file must start with a +++ line"
        );
        assert_eq!(
            parse(
                "+++
id = \"abcdefghjk\"
"
            )
            .unwrap_err(),
            "missing the closing +++ line"
        );

        let record = plain_record_with_link("body");

        let mut bad_id = header_of(&record, true);
        bad_id.id = "bad!".to_string();
        assert_eq!(
            parse(&document(&bad_id, "body")).unwrap_err(),
            "invalid id \"bad!\""
        );

        let mut zero = header_of(&record, true);
        zero.version = 0;
        assert_eq!(
            parse(&document(&zero, "body")).unwrap_err(),
            "version must be at least 1"
        );

        let mut restored = header_of(&record, true);
        restored.version = 3;
        restored.restored_from = Some(3);
        assert_eq!(
            parse(&document(&restored, "body")).unwrap_err(),
            "restored_from 3 must be between 1 and 2"
        );

        let mut self_link = header_of(&record, true);
        self_link.links[0].target = self_link.id.clone();
        assert_eq!(
            parse(&document(&self_link, "body")).unwrap_err(),
            "links to itself"
        );

        let mut duplicate = header_of(&record, true);
        duplicate.links.push(duplicate.links[0].clone());
        assert_eq!(
            parse(&document(&duplicate, "body")).unwrap_err(),
            "duplicate link consumes 0123456789"
        );

        let mut spaced = header_of(&record, true);
        spaced.links[0].link_type = "two words".to_string();
        assert_eq!(
            parse(&document(&spaced, "body")).unwrap_err(),
            "invalid link type \"two words\""
        );

        let mut blank_type = header_of(&record, true);
        blank_type.links[0].link_type = "   ".to_string();
        assert_eq!(
            parse(&document(&blank_type, "body")).unwrap_err(),
            "invalid link type \"   \""
        );

        let mut empty_title = header_of(&record, true);
        empty_title.title = String::new();
        assert!(
            parse(&document(&empty_title, "body"))
                .unwrap_err()
                .starts_with("invalid record: title")
        );

        let mut bad_scope = header_of(&record, true);
        bad_scope.scope = "https://github.com/x".to_string();
        assert!(
            parse(&document(&bad_scope, "body"))
                .unwrap_err()
                .starts_with("invalid record: scope")
        );

        let mut reversed = header_of(&record, true);
        reversed.valid_from = Some(at("2026-12-02T00:00:00Z"));
        reversed.valid_until = Some(at("2026-12-01T00:00:00Z"));
        assert_eq!(
            parse(&document(&reversed, "body")).unwrap_err(),
            "invalid record: valid_until must not be before valid_from"
        );

        let mut bad_target = header_of(&record, true);
        bad_target.links[0].target = "nope".to_string();
        assert_eq!(
            parse(&document(&bad_target, "body")).unwrap_err(),
            "invalid link target \"nope\""
        );
    }

    #[test]
    fn marker_parses_only_format_1() {
        assert!(parse_marker(MARKER_TEXT).is_ok());
        assert_eq!(
            parse_marker("format = 2\n").unwrap_err(),
            "unsupported export format 2"
        );
        assert!(parse_marker("format = 1\nbogus = true\n").is_err());
    }

    #[test]
    fn paths_are_safe_and_stable() {
        let id = "abcdefghjk";

        assert_eq!(
            record_path("global", "Deploy policy!", id),
            PathBuf::from(format!("records/global/deploy-policy-{id}.md"))
        );
        assert_eq!(
            record_path("global", "ü ?!", id),
            PathBuf::from(format!("records/global/{id}.md"))
        );
        assert_eq!(
            record_path(
                "github.com/acme/api",
                "Kafka retention \"7 days\" | ünïcode",
                id
            )
            .parent()
            .unwrap(),
            Path::new("records/repos/github.com/acme/api")
        );
        assert_eq!(
            record_path("example.com/../.git/x.md/ü", "t", id)
                .parent()
                .unwrap(),
            Path::new("records/repos/example.com/_../_.git/x.md_/__")
        );

        let long_scope = format!("example.com/{}", "a".repeat(300));
        let path = record_path(&long_scope, "t", id);
        let last = path.parent().unwrap().file_name().unwrap();
        assert_eq!(last.to_string_lossy().len(), 100);

        for path in [
            record_path("global", "Deploy policy!", id),
            record_path("github.com/acme/api", "T", id),
            record_path("example.com/../.git/x.md/ü", "t", id),
        ] {
            for component in path.components() {
                assert!(matches!(component, std::path::Component::Normal(_)));
            }
        }

        assert_eq!(
            history_path(id, 3),
            PathBuf::from(format!("history/{id}/0003.md"))
        );
        assert_eq!(
            history_path(id, 10000),
            PathBuf::from(format!("history/{id}/10000.md"))
        );
    }

    #[test]
    fn id_from_record_file_name_cases() {
        let id = "abcdefghjk";

        assert_eq!(
            id_from_record_file_name(&format!("deploy-policy-{id}.md")),
            Some(id)
        );
        assert_eq!(id_from_record_file_name(&format!("{id}.md")), Some(id));
        assert_eq!(id_from_record_file_name(&format!("x{id}.md")), None);
        assert_eq!(id_from_record_file_name(&format!("{id}.txt")), None);
        assert_eq!(id_from_record_file_name("README.md"), None);
    }
}
