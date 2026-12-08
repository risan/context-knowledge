mod common;

use ck::api::{ClaimRequest, JobState, ProviderOffer};
use ck::client::Client;
use ck::config::JobSettings;
use ck::model::{Author, Harness};
use common::provider::{extract_json, finding_json, quote_json, seed_session};
use common::{TEST_DEVICE, TestServer, wait_until};
use jiff::Timestamp;
use serde_json::{Value, json};

const CONFIG: &str = "[jobs]\nsettle_minutes = 0\npoll_secs = 1\n";
const T1: &str = "2026-12-01T00:00:00Z";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn turn_text() -> &'static str {
    "We decided: the ck server listens on port 7878."
}

fn seed(server: &TestServer) {
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        Some("github.com/acme/widgets"),
        &[(Author::User, Some(at(T1)), turn_text())],
    );
}

fn enqueue(server: &TestServer) {
    server
        .store()
        .job_tick(
            &JobSettings {
                settle_minutes: 0,
                ..JobSettings::default()
            },
            ck::model::now(),
        )
        .expect("cannot tick the store");
}

fn offer(max_input_chars: usize) -> Value {
    json!({"providers": [{"name": "fake", "max_input_chars": max_input_chars}]})
}

fn claim(server: &TestServer, max_input_chars: usize) -> Value {
    let (status, body) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(offer(max_input_chars)),
    );
    assert_eq!(status, 200, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    response["step"].clone()
}

fn submit(server: &TestServer, job: i64, lease: &str, output: &str) -> (u16, Value) {
    let (status, body) = server.api(
        "POST",
        &format!("/api/v1/jobs/{job}/result"),
        Some(server.token()),
        Some(json!({"lease": lease, "output": output})),
    );

    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn answer() -> String {
    extract_json(
        "One decision.",
        json!([finding_json(
            "decision",
            "Server port",
            "The ck server listens on port 7878.",
            json!([quote_json(0, "the ck server listens on port 7878", true)])
        )]),
    )
}

fn status(server: &TestServer) -> Value {
    let (code, body) = server.api("GET", "/api/v1/status", Some(server.token()), None);
    assert_eq!(code, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn job_routes_require_a_device_token() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);

    let requests = [
        ("/api/v1/jobs/claim", offer(150_000)),
        (
            "/api/v1/jobs/1/result",
            json!({"lease": "x", "output": "y"}),
        ),
        ("/api/v1/jobs/1/fail", json!({"lease": "x", "error": "e"})),
        ("/api/v1/jobs/1/retry", json!({})),
    ];
    for (path, body) in requests {
        let (status, _) = server.api("POST", path, None, Some(body.clone()));
        assert_eq!(status, 401, "{path}");
        let (status, _) = server.api("POST", path, Some("wrong"), Some(body));
        assert_eq!(status, 401, "{path}");
    }

    let job = server.store().job(1).unwrap().unwrap();
    assert_eq!(job.state, JobState::Pending);
    assert_eq!(job.attempts, 0);
}

#[test]
fn claim_rejects_bad_offers() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);

    let seventeen: Vec<Value> = (0..17)
        .map(|index| json!({"name": format!("p{index}"), "max_input_chars": 150_000}))
        .collect();
    let cases = [
        json!({"providers": []}),
        json!({"providers": seventeen}),
        json!({"providers": [{"name": "Bad Name", "max_input_chars": 150_000}]}),
        json!({"providers": [
            {"name": "fake", "max_input_chars": 150_000},
            {"name": "fake", "max_input_chars": 150_000},
        ]}),
        json!({"providers": [{"name": "fake", "max_input_chars": 31_999}]}),
    ];
    for body in cases {
        let (status, _) = server.api(
            "POST",
            "/api/v1/jobs/claim",
            Some(server.token()),
            Some(body.clone()),
        );
        assert_eq!(status, 400, "{body}");
    }
}

#[test]
fn claim_then_result_completes_a_job() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);

    let step = claim(&server, 150_000);
    let lease = step["lease"].as_str().unwrap();
    assert_eq!(step["step"], "extract");
    let (code, body) = submit(&server, 1, lease, &answer());

    assert_eq!(code, 200, "{body}");
    assert_eq!(body["state"], "done");
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn result_with_a_wrong_lease_is_409() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);
    claim(&server, 150_000);

    let (code, body) = submit(&server, 1, "not-the-lease", &answer());

    assert_eq!(code, 409, "{body:?}");
    assert_eq!(body["error"], "lease_lost");
}

#[test]
fn unknown_job_is_404() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);
    claim(&server, 150_000);

    let (code, body) = submit(&server, 99, "lease", &answer());

    assert_eq!(code, 404, "{body:?}");
}

#[test]
fn largest_claim_reaches_the_client() {
    let server = TestServer::start_with_config(CONFIG);
    let long = "𝄞".repeat(17_000);
    let turns: Vec<(Author, Option<Timestamp>, &str)> = (0..60)
        .map(|_| (Author::User, Some(at(T1)), long.as_str()))
        .collect();
    seed_session(&mut server.store(), Harness::Claude, "big", None, &turns);
    enqueue(&server);
    let client = Client::new(server.url().to_string(), server.token().to_string());

    let response = client
        .claim_step(&ClaimRequest {
            providers: vec![ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 1_000_000,
            }],
            repos: Vec::new(),
        })
        .unwrap();

    let step = response.step.expect("a claimed step");
    let total = step.system.chars().count() + step.prompt.chars().count();
    assert!(total <= 1_000_000, "{total}");
}

