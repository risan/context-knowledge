mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use ck::consolidate::prompt::{REVIEW_MARKER, VERIFY_MARKER};
use ck::extract::prompt::EXTRACT_MARKER;
use ck::model::{Author, Harness, Source, Status};
use common::consolidation::{git_fixture, tree_digest};
use common::provider::{
    FakeProvider, deepseek_config, extract_json, finding_json, quote_json, seed_session,
};
use common::{TestServer, base_command, run_with_timeout, seed_record};
use serde_json::{Value, json};

fn git(root: &Path, dir: &Path, args: &[&str]) -> String {
    let mut command = base_command(root, "git");
    command.current_dir(dir).args(args);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );

    String::from_utf8(finished.output.stdout)
        .unwrap()
        .trim()
        .to_string()
}

fn main_sha(root: &Path, clone: &Path) -> String {
    git(
        root,
        clone,
        &["rev-parse", "refs/remotes/origin/HEAD^{commit}"],
    )
}

fn write_client_config(root: &Path, text: &str) {
    let path = root.join("config").join("ck").join("config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn wait_for(secs: u64, what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if check() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn record(server: &TestServer, title: &str) -> ck::store::StoredRecord {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let id: String = conn
        .query_row("SELECT id FROM records WHERE title = ?1", [title], |row| {
            row.get(0)
        })
        .unwrap_or_else(|_| panic!("no record {title}"));

    server.store().get_record(&id).unwrap().unwrap()
}

fn enqueue_gather(
    server: &TestServer,
    record: &ck::store::StoredRecord,
    terms: &[&str],
    paths: &[&str],
) -> i64 {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let progress = json!({
        "run": 0,
        "record": record.id,
        "repo": record.state.content.scope,
        "terms": terms,
        "paths": paths,
        "reason": "test",
        "base_content": record.state.content,
        "evidence": null,
    });
    conn.execute(
        "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
         VALUES ('repo_check', 'pending', '2026-12-01T00:00:00Z', 'gather', ?1,
                 '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', ?2)",
        rusqlite::params![progress.to_string(), record.id],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn job_progress(server: &TestServer, job: i64) -> Value {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let text: String = conn
        .query_row("SELECT progress FROM jobs WHERE id = ?1", [job], |row| {
            row.get(0)
        })
        .unwrap();

    serde_json::from_str(&text).unwrap()
}

fn job_state(server: &TestServer, job: i64) -> (String, Option<String>) {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();

    conn.query_row(
        "SELECT state, last_error FROM jobs WHERE id = ?1",
        [job],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

fn seed_repo_record(server: &TestServer, title: &str, body: &str) -> ck::store::StoredRecord {
    let mut store = server.store();
    seed_record(&mut store, title, body, "github.com/acme/api")
}

#[test]
fn repo_checks_confirm_only_the_default_branch() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    let sha = main_sha(&root, &clone);

    fake.on(
        EXTRACT_MARKER,
        &extract_json(
            "api notes",
            json!([
                finding_json(
                    "fact",
                    "API port is 7878",
                    "The API listens on port 7878.",
                    json!([quote_json(0, "port 7878", false)])
                ),
                finding_json(
                    "fact",
                    "Cache backend is redis",
                    "The cache is redis.",
                    json!([quote_json(0, "redis cache", false)])
                ),
                finding_json(
                    "fact",
                    "API port is 8080",
                    "The API listens on port 8080.",
                    json!([quote_json(0, "port 8080", false)])
                ),
            ]),
        ),
    );
    fake.on_judge_all_new();
    let started = ck::model::now() - jiff::SignedDuration::from_secs(3600);
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        Some("github.com/acme/api"),
        &[(
            Author::User,
            Some(started),
            "port 7878, redis cache, port 8080",
        )],
    );
    wait_for(30, "the extraction", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row("SELECT COUNT(*) FROM records", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
            == 3
    });

    fake.on_with(REVIEW_MARKER, |user: &Value| {
        let mut checks = Vec::new();
        for item in user["items"].as_array().cloned().unwrap_or_default() {
            let title = item["record"]["title"].as_str().unwrap_or("");
            let handle = item["record"]["handle"].as_str().unwrap_or("");
            let terms = if title.contains("7878") {
                vec!["7878"]
            } else if title.contains("redis") {
                vec!["redis"]
            } else {
                vec!["8080"]
            };
            let terms: Vec<Value> = terms.into_iter().map(|term| json!(term)).collect();
            checks.push(json!({
                "record": handle,
                "terms": terms,
                "paths": ["config.toml"],
                "reason": "the config shows it",
            }));
        }

        json!({"checks": checks}).to_string()
    });
    server
        .store()
        .start_consolidation(
            ck::store::consolidation::Trigger::Manual,
            90,
            ck::model::now(),
        )
        .unwrap();
    wait_for(30, "the three checks", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 3
    });

    fake.on_with(VERIFY_MARKER, |user: &Value| {
        let title = user["claim"]["title"].as_str().unwrap_or("");
        let line = user["evidence"]["files"][0]["lines"][0][1]
            .as_str()
            .unwrap_or("port = 7878");
        if title.contains("8080") {
            json!({"result": "contradicted", "quotes": [
                {"path": "config.toml", "line": 1, "text": "port = 7878"}
            ], "reason": "the config says 7878"})
            .to_string()
        } else if title.contains("redis") {
            json!({"result": "supported", "quotes": [
                {"path": "config.toml", "line": 1, "text": "cache = \"redis\""}
            ], "reason": "a lie: the evidence has no such line"})
            .to_string()
        } else {
            json!({"result": "supported", "quotes": [
                {"path": "config.toml", "line": 1, "text": line}
            ], "reason": "the config says 7878"})
            .to_string()
        }
    });

    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );
    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "the repo-only worker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let pending_gather: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check' AND step = 'gather' AND state <> 'done'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending_gather, 0, "a gather was not run");

    wait_for(40, "the three verifies", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check' AND state = 'done'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 3
    });

    let port = record(&server, "API port is 7878");
    assert_eq!(port.state.status, Status::Confirmed);
    assert!(port.state.sources.iter().any(|source| matches!(source,
        Source::RepoCheck { commit, result, .. } if commit == &sha && result == "supported")));
    let redis = record(&server, "Cache backend is redis");
    assert_eq!(
        redis.state.status,
        Status::Unverified,
        "{:?}",
        redis.state.sources
    );
    let old = record(&server, "API port is 8080");
    assert!(
        matches!(old.state.status, Status::Outdated | Status::Conflict),
        "{:?}",
        old.state.status
    );

    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let progress: String = conn
        .query_row(
            "SELECT progress FROM jobs WHERE job_type = 'repo_check' AND record_id = ?1",
            [&redis.id],
            |row| row.get(0),
        )
        .unwrap();
    let progress: Value = serde_json::from_str(&progress).unwrap();
    let evidence = &progress["evidence"];
    assert!(evidence["commit"].is_string(), "{progress}");
    let files = evidence["files"].to_string() + &evidence["matches"].to_string();
    assert!(
        files.contains("7878"),
        "the default branch's config.toml is missing: {evidence}"
    );
    assert!(
        !files.contains("redis"),
        "feature branch content reached the evidence: {evidence}"
    );
    assert!(
        !files.contains("dirty"),
        "uncommitted content reached the evidence: {evidence}"
    );
}

