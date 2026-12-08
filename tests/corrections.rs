mod common;

use std::process::Output;

use ck::correct::CORRECT_MARKER;
use ck::model::{Action, Change};
use common::provider::{FakeProvider, deepseek_config};
use common::web::{Web, WebResponse, ensure_owner_password, input_value, textarea_value};
use common::{OWNER_PASSWORD, TestServer, seed_record, wait_until};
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
fn correction_applies_while_the_embedding_model_is_ready() {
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
    // Claims and submits then run under the prepared-passage guard (strict lookups).
    let extra = common::embedding::test_hash_config(&[]);
    let server = TestServer::start_with_config(&deepseek_config(&fake, &extra));
    let id = seed(&server);
    common::embedding::wait_embedded(&server);

    let output = flag(&server, &id, NOTE);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    wait_until(20, "the correction to apply", || {
        server.store().get_record(&id).unwrap().unwrap().version == 2
    });

    let view = json_of(&server.ck(server.root(), &["get", &id, "--json"]));
    assert_eq!(view["body"], "The ck server listens on port 8080.");
    assert_eq!(view["updated_by"]["action"], "correct");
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

fn login(server: &TestServer) -> Web {
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);

    web
}

fn post_pairs(web: &Web, path: &str, pairs: &[(String, String)]) -> WebResponse {
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();

    web.post(path, &refs)
}

fn marking_pairs(
    page: &WebResponse,
    lines: &[usize],
    title: bool,
    note: &str,
) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("csrf".to_string(), input_value(&page.body, "csrf")),
        (
            "base_version".to_string(),
            input_value(&page.body, "base_version"),
        ),
        (
            "base_fingerprint".to_string(),
            input_value(&page.body, "base_fingerprint"),
        ),
        ("note".to_string(), note.to_string()),
    ];
    if title {
        pairs.push(("title".to_string(), "1".to_string()));
    }
    for line in lines {
        pairs.push(("line".to_string(), line.to_string()));
    }

    pairs
}

fn mark(web: &Web, id: &str, lines: &[usize], title: bool, note: &str) -> WebResponse {
    let page = web.get(&format!("/records/{id}"));

    post_pairs(
        web,
        &format!("/records/{id}/corrections"),
        &marking_pairs(&page, lines, title, note),
    )
}

fn web_edit(web: &Web, id: &str, body: &str) -> WebResponse {
    let page = web.get(&format!("/records/{id}/edit"));
    let pairs = vec![
        ("kind".to_string(), input_value(&page.body, "kind")),
        ("title".to_string(), input_value(&page.body, "title")),
        ("scope".to_string(), input_value(&page.body, "scope")),
        ("aliases".to_string(), textarea_value(&page.body, "aliases")),
        (
            "valid_from".to_string(),
            input_value(&page.body, "valid_from"),
        ),
        (
            "valid_until".to_string(),
            input_value(&page.body, "valid_until"),
        ),
        ("body".to_string(), body.to_string()),
        (
            "base_version".to_string(),
            input_value(&page.body, "base_version"),
        ),
        (
            "base_fingerprint".to_string(),
            input_value(&page.body, "base_fingerprint"),
        ),
        ("csrf".to_string(), input_value(&page.body, "csrf")),
    ];

    post_pairs(web, &format!("/records/{id}/edit"), &pairs)
}

fn api_record(server: &TestServer, id: &str, version: Option<i64>) -> Value {
    let path = match version {
        Some(version) => format!("/api/v1/records/{id}?version={version}"),
        None => format!("/api/v1/records/{id}"),
    };
    let (status, body) = server.api("GET", &path, Some(server.token()), None);
    assert_eq!(status, 200, "{body}");

    serde_json::from_str(&body).unwrap()
}

fn wait_version(server: &TestServer, id: &str, version: i64) {
    wait_until(40, "the record version", || {
        server.store().get_record(id).unwrap().unwrap().version >= version
    });
}

fn wait_job(server: &TestServer, id: &str, state: ck::api::JobState) {
    wait_until(40, "the correction job state", || {
        correction_jobs(server, id)
            .iter()
            .any(|job| job.state == state)
    });
}

#[test]
fn marking_two_lines_queues_a_correction_job() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);

    let response = mark(&web, &id, &[2, 3], false, "these lines are wrong");

    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=queued").as_str())
    );
    let jobs = correction_jobs(&server, &id);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].progress.marks.runs, vec![(2, 3)]);
    assert_eq!(jobs[0].progress.origin, ck::correct::Origin::Owner);
    assert_eq!(jobs[0].progress.note, "these lines are wrong");
}