#[test]
fn oversized_output_fails_the_job_not_the_request() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);
    let step = claim(&server, 150_000);
    let lease = step["lease"].as_str().unwrap();
    let oversized = "\"".repeat(1_048_577);

    let (code, body) = submit(&server, 1, lease, &oversized);
    assert_eq!(code, 200, "{body:?}");
    assert_eq!(body["state"], "failed");
    let body = status(&server);
    assert_eq!(
        body["jobs"]["failed"][0]["last_error"],
        "model output is larger than 1 MiB"
    );
    assert_eq!(server.store().counts().unwrap().total, 0);

    // A request body above the route's limit never reaches the handler. The
    // server answers before the client finishes sending, so the write may fail.
    let _ = claim(&server, 150_000);
    let huge = "a".repeat(9 * 1024 * 1024);
    let body = json!({"lease": "lease", "output": huge}).to_string();
    let code = raw_post_status(&server, "/api/v1/jobs/1/result", &body);
    assert_eq!(code, 413);
}

fn raw_post_status(server: &TestServer, path: &str, body: &str) -> u16 {
    use std::io::{Read, Write};
    use std::time::Duration;

    let address = server.url().trim_start_matches("http://");
    let mut stream = std::net::TcpStream::connect(address).expect("cannot connect");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        server.token(),
        body.len()
    );
    let _ = stream.write_all(request.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);

    response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

#[test]
fn invalid_output_marks_failed_and_status_lists_it() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);
    let step = claim(&server, 150_000);
    let lease = step["lease"].as_str().unwrap();

    let (code, body) = submit(&server, 1, lease, "not json");
    assert_eq!(code, 200, "{body:?}");
    assert_eq!(body["state"], "failed");

    let body = status(&server);
    assert_eq!(body["jobs"]["counts"]["failed"], 1);
    let last_error = body["jobs"]["failed"][0]["last_error"].as_str().unwrap();
    assert!(
        last_error.starts_with("invalid model output"),
        "{last_error}"
    );
    assert_eq!(server.store().counts().unwrap().total, 0);
}

#[test]
fn status_reports_failure_events() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);
    let step = claim(&server, 150_000);
    let lease = step["lease"].as_str().unwrap();
    let (code, _body) = submit(&server, 1, lease, "not json");
    assert_eq!(code, 200);

    let body = status(&server);

    assert_eq!(body["jobs"]["failure_events"], 1);
}

#[test]
fn retry_route_requeues_only_failed_jobs() {
    let server = TestServer::start_with_config(&format!("{CONFIG}extraction = \"fake\"\n"));
    seed(&server);
    enqueue(&server);

    let (code, _) = server.api(
        "POST",
        "/api/v1/jobs/1/retry",
        Some(server.token()),
        Some(json!({})),
    );
    assert_eq!(code, 400);

    let step = claim(&server, 150_000);
    let lease = step["lease"].as_str().unwrap();
    submit(&server, 1, lease, "not json");
    let (code, body) = server.api(
        "POST",
        "/api/v1/jobs/1/retry",
        Some(server.token()),
        Some(json!({})),
    );
    assert_eq!(code, 200, "{body}");
    let view: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(view["state"], "pending");
    assert_eq!(view["route"], "fake");

    let (code, body) = server.api(
        "POST",
        "/api/v1/jobs/99/retry",
        Some(server.token()),
        Some(json!({})),
    );
    assert_eq!(code, 404, "{body}");
}

#[test]
fn crashed_worker_job_returns_to_pending() {
    let server = TestServer::start_with_config(
        "[jobs]\nsettle_minutes = 0\npoll_secs = 1\nstep_timeout_secs = 1\n",
    );
    seed(&server);
    enqueue(&server);
    let step = claim(&server, 150_000);
    assert_eq!(step["step"], "extract");

    wait_until(10, "the leased job to return to pending", || {
        server
            .store()
            .job(1)
            .unwrap()
            .is_some_and(|job| job.state == JobState::Pending && job.attempts == 1)
    });
}

#[test]
fn status_keeps_core_and_collection_fields() {
    let server = TestServer::start_with_config(CONFIG);
    seed(&server);
    enqueue(&server);

    let body = status(&server);

    assert_eq!(body["server_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["device"], TEST_DEVICE);
    for key in [
        "total",
        "unverified",
        "confirmed",
        "outdated",
        "conflict",
        "archived",
    ] {
        assert!(body["records"][key].is_number(), "{key}");
    }
    for key in ["sessions", "runs"] {
        assert!(body["collection"][key].is_object() || body["collection"][key].is_array());
    }
    for key in [
        "counts",
        "waiting_sessions",
        "findings",
        "pending",
        "running",
        "failed",
    ] {
        assert!(!body["jobs"][key].is_null(), "{key}");
    }
    for key in ["pending", "running", "failed", "done"] {
        assert!(body["jobs"]["counts"][key].is_number(), "{key}");
    }
    for key in ["accepted", "rejected", "invalid"] {
        assert!(body["jobs"]["findings"][key].is_number(), "{key}");
    }
    assert_eq!(body["jobs"]["waiting_sessions"], 0);
}

#[test]
fn claim_accepts_repos_and_keeps_the_provider_rule() {
    let server = TestServer::start_with_config(CONFIG);

    let (status, _) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(json!({"providers": [], "repos": ["github.com/acme/api"]})),
    );
    assert_eq!(status, 200);

    let (status, body) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(json!({"providers": []})),
    );
    assert_eq!(status, 400);
    assert!(body.contains("1 to 16 providers are required"), "{body}");

    let (status, _) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(json!({"providers": [], "repos": ["https://github.com/acme/api"]})),
    );
    assert_eq!(status, 400);

    let seventeen: Vec<String> = (0..17)
        .map(|index| format!("github.com/acme/r{index}"))
        .collect();
    let (status, _) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(json!({"providers": [], "repos": seventeen})),
    );
    assert_eq!(status, 400);
}
