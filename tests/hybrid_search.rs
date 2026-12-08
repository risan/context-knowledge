mod common;

use common::TestServer;
use common::embedding::{test_hash_config, wait_embedded};
use common::seed_record;
use serde_json::Value;

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn parsed(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("a JSON body")
}

fn seed_deploy(server: &TestServer) {
    let mut store = server.store();
    seed_record(
        &mut store,
        "Widgets deploys run on Mondays",
        "Production deploys happen on Mondays",
        "global",
    );
}

#[test]
fn search_json_reports_hybrid_and_semantic_match() {
    let server = TestServer::start_with_config(&test_hash_config(&[
        &["deploy", "ship", "release"],
        &["widgets", "gadget"],
        &["monday", "senin"],
    ]));
    seed_deploy(&server);
    wait_embedded(&server);

    let output = server.ck(server.root(), &["search", "--json", "ship gadget senin"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = parsed(&output.stdout);
    assert_eq!(body["fallback"], false);
    assert_eq!(body["fallback_reason"], Value::Null);
    assert_eq!(body["results"][0]["match"], "semantic");
    assert_eq!(
        body["results"][0]["title"],
        "Widgets deploys run on Mondays"
    );
}

#[test]
fn requests_without_semantic_get_keyword() {
    let server = TestServer::start_with_config(&test_hash_config(&[
        &["deploy", "ship", "release"],
        &["widgets", "gadget"],
    ]));
    seed_deploy(&server);
    wait_embedded(&server);

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=ship%20gadget",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let body = parsed(body.as_bytes());
    assert_eq!(body["results"][0]["match"], "keyword");

    let (status, body) = server.api(
        "GET",
        "/api/v1/search?q=ship%20gadget&semantic=true",
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");
    let body = parsed(body.as_bytes());
    assert_eq!(body["results"][0]["match"], "semantic");
}

#[test]
fn model_off_answers_with_the_fallback_flag() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    let mut store = server.store();
    let record = seed_record(&mut store, "Gizmo notes", "gizmo details", "global");

    let output = server.ck(server.root(), &["search", "--json", &record.id]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let body = parsed(&output.stdout);
    assert_eq!(body["results"][0]["id"], record.id);
    assert_eq!(body["results"][0]["match"], "id");
    assert_eq!(body["fallback"], true);
    assert!(
        body["fallback_reason"]
            .as_str()
            .unwrap()
            .contains("turned off")
    );
}

#[test]
fn fallback_output_equals_core_search() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    {
        let mut store = server.store();
        for (title, body) in [
            ("Gizmo notes", "gizmo details for the widgets"),
            ("Widget policy", "widgets deploy on monday"),
            ("Billing batch", "invoices run nightly"),
            ("Cache notes", "redis warm cache"),
            ("Deploy freeze", "no deploys during the freeze"),
            ("Old gizmo", "gizmo history"),
        ] {
            seed_record(&mut store, title, body, "global");
        }
    }
    let queries = ["gizmo", "widgets deploy", "nightly invoices", "redis"];
    let store = server.store();
    for query in queries {
        let params = ck::store::search::SearchParams {
            query: query.to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 5,
        };
        let expected: Vec<String> = store
            .search(&params)
            .unwrap()
            .iter()
            .map(ck::cli::output::search_line)
            .collect();
        let output = server.ck(server.root(), &["search", query]);
        let actual: Vec<String> = stdout_of(&output)
            .lines()
            .map(|line| line.to_string())
            .collect();

        assert_eq!(actual, expected, "query {query:?}");
    }
}

#[test]
fn text_output_format_unchanged() {
    let server = TestServer::start_with_config(&test_hash_config(&[
        &["deploy", "ship"],
        &["widgets", "gadget"],
    ]));
    seed_deploy(&server);
    wait_embedded(&server);

    let output = server.ck(server.root(), &["search", "ship gadget"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let line = stdout_of(&output).lines().next().unwrap().to_string();
    let parts: Vec<&str> = line.split(" — ").collect();
    assert_eq!(parts.len(), 2, "{line}");
    assert!(
        parts[0].contains(" [unverified] global Widgets deploys run on Mondays"),
        "{line}"
    );
    let first = parts[0].split_whitespace().next().unwrap();
    assert_eq!(first.len(), 10, "{line}");
}

#[test]
fn no_result_still_exits_1() {
    let server = TestServer::start_with_config(&test_hash_config(&[]));
    seed_deploy(&server);
    wait_embedded(&server);

    let output = server.ck(server.root(), &["search", "zzqqxx"]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr_of(&output));
    assert!(output.stdout.is_empty(), "{}", stdout_of(&output));
}
