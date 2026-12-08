#![allow(dead_code)]

use super::{TestServer, wait_until};

/// A server config that selects the deterministic test embedder.
pub fn test_hash_config(concepts: &[&[&str]]) -> String {
    let mut text = "[embedding]\nmodel = \"test-hash\"\n".to_string();
    if !concepts.is_empty() {
        let groups: Vec<String> = concepts
            .iter()
            .map(|group| {
                let words: Vec<String> = group.iter().map(|word| format!("{word:?}")).collect();
                format!("[{}]", words.join(", "))
            })
            .collect();
        text.push_str(&format!("concepts = [{}]\n", groups.join(", ")));
    }

    text
}

pub fn wait_embedded(server: &TestServer) {
    wait_until(30, "embedding ready", || {
        let output = server.ck(server.root(), &["status", "--json"]);
        if !output.status.success() {
            return false;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
            return false;
        };
        let embedding = &value["embedding"];

        embedding["state"] == "ready" && embedding["pending"] == 0
    });
}
