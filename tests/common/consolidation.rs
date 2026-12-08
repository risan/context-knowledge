use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{base_command, run_with_timeout};

/// Maps every title (or zero-result query text) in a claimed step's user
/// message to the handle the model must name.
pub fn handles(prompt: &str) -> BTreeMap<String, String> {
    let message: Value = serde_json::from_str(prompt).unwrap_or(Value::Null);
    let mut handles = BTreeMap::new();
    for item in message["items"].as_array().cloned().unwrap_or_default() {
        if let (Some(title), Some(handle)) = (
            item["record"]["title"].as_str(),
            item["record"]["handle"].as_str(),
        ) {
            handles.insert(title.to_string(), handle.to_string());
        }
        for candidate in item["candidates"].as_array().cloned().unwrap_or_default() {
            if let (Some(title), Some(handle)) =
                (candidate["title"].as_str(), candidate["handle"].as_str())
            {
                handles.insert(title.to_string(), handle.to_string());
            }
        }
    }
    for query in message["queries"].as_array().cloned().unwrap_or_default() {
        if let (Some(text), Some(handle)) = (query["text"].as_str(), query["handle"].as_str()) {
            handles.insert(text.to_string(), handle.to_string());
        }
    }

    handles
}

/// Maps each item's own input record title to its handle. Unlike `handles`, a
/// candidate repeating a title cannot shadow the item's record.
pub fn item_handles(prompt: &str) -> BTreeMap<String, String> {
    let message: Value = serde_json::from_str(prompt).unwrap_or(Value::Null);
    let mut handles = BTreeMap::new();
    for item in message["items"].as_array().cloned().unwrap_or_default() {
        if let (Some(title), Some(handle)) = (
            item["record"]["title"].as_str(),
            item["record"]["handle"].as_str(),
        ) {
            handles.insert(title.to_string(), handle.to_string());
        }
    }

    handles
}

pub fn review_answer(merges: &[(&str, &str)], contradictions: &[(&str, &str)]) -> String {
    let merges: Vec<Value> = merges
        .iter()
        .map(|(a, b)| json!({"records": [a, b], "reason": "the same claim"}))
        .collect();
    let contradictions: Vec<Value> = contradictions
        .iter()
        .map(|(a, b)| json!({"records": [a, b], "reason": "they cannot both be true"}))
        .collect();

    json!({
        "merges": merges,
        "contradictions": contradictions,
        "durable": [],
        "trivial": [],
        "checks": [],
    })
    .to_string()
}

pub fn answer_answer(query: &str, record: Option<&str>) -> String {
    json!({"answers": [{"query": query, "record": record, "reason": "it answers the query"}]})
        .to_string()
}

fn git(root: &Path, dir: &Path, args: &[&str]) {
    let mut command = base_command(root, "git");
    command.current_dir(dir).args(args);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
}

fn commit(root: &Path, dir: &Path, message: &str) {
    git(
        root,
        dir,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

/// A bare repository, a seed clone that pushes `main`, and a work clone whose
/// `origin/HEAD` exists. `main` has `config.toml` (`port = 7878`) and
/// `notes.md` with a private block; `feature` adds `cache = "redis"`, and the
/// work tree has an uncommitted `dirty = true`.
pub fn git_fixture(root: &Path) -> (PathBuf, PathBuf) {
    let bare = root.join("remote.git");
    std::fs::create_dir_all(&bare).expect("cannot create the bare repo");
    git(root, &bare, &["init", "-q", "--bare", "-b", "main"]);
    git(root, &bare, &["config", "uploadpack.allowFilter", "true"]);

    let seed = root.join("seed");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&seed);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git clone failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
    std::fs::write(seed.join("config.toml"), "port = 7878\n").unwrap();
    std::fs::write(
        seed.join("notes.md"),
        "# notes\n<private>\nport 7878 is the admin port\n</private>\n",
    )
    .unwrap();
    git(root, &seed, &["add", "."]);
    commit(root, &seed, "seed");
    git(root, &seed, &["push", "-q", "origin", "main"]);

    let clone = root.join("clone");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&clone);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git clone failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
    git(root, &clone, &["checkout", "-q", "-b", "feature"]);
    let mut text = std::fs::read_to_string(clone.join("config.toml")).unwrap();
    text.push_str("cache = \"redis\"\n");
    std::fs::write(clone.join("config.toml"), &text).unwrap();
    git(root, &clone, &["add", "."]);
    commit(root, &clone, "feature");
    text.push_str("dirty = true\n");
    std::fs::write(clone.join("config.toml"), text).unwrap();
    git(
        root,
        &clone,
        &["remote", "set-url", "origin", "git@github.com:acme/api.git"],
    );

    (bare, clone)
}

fn visit(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            visit(base, &path, out);
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&bytes);
        let hash = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let relative = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
        out.insert(relative, (bytes.len() as u64, hash));
    }
}

/// Every file under `dir`, `.git` included: its length and SHA-256.
pub fn tree_digest(dir: &Path) -> BTreeMap<PathBuf, (u64, String)> {
    let mut out = BTreeMap::new();
    visit(dir, dir, &mut out);

    out
}
