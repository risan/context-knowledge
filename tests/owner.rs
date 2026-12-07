mod common;

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use common::{
    OWNER_PASSWORD, TestServer, api_at, ck_bin, ck_command, run_tty, run_with_timeout_stdin,
    test_env,
};
use serde_json::{Value, json};

fn env_refs(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("bad JSON {body:?}: {error}"))
}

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

fn stored_hash(db: &Path) -> Option<String> {
    ck::store::Store::open(db)
        .expect("cannot open the store")
        .owner_password_hash()
        .expect("cannot read the owner hash")
}

fn set_password(dir: &Path, db: &Path, typed: &[&str]) -> common::TtyRun {
    let env = test_env(dir);
    let args = [
        "owner",
        "set-password",
        "--db",
        db.to_str().expect("a UTF-8 database path"),
    ];

    run_tty(ck_bin(), &args, &env_refs(&env), dir, typed, 20)
}

#[test]
fn set_password_prompts_twice_and_stores_hash() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("ck.db");

    let run = set_password(temp.path(), &db, &[OWNER_PASSWORD, OWNER_PASSWORD]);

    assert!(!run.timed_out, "set-password timed out: {}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(run.output.contains("owner password set"), "{}", run.output);
    assert!(!run.output.contains(OWNER_PASSWORD), "{}", run.output);

    let hash = stored_hash(&db).expect("a stored owner hash");
    assert!(ck::owner::verify_password(OWNER_PASSWORD, &hash));
}

#[test]
fn set_password_mismatch_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("ck.db");

    let run = set_password(temp.path(), &db, &[OWNER_PASSWORD, "another password"]);

    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert!(run.output.contains("do not match"), "{}", run.output);
    assert_eq!(stored_hash(&db), None);
}

#[test]
fn set_password_too_short_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("ck.db");
    let short = "elevenchars";

    let run = set_password(temp.path(), &db, &[short, short]);

    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert_eq!(stored_hash(&db), None);
}

#[test]
fn set_password_without_terminal_exits_2() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("ck.db");
    let mut command = ck_command(temp.path());
    command
        .args(["owner", "set-password", "--db"])
        .arg(&db)
        .env("CK_OWNER_PASSWORD", OWNER_PASSWORD);
    let stdin = format!("{OWNER_PASSWORD}\n{OWNER_PASSWORD}\n");

    let finished = run_with_timeout_stdin(&mut command, 20, Some(&stdin));

    assert!(!finished.timed_out);
    assert_eq!(finished.output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&finished.output.stderr).contains("terminal"),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
    assert_eq!(stored_hash(&db), None);
}

fn add_record(server: &TestServer, title: &str, body: &str) -> String {
    let (status, response) = server.api(
        "POST",
        "/api/v1/records",
        Some(server.token()),
        Some(content_body(title, body)),
    );
    assert_eq!(status, 201, "{response}");

    parsed(&response)["record"]["id"]
        .as_str()
        .expect("a record id")
        .to_string()
}

fn get_record(server: &TestServer, id: &str) -> Value {
    let (status, response) = server.api(
        "GET",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{response}");

    parsed(&response)
}

#[test]
fn confirm_api_requires_owner_password() {
    let server = TestServer::start();
    let id = add_record(&server, "Claim", "body");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/confirm"),
        Some(server.token()),
        Some(json!({ "base_version": 1, "note": null })),
    );
    assert_eq!(status, 403);
    assert_eq!(parsed(&response)["error"], "owner_password_required");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/confirm"),
        Some(server.token()),
        Some(json!({ "base_version": 1, "note": null, "owner_password": "wrong password!" })),
    );
    assert_eq!(status, 403);
    assert_eq!(parsed(&response)["error"], "owner_password_invalid");

    let record = get_record(&server, &id);
    assert_eq!(record["version"], 1);
    assert_eq!(record["status"], "unverified");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/confirm"),
        Some(server.token()),
        Some(json!({ "base_version": 1, "note": null, "owner_password": OWNER_PASSWORD })),
    );
    assert_eq!(status, 200, "{response}");
    assert_eq!(parsed(&response)["record"]["status"], "confirmed");
}

