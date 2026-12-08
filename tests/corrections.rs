mod common;

use std::process::Output;

use ck::correct::CORRECT_MARKER;
use common::provider::{FakeProvider, deepseek_config};
use common::{TestServer, seed_record, wait_until};
use serde_json::{Value, json};

const NOTE: &str = "the port is 8080, not 8000";

fn answer_for(
    user: &Value,
    text_for_run: impl Fn(usize, usize) -> String,
    title: Option<&str>,
    states: bool,
    quote: Option<&str>,
) -> String {
    let runs = user["marked"]["runs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let replacements: Vec<Value> = runs
        .iter()
        .map(|run| {
            let from = run["from"].as_u64().unwrap_or(0) as usize;
            let to = run["to"].as_u64().unwrap_or(0) as usize;
            json!({"from": from, "to": to, "text": text_for_run(from, to)})
        })
        .collect();

    json!({
        "title": title,
        "replacements": replacements,
        "note_states_change": states,
        "note_quote": quote,
    })
    .to_string()
}

fn flag(server: &TestServer, id: &str, note: &str) -> Output {
    server.ck(server.root(), &["flag", id, "--note", note])
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn job_count(server: &TestServer) -> i64 {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();

    conn.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
        .unwrap()
}

fn correction_jobs(server: &TestServer, id: &str) -> Vec<ck::store::corrections::CorrectionJob> {
    server.store().correction_jobs(id, 20).unwrap()
}

fn seed(server: &TestServer) -> String {
    seed_record(
        &mut server.store(),
        "Server port",
        "The ck server listens on port 8000.",
        "global",
    )
    .id
}

#[test]
fn fake_provider_gets_the_correction_request() {
    let fake = FakeProvider::start();
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(
            user,
            |_, _| "The ck server listens on port 8080.".to_string(),
            None,
            false,
            None,
        )
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);

    let output = flag(&server, &id, NOTE);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    wait_until(20, "the fake provider to see the correction prompt", || {
        fake.requests().iter().any(|request| {
            request.body["messages"][0]["content"]
                .as_str()
                .unwrap_or("")
                .starts_with(CORRECT_MARKER)
        })
    });
}

#[test]
fn flag_queues_a_correction_that_the_builtin_worker_applies_unverified() {
    let fake = FakeProvider::start();
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(
            user,
            |_, _| "The ck server listens on port 8080.".to_string(),
            None,
            true,
            Some("the port is 8080"),
        )
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);

    let output = flag(&server, &id, NOTE);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(text.contains("job "), "{text}");
    assert!(text.contains("queued"), "{text}");

    wait_until(20, "the correction to apply", || {
        server.store().get_record(&id).unwrap().unwrap().version == 2
    });

    let output = server.ck(server.root(), &["get", &id, "--json"]);
    let view = json_of(&output);
    assert_eq!(view["status"], "unverified");
    assert_eq!(view["body"], "The ck server listens on port 8080.");
    assert!(
        view["sources"].as_array().unwrap().iter().any(|source| {
            source["type"] == "client" && source["device"] == common::TEST_DEVICE
        })
    );
    assert_eq!(view["updated_by"]["action"], "correct");
    assert_eq!(view["updated_by"]["device"], Value::Null);
}

#[test]
fn flag_without_a_token_is_refused_and_queues_nothing() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);
    let body = json!({"base_version": 1, "note": NOTE});

    let (status, _) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/flag"),
        None,
        Some(body.clone()),
    );
    assert_eq!(status, 401);
    let revoked = server.add_device("revoked-device");
    server.revoke_device("revoked-device");
    let (status, _) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/flag"),
        Some(&revoked),
        Some(body),
    );
    assert_eq!(status, 401);
    assert_eq!(job_count(&server), 0);
}

#[test]
fn flag_of_an_unknown_record_exits_1() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));

    let output = flag(&server, "0123456789", NOTE);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(job_count(&server), 0);
}

#[test]
fn flag_with_an_empty_note_exits_2_and_queues_nothing() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);

    let output = flag(&server, &id, "");

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("note"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(job_count(&server), 0);
}

#[test]
fn flag_against_a_stale_version_is_409() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);

    let (status, body) = server.api(
        "POST",
        &format!("/api/v1/records/{id}/flag"),
        Some(server.token()),
        Some(json!({"base_version": 0, "note": NOTE})),
    );

    assert_eq!(status, 409, "{body}");
    assert_eq!(job_count(&server), 0);
}

#[test]
fn status_shows_a_failed_correction() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        503,
        r#"{"error":{"message":"unavailable"}}"#.to_string(),
    )));
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let id = seed(&server);

    let output = flag(&server, &id, NOTE);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    wait_until(20, "the correction job to fail", || {
        correction_jobs(&server, &id)
            .iter()
            .any(|job| job.state == ck::api::JobState::Failed)
    });
    let mut jobs = correction_jobs(&server, &id);
    let job = jobs.remove(0);

    let output = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(
        text.contains(&format!("failed {} correction record {}", job.id, id)),
        "{text}"
    );
    assert_eq!(server.store().get_record(&id).unwrap().unwrap().version, 1);
}