#[test]
fn gather_leaves_the_checkout_untouched() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml"]);
    let before = tree_digest(&clone);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(tree_digest(&clone), before, "the checkout changed");
    let progress = job_progress(&server, job);
    assert!(progress["evidence"]["commit"].is_string());
}

#[test]
fn gather_keeps_private_blocks_out() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["admin", "7878"], &["notes.md"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let progress = job_progress(&server, job).to_string();
    assert!(
        !progress.contains("admin port"),
        "private text reached the evidence"
    );
}

#[test]
fn gather_ignores_inherited_git_variables() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("first"));
    let sha = main_sha(&root, &clone);
    let (_other_bare, other) = git_fixture(&root.join("second"));
    git(
        &root,
        &other,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:acme/other.git",
        ],
    );
    std::fs::write(other.join("config.toml"), "port = 8080\n").unwrap();
    git(&root, &other, &["add", "."]);
    let mut command = base_command(&root, "git");
    command.current_dir(&other).args([
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "-m",
        "other",
    ]);
    assert!(run_with_timeout(&mut command, 20).output.status.success());

    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );
    let git_dir = other.join(".git");
    let output = server.ck_with(
        &root,
        &["worker"],
        &[
            ("GIT_DIR", git_dir.to_str().unwrap()),
            ("GIT_WORK_TREE", other.to_str().unwrap()),
            ("GIT_COMMON_DIR", git_dir.to_str().unwrap()),
        ],
        None,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let progress = job_progress(&server, job);
    assert_eq!(progress["evidence"]["commit"].as_str(), Some(sha.as_str()));
    let text = progress.to_string();
    assert!(text.contains("port = 7878"));
    assert!(!text.contains("8080"));
}

