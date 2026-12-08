mod common;

use ck::extract::prompt::JUDGE_MARKER;
use ck::model::{Author, Harness, Source};
use common::embedding::{test_hash_config, wait_embedded};
use common::provider::{
    FakeProvider, deepseek_config, extract_json, finding_json, judge_json, quote_json, seed_session,
};
use common::{TestServer, seed_record};
use serde_json::{Value, json};

fn count(server: &TestServer, table: &str) -> i64 {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();

    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn wait_done(server: &TestServer) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    loop {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        let done: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE state = 'done'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if done >= 1 {
            return;
        }
        if std::time::Instant::now() >= deadline {
            let state: String = conn
                .query_row(
                    "SELECT state || ' ' || step || ' ' || COALESCE(last_error, '') FROM jobs ORDER BY id DESC LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or_else(|_| "no job".to_string());
            panic!("the extraction job did not finish: {state}");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn stats(server: &TestServer) -> Value {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let text: String = conn
        .query_row(
            "SELECT stats FROM jobs WHERE state = 'done' ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();

    serde_json::from_str(&text).unwrap()
}

fn concepts() -> Vec<&'static [&'static str]> {
    vec![
        &["deploy", "deploys", "rilis", "produksi"],
        &["monday", "senin"],
        &["day", "hari"],
    ]
}

fn seed_setup(server: &TestServer) -> String {
    let mut store = server.store();
    let record = seed_record(
        &mut store,
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
        "global",
    );
    for (title, body) in [
        ("Billing batch", "invoices run nightly"),
        ("Cache notes", "redis warm cache"),
        ("Kafka retention", "events stay seven days"),
    ] {
        seed_record(&mut store, title, body, "global");
    }
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[(
            Author::User,
            None,
            "Rilis produksi tiap Senin selalu berjalan",
        )],
    );

    record.state.content.title
}

fn extract_answer() -> String {
    extract_json(
        "Indonesian release note",
        json!([finding_json(
            "fact",
            "Rilis produksi tiap Senin",
            "Rilis ke produksi dilakukan setiap hari Senin.",
            json!([quote_json(
                0,
                "Rilis produksi tiap Senin selalu berjalan",
                true
            )])
        )]),
    )
}

fn judge_answer(user: &Value) -> String {
    let candidates = user["findings"][0]["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let handle = candidates
        .iter()
        .find(|candidate| candidate["title"] == "Deploy day is Monday")
        .unwrap_or_else(|| panic!("the English record is not a candidate: {user}"))["record"]
        .as_str()
        .unwrap()
        .to_string();

    judge_json(json!([
        {"finding": 0, "relation": "same", "record": handle}
    ]))
}

#[test]
fn reworded_finding_merges_as_the_same_fact() {
    let fake = FakeProvider::start();
    fake.on("selalu berjalan", &extract_answer());
    fake.on_with(JUDGE_MARKER, judge_answer);
    let server =
        TestServer::start_with_config(&deepseek_config(&fake, &test_hash_config(&concepts())));
    let title = seed_setup(&server);
    wait_embedded(&server);
    wait_done(&server);

    assert_eq!(count(&server, "records"), 4);
    let store = server.store();
    let record = store
        .get_record(
            &store
                .search(&ck::store::search::SearchParams {
                    query: title,
                    repo: None,
                    all_repos: false,
                    history: false,
                    limit: 1,
                })
                .unwrap()[0]
                .id,
        )
        .unwrap()
        .unwrap();
    assert!(
        record
            .state
            .sources
            .iter()
            .any(|source| matches!(source, Source::Session { session, .. } if session == "s1")),
        "{:?}",
        record.state.sources
    );
    let stats = stats(&server);
    assert_eq!(stats["evidence"], 1, "{stats}");
    assert_eq!(stats["new"], 0, "{stats}");
    let judge_requests = fake
        .requests()
        .iter()
        .filter(|request| request.body.to_string().contains(JUDGE_MARKER))
        .count();
    assert_eq!(judge_requests, 1);
}

#[test]
fn without_vectors_the_reworded_finding_is_new() {
    let fake = FakeProvider::start();
    fake.on("selalu berjalan", &extract_answer());
    fake.on_judge_all_new();
    let server =
        TestServer::start_with_config(&deepseek_config(&fake, "[embedding]\nmodel = \"none\"\n"));
    seed_setup(&server);
    wait_done(&server);

    assert_eq!(count(&server, "records"), 5);
    let judge_requests = fake
        .requests()
        .iter()
        .filter(|request| request.body.to_string().contains(JUDGE_MARKER))
        .count();
    assert_eq!(judge_requests, 0);
}
