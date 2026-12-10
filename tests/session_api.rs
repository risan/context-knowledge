mod common;

use common::{TEST_DEVICE, TestServer};
use serde_json::{Value, json};

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

fn turn(author: &str, text: &str) -> Value {
    json!({"author": author, "at": "2026-12-01T10:00:01Z", "text": text})
}

fn upload(session: &str) -> Value {
    json!({
        "harness": "claude",
        "session": session,
        "parent": null,
        "cwd": "/work/widgets",
        "repo": "github.com/acme/widgets",
        "started_at": "2026-12-01T10:00:00Z",
        "first_turn": 0,
        "turns": [turn("user", "one"), turn("assistant", "two")]
    })
}

fn report_body() -> Value {
    json!({
        "started_at": "2026-12-01T10:00:00Z",
        "finished_at": "2026-12-01T10:01:00Z",
        "history": false,
        "result": "ok",
        "harnesses": [{
            "harness": "claude",
            "installed": true,
            "sessions": 1,
            "turns": 2,
            "malformed": 0,
            "unknown_format": 0,
            "error": null
        }],
        "skipped": {
            "own_job": 0,
            "excluded": 0,
            "outside_include": 0,
            "before_setup": 0,
            "unresolved_parent": 0
        },
        "unknown_format_sessions": [],
        "errors": [],
        "next_run_at": "2026-12-01T10:15:00Z"
    })
}

#[test]
fn session_routes_require_a_device_token() {
    let server = TestServer::start();

    for token in [None, Some("wrong")] {
        let (status, _) = server.api("POST", "/api/v1/sessions", token, Some(upload("s1")));
        assert_eq!(status, 401, "upload with token {token:?}");
        let (status, _) = server.api("GET", "/api/v1/sessions?pending=true", token, None);
        assert_eq!(status, 401, "list with token {token:?}");
        let (status, _) = server.api("POST", "/api/v1/collect/runs", token, Some(report_body()));
        assert_eq!(status, 401, "run report with token {token:?}");
    }

    let store = server.store();
    assert!(store.list_sessions(false, 100).unwrap().is_empty());
    assert!(store.collect_runs().unwrap().is_empty());
}

#[test]
fn upload_twice_stores_turns_once() {
    let server = TestServer::start();

    let (status, body) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );
    assert_eq!(status, 200);
    assert_eq!(parsed(&body), json!({"turn_count": 2, "accepted": 2}));

    let (status, body) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );
    assert_eq!(status, 200);
    assert_eq!(parsed(&body), json!({"turn_count": 2, "accepted": 0}));

    let store = server.store();
    assert_eq!(
        store
            .session_turns(ck::model::Harness::Claude, "s1", 0)
            .unwrap()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn upload_with_gap_returns_the_server_count() {
    let server = TestServer::start();
    server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );

    let mut gap = upload("s1");
    gap["first_turn"] = json!(5);
    gap["turns"] = json!([turn("user", "far")]);
    let (status, body) = server.api("POST", "/api/v1/sessions", Some(server.token()), Some(gap));

    assert_eq!(status, 200);
    assert_eq!(parsed(&body), json!({"turn_count": 2, "accepted": 0}));
}

#[test]
fn upload_rejects_invalid_fields_and_stores_nothing() {
    let server = TestServer::start();

    let mut empty_session = upload("s1");
    empty_session["session"] = json!("");
    let mut control_session = upload("s1");
    control_session["session"] = json!("s\u{7}");
    let mut empty_cwd = upload("s1");
    empty_cwd["cwd"] = json!("");
    let mut bad_repo = upload("s1");
    bad_repo["repo"] = json!("https://github.com/a/b");
    let mut too_many = upload("s1");
    too_many["turns"] = json!(vec![turn("user", "x"); 1001]);
    let mut long_text = upload("s1");
    long_text["turns"] = json!([turn("user", &"x".repeat(70_001))]);
    let mut bad_harness = upload("s1");
    bad_harness["harness"] = json!("vim");

    for (body, expected) in [
        (empty_session, 400),
        (control_session, 400),
        (empty_cwd, 400),
        (bad_repo, 400),
        (too_many, 400),
        (long_text, 400),
        (bad_harness, 422),
    ] {
        let (status, response) = server.api(
            "POST",
            "/api/v1/sessions",
            Some(server.token()),
            Some(body.clone()),
        );

        assert_eq!(status, expected, "body {body}: {response}");
        assert!(
            server
                .store()
                .session_turns(ck::model::Harness::Claude, "s1", 0)
                .unwrap()
                .is_none(),
            "body {body} stored a session"
        );
    }
}

#[test]
fn upload_canonicalizes_repo() {
    let server = TestServer::start();
    let mut body = upload("s1");
    body["repo"] = json!("github.com/Acme/Widgets.git");

    let (status, _) = server.api("POST", "/api/v1/sessions", Some(server.token()), Some(body));

    assert_eq!(status, 200);
    let sessions = server.store().list_sessions(false, 100).unwrap();
    assert_eq!(sessions[0].repo.as_deref(), Some("github.com/acme/widgets"));
}

