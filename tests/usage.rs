mod common;

use common::{TestServer, seed_record};
use serde_json::Value;

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn status_json(server: &TestServer) -> Value {
    let output = server.ck(server.root(), &["status", "--json"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    serde_json::from_slice(&output.stdout).expect("a JSON status")
}

fn seed_four(server: &TestServer) -> (String, String, String, String) {
    let mut store = server.store();
    let a = seed_record(&mut store, "Gizmo notes", "gizmo alpha", "global");
    let b = seed_record(&mut store, "Gadget notes", "gizmo beta", "global");
    let c = seed_record(&mut store, "Billing batch", "invoices queue", "global");
    let d = seed_record(&mut store, "Cache notes", "redis warm cache", "global");

    (a.id, b.id, c.id, d.id)
}

fn link_consumes(server: &TestServer, id: &str, target: &str) {
    let output = server.ck(server.root(), &["link", id, "consumes", target]);
    assert!(output.status.success(), "{}", stderr_of(&output));
}

#[test]
fn status_shows_counts_and_the_zero_result_query() {
    let server = TestServer::start();
    let (a, b, c, d) = seed_four(&server);
    link_consumes(&server, &a, &c);

    for query in ["gizmo", "gizmo"] {
        let output = server.ck(server.root(), &["search", query]);
        assert!(output.status.success(), "{}", stderr_of(&output));
    }
    let output = server.ck(server.root(), &["get", &a]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    let output = server.ck(server.root(), &["related", &a]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    let output = server.ck(server.root(), &["search", "zzqqxx"]);
    assert_eq!(output.status.code(), Some(1));

    let json = status_json(&server);
    let usage = &json["usage"];
    let item = |id: &str| {
        usage["most_used"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(item(&a)["search_hits"], 2);
    assert_eq!(item(&a)["gets"], 1);
    assert_eq!(item(&b)["search_hits"], 2);
    assert_eq!(item(&c)["related_hits"], 1);
    assert_eq!(usage["most_used"][0]["id"], a);
    assert_eq!(usage["zero_result_queries"][0]["query"], "zzqqxx");
    assert_eq!(usage["zero_result_queries"][0]["all_repos"], false);
    assert_eq!(
        usage["zero_result_queries"][0]["device"],
        common::TEST_DEVICE
    );
    assert!(
        usage["unused"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == d)
    );

    let output = server.ck(server.root(), &["status"]);
    let text = stdout_of(&output);
    assert!(text.contains("most used:"), "{text}");
    assert!(text.contains("zero-result searches:"), "{text}");
    assert!(text.contains("\"zzqqxx\""), "{text}");
    assert!(text.contains(&a), "{text}");
}

#[test]
fn internal_reads_are_not_counted() {
    let server = TestServer::start();
    let (a, b, _, _) = seed_four(&server);

    let output = server.ck(server.root(), &["link", &a, "consumes", &b]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    let json = status_json(&server);
    let used = json["usage"]["most_used"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == a);
    assert!(used.is_none(), "{used:?}");
}

#[test]
fn old_client_get_is_not_counted() {
    let server = TestServer::start();
    let (a, _, _, _) = seed_four(&server);

    let (status, body) = server.api(
        "GET",
        &format!("/api/v1/records/{a}"),
        Some(server.token()),
        None,
    );
    assert_eq!(status, 200, "{body}");

    let json = status_json(&server);
    let used = json["usage"]["most_used"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == a);
    assert!(used.is_none(), "{used:?}");
}

#[test]
fn shutdown_flushes_pending_counts() {
    let mut server = TestServer::start();
    let (a, _, _, _) = seed_four(&server);
    let output = server.ck(server.root(), &["search", "gizmo"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    server.terminate();
    server.restart();

    let json = status_json(&server);
    let used = json["usage"]["most_used"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == a)
        .cloned()
        .unwrap();
    assert_eq!(used["search_hits"], 1);
}

#[test]
fn replace_import_drops_buffered_counts() {
    let server = TestServer::start();
    let (a, _, _, _) = seed_four(&server);
    let output = server.ck(server.root(), &["search", "gizmo"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    let dir = server.root().join("export");
    let output = server.ck_db(&["export", dir.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    let output = server.ck_db(&["import", dir.to_str().unwrap(), "--replace"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    let output = server.ck(server.root(), &["search", "gizmo"]);
    assert!(output.status.success(), "{}", stderr_of(&output));

    let json = status_json(&server);
    let used = json["usage"]["most_used"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == a)
        .cloned()
        .unwrap();
    assert_eq!(used["search_hits"], 1, "{used:?}");
}