#[test]
fn web_correction_applies_unverified_and_the_page_shows_the_difference() {
    let fake = FakeProvider::start();
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(user, |_, _| "TWO\nTHREE".to_string(), None, false, None)
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);

    assert_eq!(mark(&web, &id, &[2, 3], false, "wrong").status, 303);
    wait_version(&server, &id, 2);
    wait_job(&server, &id, ck::api::JobState::Done);

    let view = api_record(&server, &id, None);
    assert_eq!(view["status"], "unverified");
    assert_eq!(view["body"], "one\nTWO\nTHREE\nfour");
    assert_eq!(view["sources"].as_array().unwrap().len(), 1);

    let page = web.get(&format!("/records/{id}"));
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains(&format!("/records/{id}/diff?from=1&amp;to=2")),
        "{}",
        page.body
    );
    let diff = web.get(&format!("/records/{id}/diff?from=1&to=2"));
    assert!(diff.body.contains("<del>two</del>"), "{}", diff.body);
    assert!(diff.body.contains("<ins>TWO</ins>"), "{}", diff.body);
}

#[test]
fn note_that_states_the_new_content_makes_it_confirmed() {
    let fake = FakeProvider::start();
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(
            user,
            |_, _| "Deploys run on Mondays.".to_string(),
            None,
            true,
            Some("deploys moved to Mondays"),
        )
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Deploy day",
        "Deploys run on Fridays.",
        "global",
    )
    .id;
    let web = login(&server);

    assert_eq!(
        mark(&web, &id, &[1], false, "deploys moved to Mondays").status,
        303
    );
    wait_version(&server, &id, 2);

    let view = api_record(&server, &id, None);
    assert_eq!(view["status"], "confirmed");
    assert_eq!(view["body"], "Deploys run on Mondays.");
    assert!(view["sources"].as_array().unwrap().iter().any(|source| {
        source["type"] == "owner" && source["note"] == "deploys moved to Mondays"
    }));
}

#[test]
fn failed_correction_leaves_the_record_and_offers_retry() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        503,
        r#"{"error":{"message":"unavailable"}}"#.to_string(),
    )));
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(&mut server.store(), "Title", "one\ntwo", "global").id;
    let web = login(&server);

    assert_eq!(mark(&web, &id, &[2], false, "wrong").status, 303);
    wait_job(&server, &id, ck::api::JobState::Failed);
    let mut jobs = correction_jobs(&server, &id);
    let job = jobs.remove(0);
    assert_eq!(api_record(&server, &id, None)["version"], 1);
    let page = web.get(&format!("/records/{id}"));
    assert!(
        page.body
            .contains(&format!("/records/{id}/jobs/{}/retry", job.id)),
        "{}",
        page.body
    );
    assert!(page.body.contains(r#"class="error""#), "{}", page.body);

    fake.set_status(None);
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(user, |_, _| "TWO".to_string(), None, false, None)
    });
    let csrf = input_value(&page.body, "csrf");
    let response = web.post(
        &format!("/records/{id}/jobs/{}/retry", job.id),
        &[("csrf", &csrf)],
    );
    assert_eq!(response.status, 303);
    assert_eq!(
        response.location.as_deref(),
        Some(format!("/records/{id}?notice=retried").as_str())
    );
    wait_version(&server, &id, 2);
    assert_eq!(api_record(&server, &id, None)["body"], "one\nTWO");
    let applied = web.get(&format!("/records/{id}"));
    assert!(
        applied.body.contains("Applied as version 2"),
        "{}",
        applied.body
    );
    assert!(
        !applied.body.contains(r#"class="error""#),
        "a retried and applied job shows no old error: {}",
        applied.body
    );
}

#[test]
fn owner_edit_during_a_correction_is_not_overwritten() {
    let fake = FakeProvider::start();
    fake.set_delay(std::time::Duration::from_secs(3));
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(user, |_, _| "TWO".to_string(), None, false, None)
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);

    assert_eq!(mark(&web, &id, &[2], false, "wrong").status, 303);
    wait_job(&server, &id, ck::api::JobState::Running);
    let edit = web_edit(&web, &id, "one\ntwo\nthree\nFOUR");
    assert_eq!(edit.status, 303, "{}", edit.body);
    wait_version(&server, &id, 3);
    wait_job(&server, &id, ck::api::JobState::Done);

    let view = api_record(&server, &id, None);
    assert_eq!(view["body"], "one\nTWO\nthree\nFOUR");
    let second = api_record(&server, &id, Some(2));
    assert_eq!(second["updated_by"]["device"], "@web");
    assert_eq!(second["updated_by"]["action"], "edit");
    let mut jobs = correction_jobs(&server, &id);
    let job = jobs.remove(0);
    assert_eq!(job.stats.as_ref().unwrap()["from_version"], 2);
}