#[test]
fn restore_api_requires_owner_password() {
    let server = TestServer::start();
    let id = add_record(&server, "Claim", "first");
    let (status, response) = server.api(
        "PUT",
        &format!("/api/v1/records/{id}"),
        Some(server.token()),
        Some(json!({
            "base_version": 1,
            "kind": "fact",
            "title": "Claim",
            "body": "second",
            "aliases": [],
            "scope": "global",
            "valid_from": null,
            "valid_until": null
        })),
    );
    assert_eq!(status, 200, "{response}");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/restore"),
        Some(server.token()),
        Some(json!({ "base_version": 2, "version": 1 })),
    );
    assert_eq!(status, 403);
    assert_eq!(parsed(&response)["error"], "owner_password_required");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/restore"),
        Some(server.token()),
        Some(json!({ "base_version": 2, "version": 1, "owner_password": "wrong password!" })),
    );
    assert_eq!(status, 403);
    assert_eq!(parsed(&response)["error"], "owner_password_invalid");
    assert_eq!(get_record(&server, &id)["body"], "second");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/restore"),
        Some(server.token()),
        Some(json!({ "base_version": 2, "version": 1, "owner_password": OWNER_PASSWORD })),
    );
    assert_eq!(status, 200, "{response}");
    let response = parsed(&response);
    assert_eq!(response["record"]["body"], "first");
    assert_eq!(response["record"]["version"], 3);
}

#[test]
fn owner_password_not_set_is_403() {
    let server = TestServer::start_without_owner_password();
    let id = add_record(&server, "Claim", "body");

    let (status, response) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/confirm"),
        Some(server.token()),
        Some(json!({ "base_version": 1, "note": null, "owner_password": OWNER_PASSWORD })),
    );

    assert_eq!(status, 403);
    let response = parsed(&response);
    assert_eq!(response["error"], "owner_password_not_set");
    assert!(
        response["message"]
            .as_str()
            .unwrap()
            .contains("ck owner set-password")
    );
    assert_eq!(get_record(&server, &id)["version"], 1);
}

#[test]
fn repeated_wrong_passwords_are_throttled() {
    let server = TestServer::start();
    let id = add_record(&server, "Claim", "body");
    let confirm = |password: &str| {
        server.api(
            "POST",
            &format!("/api/v1/records/{id}/confirm"),
            Some(server.token()),
            Some(json!({ "base_version": 1, "note": null, "owner_password": password })),
        )
    };

    for _ in 0..4 {
        let (status, response) = confirm("wrong password!");
        assert_eq!(status, 403, "{response}");
        assert_eq!(parsed(&response)["error"], "owner_password_invalid");
    }

    let (status, response) = confirm(OWNER_PASSWORD);
    assert_eq!(status, 429, "{response}");
    assert_eq!(parsed(&response)["error"], "owner_throttled");
    assert_eq!(get_record(&server, &id)["version"], 1);

    std::thread::sleep(Duration::from_millis(2200));

    let (status, response) = confirm(OWNER_PASSWORD);
    assert_eq!(status, 200, "{response}");
    assert_eq!(parsed(&response)["record"]["status"], "confirmed");
}

#[test]
fn concurrent_wrong_passwords_never_exceed_the_free_attempts() {
    let server = TestServer::start();
    let id = add_record(&server, "Claim", "body");
    let url = server.url().to_string();
    let token = server.token().to_string();
    let path = format!("/api/v1/records/{id}/confirm");
    let (sender, receiver) = mpsc::channel();

    for _ in 0..8 {
        let sender = sender.clone();
        let url = url.clone();
        let token = token.clone();
        let path = path.clone();
        std::thread::spawn(move || {
            let response = api_at(
                &url,
                "POST",
                &path,
                Some(&token),
                Some(
                    json!({ "base_version": 1, "note": null, "owner_password": "wrong password!" }),
                ),
            );
            let _ = sender.send(response);
        });
    }
    drop(sender);

    let mut rejected = 0;
    let mut throttled = 0;
    for _ in 0..8 {
        let (status, body) = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
        match status {
            403 => {
                assert_eq!(parsed(&body)["error"], "owner_password_invalid");
                rejected += 1;
            }
            429 => {
                assert_eq!(parsed(&body)["error"], "owner_throttled");
                throttled += 1;
            }
            other => panic!("unexpected status {other}: {body}"),
        }
    }

    assert!(rejected <= 4, "rejected {rejected}, throttled {throttled}");
    assert_eq!(rejected + throttled, 8);
    assert_eq!(get_record(&server, &id)["version"], 1);
}

#[test]
fn owner_password_change_applies_without_restart() {
    let server = TestServer::start();
    let id = add_record(&server, "Claim", "body");
    let new_password = "a brand new owner password";
    let run = set_password(
        server.root(),
        server.db_path(),
        &[new_password, new_password],
    );
    assert_eq!(run.exit_code, Some(0), "{}", run.output);

    let confirm = |password: &str| {
        server.api(
            "POST",
            &format!("/api/v1/records/{id}/confirm"),
            Some(server.token()),
            Some(json!({ "base_version": 1, "note": null, "owner_password": password })),
        )
    };

    let (status, response) = confirm(OWNER_PASSWORD);
    assert_eq!(status, 403, "{response}");
    assert_eq!(parsed(&response)["error"], "owner_password_invalid");

    let (status, response) = confirm(new_password);
    assert_eq!(status, 200, "{response}");
}