#[test]
fn gather_without_origin_head_fails_with_advice() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    git(&root, &clone, &["remote", "set-head", "origin", "-d"]);
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let (state, error) = job_state(&server, job);
    assert_eq!(state, "failed");
    assert!(
        error
            .unwrap_or_default()
            .contains("remote set-head origin --auto")
    );
}

#[test]
fn replaced_default_branch_commit_does_not_confirm() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    let main = main_sha(&root, &clone);
    let feature = git(&root, &clone, &["rev-parse", "feature"]);
    git(&root, &clone, &["replace", &main, &feature]);
    let record = seed_repo_record(&server, "Cache", "The cache backend is redis.");
    let job = enqueue_gather(&server, &record, &["redis"], &["config.toml"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let progress = job_progress(&server, job);
    assert_eq!(progress["evidence"]["commit"].as_str(), Some(main.as_str()));
    assert_eq!(
        progress["evidence"]["matches"].as_array().map(Vec::len),
        Some(0)
    );
}

#[test]
fn partial_clone_is_refused_untouched() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (bare, _clone) = git_fixture(&root.join("fixture"));
    let partial = root.join("partial");
    let mut command = base_command(&root, "git");
    command
        .args(["clone", "-q", "--filter=blob:none"])
        .arg(format!("file://{}", bare.display()))
        .arg(&partial);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "{}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
    git(
        &root,
        &partial,
        &["remote", "set-url", "origin", "git@github.com:acme/api.git"],
    );
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", partial.display()),
    );
    let before = tree_digest(&partial);

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let (state, error) = job_state(&server, job);
    assert_eq!(state, "failed");
    assert!(error.unwrap_or_default().contains("is a partial clone"));
    assert_eq!(
        tree_digest(&partial),
        before,
        "the partial clone was touched"
    );
}

