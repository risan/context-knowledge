mod common;

use ck::model::{Action, Change, RecordContent, Source, Status, now};
use common::{
    OWNER_PASSWORD, TEST_DEVICE, TestServer, ck_command, free_port_url, git_repo, run_with_timeout,
};
use serde_json::Value;

fn parsed(text: &[u8]) -> Value {
    serde_json::from_slice(text)
        .unwrap_or_else(|error| panic!("bad JSON {:?}: {error}", String::from_utf8_lossy(text)))
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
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

fn seed(
    server: &TestServer,
    content: RecordContent,
    status: Status,
    sources: Vec<Source>,
) -> ck::store::StoredRecord {
    let mut store = server.store();
    let state = ck::model::RecordState {
        content,
        status,
        sources,
        links: Vec::new(),
    };

    store
        .create_record(
            state,
            &Change {
                action: Action::Add,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .expect("cannot seed a record")
}

fn unverified(server: &TestServer, title: &str, body: &str) -> ck::store::StoredRecord {
    seed(
        server,
        content(title, body, "global"),
        Status::Unverified,
        vec![Source::Client {
            device: "seed".to_string(),
            added_at: now(),
        }],
    )
}

fn get_json(server: &TestServer, id: &str) -> Value {
    let output = server.ck(server.root(), &["get", id, "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    parsed(&output.stdout)
}

#[test]
fn add_outside_repo_is_global_unverified_with_client_source() {
    let server = TestServer::start();

    let output = server.ck(
        server.root(),
        &["add", "--kind", "fact", "--title", "T", "--body", "body"],
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let line = stdout_of(&output);
    let line = line.trim_end();
    assert!(line.ends_with(" v1 [unverified] global T"), "{line}");
    let id = line.split(' ').next().unwrap();
    assert_eq!(id.len(), 10, "{line}");
    assert!(
        id.chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit()),
        "{line}"
    );
    assert!(
        stderr_of(&output).contains("not a git repository; record scoped global"),
        "{}",
        stderr_of(&output)
    );

    let body = get_json(&server, id);
    let sources = body["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["type"], "client");
    assert_eq!(sources[0]["device"], TEST_DEVICE);
}

#[test]
fn add_in_repo_scopes_to_repo() {
    let server = TestServer::start();
    let repo = git_repo(
        server.root(),
        "widgets",
        Some("git@github.com:acme/widgets.git"),
    );

    let output = server.ck(
        &repo,
        &["add", "--kind", "fact", "--title", "T", "--body", "body"],
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(stderr_of(&output).is_empty(), "{}", stderr_of(&output));

    let id = stdout_of(&output).split(' ').next().unwrap().to_string();
    assert_eq!(get_json(&server, &id)["scope"], "github.com/acme/widgets");
}

#[test]
fn add_global_flag_overrides_repo() {
    let server = TestServer::start();
    let repo = git_repo(
        server.root(),
        "widgets",
        Some("git@github.com:acme/widgets.git"),
    );

    let output = server.ck(
        &repo,
        &[
            "add", "--kind", "fact", "--title", "T", "--body", "body", "--global",
        ],
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let id = stdout_of(&output).split(' ').next().unwrap().to_string();
    assert_eq!(get_json(&server, &id)["scope"], "global");
}

#[test]
fn add_reads_body_from_stdin() {
    let server = TestServer::start();

    let output = server.ck_with(
        server.root(),
        &["add", "--kind", "fact", "--title", "T", "--body", "-"],
        &[],
        Some("from stdin\nsecond line\n"),
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let id = stdout_of(&output).split(' ').next().unwrap().to_string();
    assert_eq!(get_json(&server, &id)["body"], "from stdin\nsecond line");
}

#[test]
fn add_with_aliases_and_window() {
    let server = TestServer::start();

    let output = server.ck(
        server.root(),
        &[
            "add",
            "--kind",
            "fact",
            "--title",
            "T",
            "--body",
            "body",
            "--alias",
            "deploy",
            "--alias",
            "policy",
            "--valid-from",
            "2026-12-01",
            "--valid-until",
            "2026-12-20",
        ],
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let id = stdout_of(&output).split(' ').next().unwrap().to_string();
    let body = get_json(&server, &id);
    assert_eq!(body["aliases"], serde_json::json!(["deploy", "policy"]));
    assert_eq!(body["valid_from"], "2026-12-01T00:00:00Z");
    assert_eq!(body["valid_until"], "2026-12-20T00:00:00Z");
}

#[test]
fn add_with_window_end_before_start_exits_2_and_creates_nothing() {
    let server = TestServer::start();

    let output = server.ck(
        server.root(),
        &[
            "add",
            "--kind",
            "fact",
            "--title",
            "T",
            "--body",
            "body",
            "--valid-from",
            "2026-12-20",
            "--valid-until",
            "2026-12-01",
        ],
    );

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert_eq!(server.store().counts().unwrap().total, 0);
}

#[test]
fn add_while_database_locked_exits_2_and_creates_nothing() {
    let server = TestServer::start();
    let other = rusqlite::Connection::open(server.db_path()).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let output = server.ck(
        server.root(),
        &["add", "--kind", "fact", "--title", "T", "--body", "body"],
    );

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("locked"), "{stderr}");
    assert!(stderr.contains(server.url()), "{stderr}");

    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(server.store().counts().unwrap().total, 0);
}

#[test]
fn link_then_related_both_ways() {
    let server = TestServer::start();
    let a = unverified(&server, "Ay", "a body");
    let b = unverified(&server, "Bee", "b body");

    let output = server.ck(server.root(), &["link", &a.id, "consumes", &b.id]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).starts_with(&format!("{} v2 ", a.id)),
        "{}",
        stdout_of(&output)
    );

    let output = server.ck(server.root(), &["related", &a.id]);
    assert!(stdout_of(&output).contains(&format!("-> consumes {} ", b.id)));

    let output = server.ck(server.root(), &["related", &b.id]);
    assert!(stdout_of(&output).contains(&format!("<- consumes {} ", a.id)));
}

#[test]
fn link_again_is_unchanged() {
    let server = TestServer::start();
    let a = unverified(&server, "Ay", "a body");
    let b = unverified(&server, "Bee", "b body");
    server.ck(server.root(), &["link", &a.id, "consumes", &b.id]);

    let output = server.ck(server.root(), &["link", &a.id, "consumes", &b.id]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let line = stdout_of(&output);
    assert!(line.contains(" v2 "), "{line}");
    assert!(line.contains("(unchanged)"), "{line}");
    assert_eq!(get_json(&server, &a.id)["version"], 2);
}

#[test]
fn link_to_unknown_target_exits_1_naming_it() {
    let server = TestServer::start();
    let a = unverified(&server, "Ay", "a body");

    let output = server.ck(server.root(), &["link", &a.id, "consumes", "0000000000"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains("0000000000"));
}

#[test]
fn link_to_malformed_target_exits_1_before_any_request() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = ck_command(temp.path());
    command
        .current_dir(temp.path())
        .args(["link", "0000000000", "consumes", "BAD"])
        .env("CK_SERVER", free_port_url())
        .env("CK_TOKEN", "ck_token");

    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    let stderr = String::from_utf8_lossy(&finished.output.stderr).to_string();
    assert_eq!(finished.output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("no record BAD"), "{stderr}");
}

#[test]
fn link_to_itself_exits_2() {
    let server = TestServer::start();
    let a = unverified(&server, "Ay", "a body");

    let output = server.ck(server.root(), &["link", &a.id, "consumes", &a.id]);

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains("itself"));
}

#[test]
fn confirm_with_owner_password_sets_confirmed_with_note() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "body");

    let run = server.ck_tty(
        server.root(),
        &["confirm", &record.id, "--note", "checked"],
        &[OWNER_PASSWORD],
    );

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(run.output.contains("owner password: "), "{}", run.output);
    assert!(run.output.contains("[confirmed]"), "{}", run.output);
    assert!(!run.output.contains(OWNER_PASSWORD), "{}", run.output);

    let body = get_json(&server, &record.id);
    assert_eq!(body["status"], "confirmed");
    let owner = body["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|source| source["type"] == "owner")
        .expect("an owner source");
    assert_eq!(owner["note"], "checked");
    assert_eq!(body["updated_by"]["action"], "confirm");
}

#[test]
fn confirm_without_terminal_exits_2_and_changes_nothing() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "body");

    let output = server.ck_with(
        server.root(),
        &["confirm", &record.id],
        &[("CK_OWNER_PASSWORD", OWNER_PASSWORD)],
        Some(&format!("{OWNER_PASSWORD}\n")),
    );

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(
        stderr_of(&output).contains("terminal"),
        "{}",
        stderr_of(&output)
    );
    let body = get_json(&server, &record.id);
    assert_eq!(body["version"], 1);
    assert_eq!(body["status"], "unverified");
}

#[test]
fn confirm_with_wrong_password_exits_2_and_changes_nothing() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "body");

    let run = server.ck_tty(
        server.root(),
        &["confirm", &record.id],
        &["definitely wrong"],
    );

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert!(
        run.output.contains("wrong owner password"),
        "{}",
        run.output
    );
    let body = get_json(&server, &record.id);
    assert_eq!(body["version"], 1);
    assert_eq!(body["status"], "unverified");
}

#[test]
fn restore_brings_back_old_version_as_new() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "one");
    let mut store = server.store();
    let head = store.get_record(&record.id).unwrap().unwrap();
    let edited = head
        .state
        .client_edit(content("Claim", "two", "global"), "seed2", now());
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

    let run = server.ck_tty(
        server.root(),
        &["restore", &record.id, "1"],
        &[OWNER_PASSWORD],
    );

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(
        run.output.contains(&format!("{} v3 ", record.id)),
        "{}",
        run.output
    );

    let body = get_json(&server, &record.id);
    assert_eq!(body["body"], "one");
    assert_eq!(body["updated_by"]["restored_from"], 1);
    assert_eq!(body["updated_by"]["action"], "restore");
}

#[test]
fn restore_without_terminal_exits_2_and_changes_nothing() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "one");
    let mut store = server.store();
    let head = store.get_record(&record.id).unwrap().unwrap();
    let edited = head
        .state
        .client_edit(content("Claim", "two", "global"), "seed2", now());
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

    let output = server.ck_with(
        server.root(),
        &["restore", &record.id, "1"],
        &[("CK_OWNER_PASSWORD", OWNER_PASSWORD)],
        Some(&format!("{OWNER_PASSWORD}\n")),
    );

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(
        stderr_of(&output).contains("terminal"),
        "{}",
        stderr_of(&output)
    );
    let body = get_json(&server, &record.id);
    assert_eq!(body["version"], 2);
    assert_eq!(body["body"], "two");
}

#[test]
fn restore_with_wrong_password_exits_2_and_changes_nothing() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "one");
    let mut store = server.store();
    let head = store.get_record(&record.id).unwrap().unwrap();
    let edited = head
        .state
        .client_edit(content("Claim", "two", "global"), "seed2", now());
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

    let run = server.ck_tty(
        server.root(),
        &["restore", &record.id, "1"],
        &["definitely wrong"],
    );

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert!(
        run.output.contains("wrong owner password"),
        "{}",
        run.output
    );
    let body = get_json(&server, &record.id);
    assert_eq!(body["version"], 2);
}

#[test]
fn restore_unknown_version_exits_1() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "one");

    let output = server.ck(server.root(), &["restore", &record.id, "9"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains('9'));
}

#[test]
fn restore_current_version_exits_2() {
    let server = TestServer::start();
    let record = unverified(&server, "Claim", "one");

    let output = server.ck(server.root(), &["restore", &record.id, "1"]);

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains("current version"));
}

#[test]
fn confirm_unknown_id_exits_1() {
    let server = TestServer::start();

    let output = server.ck(server.root(), &["confirm", "0000000000"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    assert!(stderr_of(&output).contains("0000000000"));
}
