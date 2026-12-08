mod common;

use std::collections::BTreeSet;
use std::path::Path;

use ck::model::{
    Action, Author, Change, Link, Quote, RecordContent, RecordState, Source, Status, now,
};
use ck::store::StoredRecord;
use common::{
    TEST_DEVICE, TestServer, ck_command, free_port_url, git_repo, run_with_timeout, seed_record,
};
use serde_json::Value;

fn parsed(text: &[u8]) -> Value {
    serde_json::from_slice(text)
        .unwrap_or_else(|error| panic!("bad JSON {:?}: {error}", String::from_utf8_lossy(text)))
}

fn content(title: &str, body: &str, scope: &str) -> RecordContent {
    RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    }
}

fn add_change() -> Change {
    Change {
        action: Action::Add,
        device: Some("seed".to_string()),
        restored_from: None,
    }
}

fn client_source() -> Source {
    Source::Client {
        device: "seed".to_string(),
        added_at: now(),
    }
}

fn seed(
    server: &TestServer,
    content: RecordContent,
    status: Status,
    sources: Vec<Source>,
    links: Vec<Link>,
) -> StoredRecord {
    let mut store = server.store();
    let state = RecordState {
        content,
        status,
        sources,
        links,
    };

    store
        .create_record(state, &add_change())
        .expect("cannot seed a record")
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn search_finds_repo_record_from_renamed_clone() {
    let server = TestServer::start();
    let record = seed_record(
        &mut server.store(),
        "Frobnicator notes",
        "frobnicator details",
        "github.com/acme/widgets",
    );
    let repo = git_repo(
        server.root(),
        "widgets",
        Some("git@github.com:acme/widgets.git"),
    );
    let renamed = server.root().join("widgets-renamed");
    std::fs::rename(&repo, &renamed).unwrap();

    let output = server.ck(&renamed, &["search", "frobnicator"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains(&record.id),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn search_treats_ssh_and_https_clones_alike() {
    let server = TestServer::start();
    let record = seed_record(
        &mut server.store(),
        "Frobnicator notes",
        "frobnicator details",
        "github.com/acme/widgets",
    );
    let repo = git_repo(
        server.root(),
        "widgets",
        Some("https://github.com/acme/widgets"),
    );

    let output = server.ck(&repo, &["search", "frobnicator"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(stdout_of(&output).contains(&record.id));
}

#[test]
fn search_excludes_same_named_repo_with_other_remote() {
    let server = TestServer::start();
    seed_record(
        &mut server.store(),
        "Frobnicator notes",
        "frobnicator details",
        "github.com/acme/widgets",
    );
    let parent = server.root().join("elsewhere");
    std::fs::create_dir_all(&parent).unwrap();
    let repo = git_repo(
        &parent,
        "widgets",
        Some("git@github.com:someone/widgets.git"),
    );

    let output = server.ck(&repo, &["search", "frobnicator"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));

    let output = server.ck(&repo, &["search", "frobnicator", "--all-repos"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
}

#[test]
fn search_exact_id_and_alias_rank_first() {
    let server = TestServer::start();
    let mut precise = content("Blue door", "see the blue-door label", "global");
    precise.aliases = vec!["blue-door".to_string()];
    let precise = seed(
        &server,
        precise,
        Status::Unverified,
        vec![client_source()],
        vec![],
    );
    seed(
        &server,
        content(
            "Blue door policy",
            "blue door blue door blue door blue door",
            "global",
        ),
        Status::Unverified,
        vec![client_source()],
        vec![],
    );

    let output = server.ck(server.root(), &["search", "blue-door"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let first = stdout_of(&output);
    assert!(
        first.lines().next().unwrap().starts_with(&precise.id),
        "{first}"
    );

    let output = server.ck(server.root(), &["search", "blue-door", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["match"], "alias");

    let output = server.ck(server.root(), &["search", &precise.id, "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["id"], precise.id.as_str());
    assert_eq!(body["results"][0]["match"], "id");
}

#[test]
fn search_ranks_by_relevance_with_repo_boost() {
    let server = TestServer::start();
    let all_terms = seed_record(
        &mut server.store(),
        "Event bus settings",
        "kafka retention policy notes",
        "global",
    );
    seed_record(
        &mut server.store(),
        "Policy notes",
        "policy policy",
        "github.com/acme/widgets",
    );
    let repo = git_repo(
        server.root(),
        "widgets",
        Some("git@github.com:acme/widgets.git"),
    );

    let output = server.ck(&repo, &["search", "kafka retention policy"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let lines = stdout_of(&output);
    let first = lines.lines().next().unwrap().to_string();
    assert!(first.starts_with(&all_terms.id), "{lines}");

    let output = server.ck(&repo, &["search", "kafka retention policy", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["id"], all_terms.id.as_str());
    assert_eq!(body["results"][0]["match"], "keyword");
    assert_eq!(body["results"][1]["match"], "keyword");

    let global = seed_record(&mut server.store(), "Cache notes", "widget cache", "global");
    let scoped = seed_record(
        &mut server.store(),
        "Cache notes",
        "widget cache",
        "github.com/acme/widgets",
    );

    let output = server.ck(&repo, &["search", "widget cache"]);
    let lines = stdout_of(&output);
    let first = lines.lines().next().unwrap().to_string();
    assert!(first.starts_with(&scoped.id), "{lines}");
    assert_ne!(global.id, scoped.id);

    let output = server.ck(&repo, &["search", "widget cache", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["match"], "keyword");
}

#[test]
fn search_prints_at_most_five_lines() {
    let server = TestServer::start();
    for index in 0..8 {
        seed_record(
            &mut server.store(),
            &format!("Gizmo {index}"),
            "gizmo notes",
            "global",
        );
    }

    let output = server.ck(server.root(), &["search", "gizmo"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(stdout_of(&output).lines().count(), 5);
}

#[test]
fn search_json_has_documented_shape() {
    let server = TestServer::start();
    seed_record(
        &mut server.store(),
        "Gizmo notes",
        "gizmo details",
        "global",
    );

    let output = server.ck(server.root(), &["search", "gizmo", "--json"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = parsed(&output.stdout);
    let top: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(|key| key.as_str())
        .collect();
    assert_eq!(
        top,
        vec![
            "all_repos",
            "fallback",
            "fallback_reason",
            "history",
            "query",
            "repo",
            "repo_note",
            "results"
        ]
    );

    let mut result: Vec<&str> = body["results"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(|key| key.as_str())
        .collect();
    result.sort_unstable();
    let mut expected = vec![
        "id",
        "version",
        "status",
        "scope",
        "kind",
        "title",
        "snippet",
        "match",
        "valid_from",
        "valid_until",
    ];
    expected.sort_unstable();
    assert_eq!(result, expected);
}

#[test]
fn search_outside_repo_says_so_in_json() {
    let server = TestServer::start();
    seed_record(
        &mut server.store(),
        "Gizmo notes",
        "gizmo details",
        "global",
    );

    let output = server.ck(server.root(), &["search", "gizmo", "--json"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = parsed(&output.stdout);
    assert!(body["repo"].is_null());
    assert_eq!(body["repo_note"], "not a git repository");
}

#[test]
fn search_with_no_hit_exits_1() {
    let server = TestServer::start();

    let output = server.ck(server.root(), &["search", "noneofthis"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_of(&output).contains("no results for \"noneofthis\""));
}

#[test]
fn archived_record_needs_history() {
    let server = TestServer::start();
    seed(
        &server,
        content("Old note", "gizmo details", "global"),
        Status::Archived,
        vec![client_source()],
        vec![],
    );

    let output = server.ck(server.root(), &["search", "gizmo"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));

    let output = server.ck(server.root(), &["search", "gizmo", "--history"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
}

#[test]
fn get_shows_validity_window() {
    let server = TestServer::start();
    let mut note = content("Windowed", "body", "global");
    note.valid_from = Some("2026-12-01T00:00:00Z".parse().unwrap());
    note.valid_until = Some("2026-12-20T00:00:00Z".parse().unwrap());
    let record = seed(
        &server,
        note,
        Status::Confirmed,
        vec![client_source()],
        vec![],
    );

    let output = server.ck(server.root(), &["get", &record.id]);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        text.contains("[confirmed valid 2026-12-01..2026-12-20]"),
        "{text}"
    );
    assert!(text.contains("valid: 2026-12-01..2026-12-20"), "{text}");

    let output = server.ck(server.root(), &["get", &record.id, "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["valid_from"], "2026-12-01T00:00:00Z");
    assert_eq!(body["valid_until"], "2026-12-20T00:00:00Z");
}

fn session_source() -> Source {
    Source::Session {
        harness: "claude".to_string(),
        session: "ses_1".to_string(),
        quotes: vec![Quote {
            author: Author::User,
            at: Some("2026-11-01T10:00:00Z".parse().unwrap()),
            text: "the old side".to_string(),
        }],
        added_at: "2026-11-01T10:00:00Z".parse().unwrap(),
    }
}

#[test]
fn get_shows_both_conflict_sides() {
    let server = TestServer::start();
    let mut other = content("Old claim", "two", "global");
    other.valid_from = Some("2026-11-01T00:00:00Z".parse().unwrap());
    other.valid_until = Some("2026-11-30T00:00:00Z".parse().unwrap());
    let other = seed(
        &server,
        other,
        Status::Conflict,
        vec![session_source()],
        vec![],
    );
    let first = seed(
        &server,
        content("New claim", "one", "global"),
        Status::Conflict,
        vec![client_source()],
        vec![Link {
            link_type: ck::model::CONFLICTS_WITH.to_string(),
            target: other.id.clone(),
        }],
    );

    let output = server.ck(server.root(), &["get", &first.id]);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(text.contains("conflict with:"), "{text}");
    assert!(text.contains(&other.id), "{text}");
    assert!(
        text.contains("[conflict valid 2026-11-01..2026-11-30]"),
        "{text}"
    );
    assert!(text.contains("two"), "{text}");
    assert!(text.contains("session claude/ses_1"), "{text}");

    let output = server.ck(server.root(), &["get", &first.id, "--json"]);
    let body = parsed(&output.stdout);
    let side = &body["conflict_with"][0];
    assert_eq!(side["id"], other.id.as_str());
    assert_eq!(side["body"], "two");
    assert_eq!(side["valid_from"], "2026-11-01T00:00:00Z");
    assert_eq!(side["valid_until"], "2026-11-30T00:00:00Z");
    assert!(!side["sources"].as_array().unwrap().is_empty());
}

#[test]
fn unverified_is_marked_everywhere() {
    let server = TestServer::start();
    let target = seed_record(&mut server.store(), "Target", "target body", "global");
    let record = seed(
        &server,
        content("Unverified gizmo", "gizmo body", "global"),
        Status::Unverified,
        vec![client_source()],
        vec![Link {
            link_type: "consumes".to_string(),
            target: target.id.clone(),
        }],
    );

    let output = server.ck(server.root(), &["get", &record.id]);
    assert!(
        stdout_of(&output)
            .lines()
            .next()
            .unwrap()
            .contains("[unverified]"),
        "{}",
        stdout_of(&output)
    );

    let output = server.ck(server.root(), &["search", "gizmo"]);
    assert!(
        stdout_of(&output)
            .lines()
            .next()
            .unwrap()
            .contains("[unverified]")
    );

    let output = server.ck(server.root(), &["related", &record.id]);
    assert!(stdout_of(&output).contains("[unverified]"));

    let output = server.ck(server.root(), &["search", "gizmo", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["status"], "unverified");
}

#[test]
fn related_lists_links_both_ways_with_type() {
    let server = TestServer::start();
    let b = seed_record(&mut server.store(), "Bee", "b body", "global");
    let a = seed(
        &server,
        content("Ay", "a body", "global"),
        Status::Unverified,
        vec![client_source()],
        vec![Link {
            link_type: "consumes".to_string(),
            target: b.id.clone(),
        }],
    );

    let output = server.ck(server.root(), &["related", &a.id]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(stdout_of(&output).contains(&format!("-> consumes {} ", b.id)));

    let output = server.ck(server.root(), &["related", &b.id]);
    assert!(stdout_of(&output).contains(&format!("<- consumes {} ", a.id)));

    let output = server.ck(server.root(), &["related", &a.id, "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["related"][0]["direction"], "out");
    assert_eq!(body["related"][0]["type"], "consumes");

    let output = server.ck(server.root(), &["related", &b.id, "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["related"][0]["direction"], "in");

    let lonely = seed_record(&mut server.store(), "Lonely", "lonely body", "global");
    let output = server.ck(server.root(), &["related", &lonely.id]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_of(&output).contains(&lonely.id));
}

#[test]
fn get_and_related_unknown_id_exit_1_naming_it() {
    let server = TestServer::start();

    for command in ["get", "related"] {
        let output = server.ck(server.root(), &[command, "0000000000"]);
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert!(stderr_of(&output).contains("0000000000"), "{command}");

        let output = server.ck(server.root(), &[command, "BAD"]);
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert!(stderr_of(&output).contains("BAD"), "{command}");
    }
}

#[test]
fn get_older_version() {
    let server = TestServer::start();
    let record = seed_record(&mut server.store(), "Title", "first", "global");
    let mut store = server.store();
    let head = store.get_record(&record.id).unwrap().unwrap();
    let mut second = record.state.content.clone();
    second.body = "second".to_string();
    let edited = head.state.client_edit(second, "seed2", now());
    store
        .write_version(
            &record.id,
            1,
            edited,
            &Change {
                action: Action::Edit,
                device: Some("seed2".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    drop(store);

    let output = server.ck(server.root(), &["get", &record.id, "--version", "1"]);

    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(text.contains("\nfirst\n"), "{text}");
    assert!(!text.contains("second"), "{text}");
    assert!(text.contains("(current: v2)"), "{text}");

    let output = server.ck(server.root(), &["get", &record.id]);
    let text = stdout_of(&output);
    assert!(text.contains("\nsecond\n"), "{text}");
    assert!(!text.contains("first"), "{text}");
}

#[test]
fn stopped_server_exits_2_naming_url() {
    let temp = tempfile::tempdir().unwrap();
    let url = free_port_url();

    for args in [
        vec!["search", "x"],
        vec!["get", "0000000000"],
        vec!["status"],
    ] {
        let mut command = ck_command(temp.path());
        command
            .current_dir(temp.path())
            .args(&args)
            .env("CK_SERVER", &url)
            .env("CK_TOKEN", "ck_token");
        let finished = run_with_timeout(&mut command, 20);

        assert!(!finished.timed_out, "{args:?} timed out");
        assert_eq!(finished.output.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&finished.output.stderr).contains(&url),
            "{args:?}: {}",
            String::from_utf8_lossy(&finished.output.stderr)
        );
    }
}

#[test]
fn status_text_and_json() {
    let server = TestServer::start();

    let output = server.ck(server.root(), &["status"]);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(text.contains(&format!("server: {} (reachable)", server.url())));
    assert!(text.contains("server version: 0.1.0"));
    assert!(text.contains("client version: 0.1.0"));
    assert!(text.contains(&format!("device: {TEST_DEVICE}")));

    let output = server.ck(server.root(), &["status", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["server"], server.url());
    assert_eq!(body["reachable"], true);
    assert_eq!(body["server_version"], "0.1.0");
    assert_eq!(body["client_version"], "0.1.0");
    assert_eq!(body["device"], TEST_DEVICE);
    assert_eq!(body["records"]["total"], 0);
}

#[test]
fn status_shows_collection_section() {
    let server = TestServer::start();

    let output = server.ck(server.root(), &["status"]);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        text.contains("sessions: 0 total; claude 0, codex 0, omp 0, opencode 0"),
        "{text}"
    );
    assert!(text.contains("collect: no runs yet"), "{text}");

    let output = server.ck(server.root(), &["status", "--json"]);
    let body = parsed(&output.stdout);
    assert_eq!(body["collection"]["sessions"]["total"], 0);
}

#[test]
fn bad_token_exits_2() {
    let server = TestServer::start();

    let output = server.ck_with(
        server.root(),
        &["search", "x"],
        &[("CK_TOKEN", "bad")],
        None,
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr_of(&output).contains(server.url()));
    assert!(stderr_of(&output).contains("unknown or revoked device token"));
}

#[test]
fn missing_server_config_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = ck_command(temp.path());
    command.current_dir(temp.path()).arg("status");

    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&finished.output.stderr).contains("no server configured"));
}

#[test]
fn invalid_client_config_error_is_one_line() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config").join("ck");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "server = \"http://x\"\ntoken = [\n",
    )
    .unwrap();
    let mut command = ck_command(temp.path());
    command.current_dir(temp.path()).arg("status");

    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    let stderr = String::from_utf8_lossy(&finished.output.stderr).to_string();
    assert_eq!(finished.output.status.code(), Some(2), "{stderr}");
    assert!(stderr.starts_with("ck: invalid client config"), "{stderr}");
    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
}

fn collect_keys(value: &Value, keys: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                keys.insert(key.clone());
                collect_keys(value, keys);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_keys(item, keys);
            }
        }
        _ => {}
    }
}

#[test]
fn documented_json_fields_appear_in_docs() {
    let server = TestServer::start();
    let other = seed_record(&mut server.store(), "Other side", "other body", "global");
    let record = seed(
        &server,
        content("Documented", "body", "global"),
        Status::Conflict,
        vec![
            client_source(),
            Source::Owner {
                note: Some("checked".to_string()),
                added_at: now(),
            },
            session_source(),
            Source::RepoCheck {
                repo: "github.com/a/b".to_string(),
                commit: "abc1234".to_string(),
                paths: vec!["src/a.rs".to_string()],
                result: "pass".to_string(),
                added_at: now(),
            },
        ],
        vec![
            Link {
                link_type: ck::model::CONFLICTS_WITH.to_string(),
                target: other.id.clone(),
            },
            Link {
                link_type: "consumes".to_string(),
                target: other.id.clone(),
            },
        ],
    );

    let docs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md"))
        .expect("cannot read docs/json.md");
    let mut keys = BTreeSet::new();

    let outputs = [
        server.ck(server.root(), &["status", "--json"]),
        server.ck(server.root(), &["search", "documented", "--json"]),
        server.ck(server.root(), &["get", &record.id, "--json"]),
        server.ck(server.root(), &["related", &record.id, "--json"]),
    ];
    for output in &outputs {
        assert_eq!(output.status.code(), Some(0), "{}", stderr_of(output));
        collect_keys(&parsed(&output.stdout), &mut keys);
    }

    for key in keys {
        assert!(
            docs.contains(&format!("`{key}`")),
            "docs/json.md does not document `{key}`"
        );
    }
}