#[test]
fn gather_runs_no_configured_helpers() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    // origin/HEAD becomes a "signed" commit: a crafted gpgsig header, no real gpg.
    let tree = git(
        &root,
        &clone,
        &["rev-parse", "refs/remotes/origin/main^{tree}"],
    );
    let parent = git(&root, &clone, &["rev-parse", "refs/remotes/origin/main"]);
    let commit_text = format!(
        "tree {tree}\nparent {parent}\n\
         author Fixture <fixture@example.com> 1765000000 +0000\n\
         committer Fixture <fixture@example.com> 1765000000 +0000\n\
         gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAABCAAdFiEEnotarealsignature\n -----END PGP SIGNATURE-----\n\n\
         signed commit\n"
    );
    let commit_file = root.join("signed-commit.txt");
    std::fs::write(&commit_file, commit_text).unwrap();
    let signed = git(
        &root,
        &clone,
        &[
            "hash-object",
            "-t",
            "commit",
            "-w",
            commit_file.to_str().unwrap(),
        ],
    );
    git(
        &root,
        &clone,
        &["update-ref", "refs/remotes/origin/main", &signed],
    );
    let marker = root.join("helper-ran");
    let stub = root.join("stub.sh");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\necho ran >> {}\n", marker.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&stub).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&stub, permissions).unwrap();
    git(&root, &clone, &["config", "log.showSignature", "true"]);
    git(
        &root,
        &clone,
        &["config", "gpg.program", stub.to_str().unwrap()],
    );
    git(
        &root,
        &clone,
        &["config", "core.fsmonitor", stub.to_str().unwrap()],
    );
    git(
        &root,
        &clone,
        &["config", "core.pager", stub.to_str().unwrap()],
    );
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(!marker.exists(), "a configured git helper ran");
    let evidence = &job_progress(&server, job)["evidence"];
    assert_eq!(evidence["commit"], signed.as_str());
    assert_eq!(
        evidence["committed_at"],
        jiff::Timestamp::from_second(1_765_000_000)
            .unwrap()
            .to_string()
    );
}

#[test]
fn worker_with_repos_only_runs() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (_bare, clone) = git_fixture(&root.join("fixture"));
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn worker_without_providers_or_repos_exits_2() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    write_client_config(&root, "");

    let output = server.ck(&root, &["worker"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no providers configured"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_repo_without_identity_exits_2() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let dir = root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let mut command = base_command(&root, "git");
    command.current_dir(&dir).args(["init", "-q"]);
    assert!(run_with_timeout(&mut command, 20).output.status.success());
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", dir.display()),
    );

    let output = server.ck(&root, &["worker"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("has no origin remote identity"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_file_too_large_to_scan_is_dropped_not_fatal() {
    let server = TestServer::start();
    let root = server.root().to_path_buf();
    let (bare, clone) = git_fixture(&root.join("fixture"));
    // A 9 MiB text file on the default branch, larger than the scan limit and
    // than the process output limit, that also matches the search term.
    let seed = root.join("fixture").join("seed");
    let mut text = String::new();
    while text.len() < 9 * 1024 * 1024 {
        text.push_str("filler line without the term\n");
    }
    text.push_str("port 7878 appears in the big file\n");
    std::fs::write(seed.join("big.txt"), text).unwrap();
    git(&root, &seed, &["add", "big.txt"]);
    git(
        &root,
        &seed,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
            "commit",
            "-q",
            "-m",
            "big file",
        ],
    );
    git(&root, &seed, &["push", "-q", "origin", "main"]);
    git(
        &root,
        &clone,
        &[
            "fetch",
            "-q",
            bare.to_str().unwrap(),
            "+main:refs/remotes/origin/main",
        ],
    );
    let record = seed_repo_record(&server, "Port", "The API listens on port 7878.");
    let job = enqueue_gather(&server, &record, &["7878"], &["config.toml", "big.txt"]);
    write_client_config(
        &root,
        &format!("[checks]\nrepos = [\"{}\"]\n", clone.display()),
    );

    let output = server.ck(&root, &["worker"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let (state, error) = job_state(&server, job);
    assert_ne!(state, "failed", "{error:?}");
    let evidence = &job_progress(&server, job)["evidence"];
    let matches = evidence["matches"].as_array().unwrap();
    assert!(matches.iter().any(|entry| entry["path"] == "config.toml"));
    assert!(!matches.iter().any(|entry| entry["path"] == "big.txt"));
    let files = evidence["files"].as_array().unwrap();
    let big = files.iter().find(|file| file["path"] == "big.txt").unwrap();
    assert_eq!(big["kind"], "binary");
    assert!(big["lines"].as_array().unwrap().is_empty());
}
