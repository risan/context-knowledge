mod common;

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use common::{TEST_DEVICE, TestServer, ck_command, run_with_timeout, seed_record};
use serde_json::{Value, json};

fn content_body(title: &str, body: &str) -> Value {
    json!({
        "kind": "fact",
        "title": title,
        "body": body,
        "aliases": [],
        "scope": "global",
        "valid_from": null,
        "valid_until": null
    })
}

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

#[test]
fn request_without_token_is_refused_and_changes_nothing() {
    let server = TestServer::start();

    let (status, _) = server.api(
        "POST",
        "/api/v1/records",
        None,
        Some(content_body("Secret", "body")),
    );
    assert_eq!(status, 401);

    let (status, _) = server.api(
        "POST",
        "/api/v1/records",
        Some("wrong"),
        Some(content_body("Secret", "body")),
    );
    assert_eq!(status, 401);
    assert_eq!(server.store().counts().unwrap().total, 0);

    let mut store = server.store();
    let record = seed_record(&mut store, "Hidden title", "hidden body", "global");
    let (status, body) = server.api("GET", &format!("/api/v1/records/{}", record.id), None, None);
    assert_eq!(status, 401);
    assert!(!body.contains("Hidden title"));
}

#[test]
fn revoked_token_is_refused_and_changes_nothing() {
    let server = TestServer::start();
    let laptop = server.add_device("laptop");
    server.revoke_device("laptop");

    let (status, _) = server.api(
        "POST",
        "/api/v1/records",
        Some(&laptop),
        Some(content_body("Blocked", "body")),
    );
    assert_eq!(status, 401);
    assert_eq!(server.store().counts().unwrap().total, 0);

    let (status, _) = server.api("GET", "/api/v1/status", Some(server.token()), None);
    assert_eq!(status, 200);
}