#[test]
fn owner_edit_of_the_marked_line_turns_the_correction_into_a_conflict() {
    let fake = FakeProvider::start();
    fake.set_delay(std::time::Duration::from_secs(3));
    fake.on_with(CORRECT_MARKER, |user| {
        answer_for(user, |_, _| "TWO".to_string(), None, false, None)
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);

    assert_eq!(mark(&web, &id, &[2], false, "wrong").status, 303);
    wait_job(&server, &id, ck::api::JobState::Running);
    let edit = web_edit(&web, &id, "one\nTWO\nthree\nfour");
    assert_eq!(edit.status, 303, "{}", edit.body);
    wait_job(&server, &id, ck::api::JobState::Failed);

    let view = api_record(&server, &id, None);
    assert_eq!(view["version"], 2);
    assert_eq!(view["body"], "one\nTWO\nthree\nfour");
    let page = web.get(&format!("/records/{id}"));
    assert!(page.body.contains("conflict:"), "{}", page.body);
}

#[test]
fn stale_marking_is_refused() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);
    let page = web.get(&format!("/records/{id}"));
    let mut store = server.store();
    let head = store.get_record(&id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body = "one\nTWO\nthree\nfour".to_string();
    store
        .write_version(
            &id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("owner".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    let response = post_pairs(
        &web,
        &format!("/records/{id}/corrections"),
        &marking_pairs(&page, &[2], false, "wrong"),
    );

    assert_eq!(response.status, 409, "{}", response.body);
    assert!(correction_jobs(&server, &id).is_empty());
}

#[test]
fn marking_after_a_replace_import_is_refused() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(
        &mut server.store(),
        "Title",
        "one\ntwo\nthree\nfour",
        "global",
    )
    .id;
    let web = login(&server);
    let page = web.get(&format!("/records/{id}"));
    let mut store = server.store();
    let mut history = store.record_history(&id).unwrap().unwrap();
    history.versions.last_mut().unwrap().state.content.body = "four\nthree\ntwo\none".to_string();
    store.import_histories(vec![Ok(history)], true).unwrap();

    let response = post_pairs(
        &web,
        &format!("/records/{id}/corrections"),
        &marking_pairs(&page, &[2, 3], false, "wrong"),
    );

    assert_eq!(response.status, 409, "{}", response.body);
    assert!(correction_jobs(&server, &id).is_empty());
}

#[test]
fn marking_nothing_is_refused() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    ensure_owner_password(&server);
    let id = seed_record(&mut server.store(), "Title", "one\ntwo", "global").id;
    let web = login(&server);
    let page = web.get(&format!("/records/{id}"));

    let response = post_pairs(
        &web,
        &format!("/records/{id}/corrections"),
        &marking_pairs(&page, &[], false, "wrong"),
    );

    assert_eq!(response.status, 400, "{}", response.body);
    assert!(correction_jobs(&server, &id).is_empty());
}

fn failed_job_on(server: &TestServer, id: &str) -> i64 {
    use ck::api::ProviderOffer;
    use ck::config::JobSettings;
    use ck::correct::{MarkRequest, Origin};
    use ck::store::corrections::CorrectionRequest;

    let mut store = server.store();
    let head = store.get_record(id).unwrap().unwrap();
    let job = store
        .enqueue_correction(
            &CorrectionRequest {
                record: id.to_string(),
                base_version: head.version,
                base_fingerprint: None,
                marks: MarkRequest::Lines {
                    title: false,
                    lines: vec![1],
                },
                note: "seeded failure".to_string(),
                origin: Origin::Owner,
            },
            ck::model::now(),
        )
        .unwrap();
    let step = store
        .claim_step(
            "seed-worker",
            &[ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 150_000,
            }],
            &JobSettings::default(),
            ck::model::now(),
        )
        .unwrap()
        .unwrap();
    store
        .fail_step(
            job.id,
            &step.lease,
            "seeded failure",
            &JobSettings::default(),
            ck::model::now(),
        )
        .unwrap();

    job.id
}

#[test]
fn retry_of_another_records_job_is_404() {
    // No providers: nothing claims the seeded jobs behind the test's back.
    let server = TestServer::start();
    ensure_owner_password(&server);
    let mine = seed_record(&mut server.store(), "Mine", "one\ntwo", "global").id;
    let other = seed_record(&mut server.store(), "Other", "three\nfour", "global").id;
    let other_job = failed_job_on(&server, &other);
    let web = login(&server);
    let page = web.get(&format!("/records/{mine}"));
    let csrf = input_value(&page.body, "csrf");

    let response = web.post(
        &format!("/records/{mine}/jobs/{other_job}/retry"),
        &[("csrf", &csrf)],
    );

    assert_eq!(response.status, 404, "{}", response.body);
    let job = server.store().correction_job(other_job).unwrap().unwrap();
    assert_eq!(job.state, ck::api::JobState::Failed);

    let own = web.post(
        &format!("/records/{other}/jobs/{other_job}/retry"),
        &[("csrf", &csrf)],
    );
    assert_eq!(own.status, 303, "{}", own.body);
    let job = server.store().correction_job(other_job).unwrap().unwrap();
    assert_eq!(job.state, ck::api::JobState::Pending);
}
