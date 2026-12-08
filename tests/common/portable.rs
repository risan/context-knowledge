use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

use super::{TestServer, base_command, ck_bin, run_with_timeout};

/// Runs `ck` with user and network namespaces so it has no network at all.
pub fn no_network(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    match Command::new("unshare").arg("--version").output() {
        Ok(output) if output.status.success() => {}
        _ => panic!(
            "cannot run `unshare`: network isolation needs util-linux and user namespaces; the no-network check cannot pass"
        ),
    }
    let mut command = base_command(root, "unshare");
    command
        .args(["--user", "--map-root-user", "--net", "--"])
        .arg(ck_bin())
        .args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    let finished = run_with_timeout(&mut command, 60);
    assert!(!finished.timed_out, "ck {args:?} timed out without network");
    let stderr = String::from_utf8_lossy(&finished.output.stderr);
    // `ck` itself exits 1 for "no results"; only unshare's own failure is a fault.
    if finished.output.status.code() == Some(1) && stderr.starts_with("unshare:") {
        panic!(
            "network isolation is unavailable: unshare --user --map-root-user --net failed (allowing user namespaces may be needed): {stderr}"
        );
    }

    finished.output
}

/// Every record's head, every earlier version and its related view, keyed by
/// the id a `ck get --json` or `ck related --json` call was made for.
pub fn views(server: &TestServer, ids: &[String]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for id in ids {
        let output = server.ck(server.root(), &["get", id, "--json"]);
        assert!(
            output.status.success(),
            "get {id} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let current = value["current_version"]
            .as_i64()
            .unwrap_or_else(|| panic!("no current_version for {id}"));
        out.insert(id.clone(), value);
        for version in 1..current {
            let version = version.to_string();
            let output = server.ck(server.root(), &["get", id, "--version", &version, "--json"]);
            assert!(output.status.success(), "get {id} v{version} failed");
            out.insert(
                format!("{id}@{version}"),
                serde_json::from_slice(&output.stdout).unwrap(),
            );
        }
        let output = server.ck(server.root(), &["related", id, "--json"]);
        assert!(
            matches!(output.status.code(), Some(0) | Some(1)),
            "related {id} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        out.insert(
            format!("{id}#related"),
            serde_json::from_slice(&output.stdout).unwrap(),
        );
    }

    out
}