#[test]
fn add_assigns_unverified_and_client_source() {
    let server = TestServer::start();

    let (status, body) = server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(content_body("Deploy policy", "deploys weekly")),
    );

    assert_eq!(status, 201);
    let body = parsed(&body);
    assert_eq!(body["record"]["status"], "unverified");
    assert_eq!(body["record"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(body["record"]["sources"][0]["type"], "client");
    assert_eq!(body["record"]["sources"][0]["device"], TEST_DEVICE);
}

#[test]
fn scope_is_canonicalized_on_write() {
    let server = TestServer::start();
    let mut body = content_body("Widget notes", "widget details");
    body["scope"] = json!("github.com/Acme//Widgets.git");

    let (status, response) =
        server.api("POST", "/api/v1/records", Some(server.token()), Some(body));
    assert_eq!(status, 201);
    assert_eq!(
        parsed(&response)["record"]["scope"],
        "github.com/acme/widgets"
    );

    let (status, response) = server.api(
        "GET",
        "/api/v1/search?q=widget&repo=github.com/acme/widgets",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200);
    assert_eq!(parsed(&response)["results"].as_array().unwrap().len(), 1);

    let mut invalid = content_body("Other", "other");
    invalid["scope"] = json!("https://github.com/acme/widgets");
    let (status, _) = server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(invalid),
    );
    assert_eq!(status, 400);
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn client_cannot_send_sources_or_status() {
    let server = TestServer::start();
    let mut body = content_body("Claim", "body");
    body["status"] = json!("confirmed");
    body["sources"] =
        json!([{ "type": "owner", "note": null, "added_at": "2026-12-01T00:00:00Z" }]);

    let (status, response) =
        server.api("POST", "/api/v1/records", Some(server.token()), Some(body));
    assert_eq!(status, 201);
    let response = parsed(&response);
    assert_eq!(response["record"]["status"], "unverified");
    assert_eq!(response["record"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(response["record"]["sources"][0]["type"], "client");
}

#[test]
fn second_edit_from_same_base_is_409_and_first_kept() {
    let server = TestServer::start();
    let (status, response) = server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(content_body("Title", "original")),
    );
    assert_eq!(status, 201);
    let id = parsed(&response)["record"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let mut edit = content_body("Title", "first");
    edit["base_version"] = json!(1);
    let (status, response) = server.api(
        "PUT",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        Some(edit),
    );
    assert_eq!(status, 200);
    assert_eq!(parsed(&response)["record"]["version"], 2);

    let mut stale = content_body("Title", "second");
    stale["base_version"] = json!(1);
    let (status, response) = server.api(
        "PUT",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        Some(stale),
    );
    assert_eq!(status, 409);
    let response = parsed(&response);
    assert_eq!(response["error"], "version_conflict");
    assert_eq!(response["current_version"], 2);

    let (status, response) = server.api(
        "GET",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200);
    assert_eq!(parsed(&response)["body"], "first");
}

#[test]
fn get_unknown_record_is_404() {
    let server = TestServer::start();

    let (status, response) = server.api(
        "GET",
        "/api/v1/records/0123456789",
        Some(server.token()),
        None,
    );

    assert_eq!(status, 404);
    assert_eq!(parsed(&response)["error"], "not_found");
}

#[test]
fn status_reports_device_and_counts() {
    let server = TestServer::start();

    let (status, response) = server.api("GET", "/api/v1/status", Some(server.token()), None);
    assert_eq!(status, 200);
    let response = parsed(&response);
    assert_eq!(response["server_version"], "0.1.0");
    assert_eq!(response["device"], TEST_DEVICE);
    assert_eq!(response["records"]["total"], 0);

    server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(content_body("Counting", "body")),
    );
    let (_, response) = server.api("GET", "/api/v1/status", Some(server.token()), None);
    let response = parsed(&response);
    assert_eq!(response["records"]["total"], 1);
    assert_eq!(response["records"]["unverified"], 1);
}

fn connect(addr: SocketAddr) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(&addr, Duration::from_secs(1))
}

#[test]
fn serve_binds_only_configured_address() {
    let server = TestServer::start();
    let port = server.port();

    let local = SocketAddr::from(([127, 0, 0, 1], port));
    let other = SocketAddr::from(([127, 0, 0, 2], port));

    assert!(connect(local).is_ok());
    let error = connect(other).expect_err("the server must not listen on 127.0.0.2");
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
}

#[test]
fn serve_refuses_all_interfaces() {
    let temp = tempfile::tempdir().unwrap();

    for listen in ["0.0.0.0:0", "[::]:0", "[::ffff:0.0.0.0]:0"] {
        let mut command = ck_command(temp.path());
        command
            .args(["serve", "--listen", listen, "--db"])
            .arg(temp.path().join("ck.db"));
        let finished = run_with_timeout(&mut command, 20);

        assert!(!finished.timed_out, "{listen} timed out");
        assert_eq!(
            finished.output.status.code(),
            Some(2),
            "{listen}: {}",
            String::from_utf8_lossy(&finished.output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&finished.output.stderr).contains("all interfaces"),
            "{listen}"
        );
    }
}

#[test]
fn serve_refuses_without_listen_address() {
    let temp = tempfile::tempdir().unwrap();
    let mut command = ck_command(temp.path());
    command
        .args(["serve", "--db"])
        .arg(temp.path().join("ck.db"));

    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("no listen address"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}

#[test]
fn locked_database_write_is_503_and_writes_nothing() {
    let server = TestServer::start();
    let other = rusqlite::Connection::open(server.db_path()).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let (status, body) = server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(content_body("Locked", "body")),
    );

    assert_eq!(status, 503);
    let body = parsed(&body);
    assert_eq!(body["error"], "store_busy");
    assert!(body["message"].as_str().unwrap().contains("locked"));

    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(server.store().counts().unwrap().total, 0);
}

#[test]
fn corrupt_database_stops_serve_with_cause() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("ck.db");
    std::fs::write(&db, b"this is not a database").unwrap();
    let mut command = ck_command(temp.path());
    command
        .args(["serve", "--db"])
        .arg(&db)
        .args(["--listen", "127.0.0.1:0"]);

    let finished = run_with_timeout(&mut command, 20);

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("file is not a database"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}

#[test]
fn device_add_twice_exits_2() {
    let server = TestServer::start();

    let output = server.ck_db(&["device", "add", TEST_DEVICE]);

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exists"));
}

#[test]
fn device_revoke_unknown_exits_1() {
    let server = TestServer::start();

    let output = server.ck_db(&["device", "revoke", "ghost"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ghost"));
}
