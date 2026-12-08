mod common;

use common::TestServer;
use common::embedding::{test_hash_config, wait_embedded};
use common::{seed_record, wait_until};
use serde_json::Value;

fn status_json(server: &TestServer) -> Value {
    let output = server.ck(server.root(), &["status", "--json"]);
    assert!(
        output.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    serde_json::from_slice(&output.stdout).expect("a JSON status")
}

fn seed_three(server: &TestServer) {
    let mut store = server.store();
    for index in 0..3 {
        seed_record(
            &mut store,
            &format!("Note {index}"),
            "deploy on monday",
            "global",
        );
    }
}

#[test]
fn default_config_reports_missing_model() {
    let server = TestServer::start();
    let json = status_json(&server);

    assert_eq!(json["embedding"]["state"], "missing");
    let output = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("run ck model install on the server host"),
        "{text}"
    );
}

#[test]
fn status_shows_ready_and_counts() {
    let server = TestServer::start_with_config(&test_hash_config(&[]));
    seed_three(&server);
    wait_embedded(&server);

    let json = status_json(&server);
    let embedding = &json["embedding"];
    assert!(
        embedding["model"]
            .as_str()
            .unwrap()
            .starts_with("test-hash/")
    );
    assert_eq!(embedding["state"], "ready");
    assert_eq!(embedding["indexed"], 3);
    assert_eq!(embedding["pending"], 0);
    assert_eq!(embedding["dims"], 1024);

    let output = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("embedding: test-hash/"), "{text}");
    assert!(text.contains(" ready; 3 indexed, 0 pending"), "{text}");
    assert!(json["process"]["rss_bytes"].as_u64().unwrap() > 0);
    assert!(
        json["process"]["peak_rss_bytes"].as_u64().unwrap()
            >= json["process"]["rss_bytes"].as_u64().unwrap()
    );
    assert!(text.contains("server memory:"), "{text}");
}

#[test]
fn model_none_reports_disabled() {
    let server = TestServer::start_with_config("[embedding]\nmodel = \"none\"\n");
    wait_until(10, "disabled", || {
        status_json(&server)["embedding"]["state"] == "disabled"
    });

    let output = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("disabled"), "{text}");
}

#[test]
fn corrupt_model_reports_failed_with_error() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("model");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, size) in [
        ("tokenizer.json", 17_082_730_u64),
        ("model_quantized.onnx", 118_308_185_u64),
    ] {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        file.set_len(size).unwrap();
    }
    let server = TestServer::start_with_config(&format!(
        "[embedding]\ndir = {:?}\n",
        dir.display().to_string()
    ));
    wait_until(10, "failed", || {
        status_json(&server)["embedding"]["state"] == "failed"
    });

    let json = status_json(&server);
    assert!(!json["embedding"]["error"].as_str().unwrap().is_empty());
    let output = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains(" failed;"), "{text}");
    assert!(text.contains("Protobuf parsing failed"), "{text}");
}

#[test]
fn model_change_reembeds_in_the_background() {
    let mut server = TestServer::start_with_config(&test_hash_config(&[&["ship", "deploy"]]));
    seed_three(&server);
    wait_embedded(&server);
    let first_model = status_json(&server)["embedding"]["model"]
        .as_str()
        .unwrap()
        .to_string();

    server.stop();
    let path = server.root().join("config").join("ck").join("server.toml");
    std::fs::write(&path, test_hash_config(&[&["ship", "release"]])).unwrap();
    server.restart();
    wait_embedded(&server);

    let json = status_json(&server);
    let second_model = json["embedding"]["model"].as_str().unwrap();
    assert_ne!(first_model, second_model);
    assert_eq!(json["embedding"]["indexed"], 3);
    assert_eq!(json["embedding"]["pending"], 0);
}