#[test]
fn three_mebibyte_upload_is_accepted() {
    let server = TestServer::start();
    let text = "x".repeat(60_000);
    let turns: Vec<Value> = (0..50).map(|_| turn("tool", &text)).collect();
    let mut body = upload("s1");
    body["turns"] = json!(turns);

    let (status, response) =
        server.api("POST", "/api/v1/sessions", Some(server.token()), Some(body));

    assert_eq!(status, 200, "{response}");
    assert_eq!(parsed(&response)["accepted"], 50);
}

#[test]
fn pending_sessions_are_listed() {
    let server = TestServer::start();
    server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );

    let (status, body) = server.api(
        "GET",
        "/api/v1/sessions?pending=true",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200);
    let body = parsed(&body);
    let sessions = body["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["session"], "s1");
    assert_eq!(sessions[0]["turn_count"], 2);
    assert_eq!(sessions[0]["extracted_turns"], 0);
    assert_eq!(sessions[0]["device"], TEST_DEVICE);

    for limit in ["limit=0", "limit=501"] {
        let (status, _) = server.api(
            "GET",
            &format!("/api/v1/sessions?{limit}"),
            Some(server.token()),
            None,
        );
        assert_eq!(status, 400, "{limit}");
    }
}

#[test]
fn run_report_is_stored_and_shown_in_status() {
    let server = TestServer::start();

    let (status, body) = server.api(
        "POST",
        "/api/v1/collect/runs",
        Some(server.token()),
        Some(report_body()),
    );
    assert_eq!(status, 200);
    let body = parsed(&body);
    assert_eq!(body["device"], TEST_DEVICE);
    assert_eq!(body["result"], "ok");

    let (status, body) = server.api("GET", "/api/v1/status", Some(server.token()), None);
    assert_eq!(status, 200);
    let body = parsed(&body);
    assert_eq!(body["server_version"], "0.1.0");
    assert_eq!(body["device"], TEST_DEVICE);
    assert_eq!(body["records"]["total"], 0);
    assert_eq!(body["collection"]["runs"][0]["device"], TEST_DEVICE);
    assert_eq!(body["collection"]["runs"][0]["result"], "ok");
    for key in ["total", "claude", "codex", "omp", "opencode", "agy"] {
        assert!(
            body["collection"]["sessions"].get(key).is_some(),
            "missing sessions.{key}"
        );
    }
}

#[test]
fn upload_canonicalizes_touched_repos() {
    let server = TestServer::start();
    let mut body = upload("s1");
    body["touched_repos"] = json!(["github.com/Acme/W.git"]);

    let (status, response) =
        server.api("POST", "/api/v1/sessions", Some(server.token()), Some(body));

    assert_eq!(status, 200, "{response}");
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "s1")
            .unwrap(),
        vec!["github.com/acme/w".to_string()]
    );
}

#[test]
fn upload_rejects_bad_touched_repos_and_stores_nothing() {
    let server = TestServer::start();
    let many: Vec<String> = (0..21)
        .map(|index| format!("github.com/acme/r{index:02}"))
        .collect();

    for list in [
        json!(["https://github.com/a/b"]),
        json!(["/home/u/code/a"]),
        json!(many),
    ] {
        let mut body = upload("s1");
        body["touched_repos"] = list;

        let (status, response) =
            server.api("POST", "/api/v1/sessions", Some(server.token()), Some(body));

        assert_eq!(status, 400, "{response}");
        assert!(
            server
                .store()
                .session_turns(ck::model::Harness::Claude, "s1", 0)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn upload_without_touched_repos_behaves_as_today() {
    let server = TestServer::start();
    let (status, body) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );

    assert_eq!(status, 200);
    assert_eq!(parsed(&body), json!({"turn_count": 2, "accepted": 2}));
    assert!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "s1")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn metadata_only_upload_keeps_updated_at_over_http() {
    let server = TestServer::start();
    let (status, _) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(upload("s1")),
    );
    assert_eq!(status, 200);
    // Pin the stored time, so a metadata-only upload that kept it and one that
    // bumped it are told apart without waiting for the clock.
    let pinned = "2026-11-01T00:00:00Z";
    rusqlite::Connection::open(server.db_path())
        .unwrap()
        .execute("UPDATE sessions SET updated_at = ?1", [pinned])
        .unwrap();
    let before = server.store().list_sessions(false, 10).unwrap()[0].updated_at;
    assert_eq!(before.to_string(), pinned);

    let mut metadata = upload("s1");
    metadata["first_turn"] = json!(2);
    metadata["turns"] = json!([]);
    metadata["touched_repos"] = json!(["github.com/acme/other"]);
    let (status, response) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(metadata),
    );
    assert_eq!(status, 200, "{response}");
    let session = &server.store().list_sessions(false, 10).unwrap()[0];
    assert_eq!(session.updated_at, before);
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "s1")
            .unwrap(),
        vec!["github.com/acme/other".to_string()]
    );

    let mut newer = upload("s1");
    newer["first_turn"] = json!(2);
    newer["turns"] = json!([turn("user", "three")]);
    let (status, _) = server.api(
        "POST",
        "/api/v1/sessions",
        Some(server.token()),
        Some(newer),
    );
    assert_eq!(status, 200);
    let session = &server.store().list_sessions(false, 10).unwrap()[0];
    assert!(session.updated_at > before);
}
