mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ck::consolidate::prompt::REVIEW_MARKER;
use ck::extract::prompt::EXTRACT_MARKER;
use ck::model::{Author, Harness};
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

fn root_of(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn export_clone(root: &Path) -> (PathBuf, PathBuf) {
    let bare = root.join("export.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(root, &bare, &["init", "-q", "--bare", "-b", "main"]);
    let seed = root.join("export-seed");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&seed);
    let finished = run_with_timeout(&mut command, 20);
    assert!(finished.output.status.success());
    std::fs::write(seed.join("README.md"), "seed\n").unwrap();
    git(root, &seed, &["add", "."]);
    commit(root, &seed, "seed");
    git(root, &seed, &["push", "-q", "origin", "main"]);
    let clone = root.join("export-work");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&clone);
    let finished = run_with_timeout(&mut command, 20);
    assert!(finished.output.status.success());

    (bare, clone)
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
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn status_json(server: &TestServer, root: &Path) -> Value {
    let output = server.ck(root, &["status", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    serde_json::from_slice(&output.stdout).unwrap()
}

fn schedule<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|schedule| schedule["name"] == name)
        .unwrap_or_else(|| panic!("no {name} schedule"))
}

#[test]
fn schedules_run_consolidation_and_export_without_a_command() {
    let fake = FakeProvider::start();
    let export_temp = tempfile::tempdir().unwrap();
    let (bare, clone) = export_clone(export_temp.path());
    let config = deepseek_config(
        &fake,
        &format!(
            "\n[consolidation]\nevery = \"2s\"\n[export]\nevery = \"2s\"\ndir = \"{}\"\n",
            clone.display()
        ),
    );
    let server = TestServer::start_with_config(&config);
    let root = server.root().to_path_buf();
    seed_record(
        &mut server.store(),
        "Scheduled record",
        "A record to export.",
        "global",
    );
    let _ = &clone;

    wait_for(30, "the scheduled runs", || {
        let body = status_json(&server, &root);
        schedule(&body, "consolidation")["last_result"] == "ok"
            && schedule(&body, "export")["last_result"] == "ok"
    });
    let body = status_json(&server, &root);
    let consolidation = schedule(&body, "consolidation");
    assert!(consolidation["last_run"].is_number());
    assert!(
        consolidation["next_at"].as_str().unwrap()
            > consolidation["last_started_at"].as_str().unwrap()
    );
    let log = git(&root, &bare, &["log", "--oneline"]);
    assert!(!log.is_empty(), "the export pushed no commit");
    let files = git(&root, &bare, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(files.contains("records/"), "{files}");

    let text = server.ck(&root, &["status"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("schedule consolidation: every 2s"), "{text}");
    assert!(text.contains("schedule export: every 2s"), "{text}");
    assert!(text.contains("next at"), "{text}");
}

#[test]
fn failed_consolidation_is_reported_and_retried_at_the_next_slot() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(
        &fake,
        "\n[consolidation]\nevery = \"2s\"\n",
    ));
    let root = server.root().to_path_buf();
    fake.on(
        EXTRACT_MARKER,
        &extract_json(
            "notes",
            json!([finding_json(
                "fact",
                "Scheduled claim",
                "The scheduled claim.",
                json!([quote_json(0, "notes", false)])
            )]),
        ),
    );
    fake.on_judge_all_new();
    fake.on(REVIEW_MARKER, "{}");
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        None,
        &[(Author::User, Some(ck::model::now()), "notes")],
    );
    wait_for(20, "the extraction", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row("SELECT COUNT(*) FROM records", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
            == 1
    });
    let versions_before: Vec<(String, i64)> = {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        let mut statement = conn.prepare("SELECT id, version FROM records").unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    fake.set_status(Some((500, "down".to_string())));

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = status_json(&server, &root);
        if schedule(&body, "consolidation")["last_result"] == "failed" {
            break;
        }
        if Instant::now() >= deadline {
            let conn = rusqlite::Connection::open(server.db_path()).unwrap();
            let jobs: String = conn
                .query_row(
                    "SELECT group_concat(job_type || ':' || state || ':' || COALESCE(last_error, ''), ' | ') FROM jobs",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            panic!("no failed slot: {body:?} jobs={jobs}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        let mut statement = conn.prepare("SELECT id, version FROM records").unwrap();
        let now: Vec<(String, i64)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(now, versions_before, "a failed run wrote a record");
    }
    let failed = status_json(&server, &root);
    let run = schedule(&failed, "consolidation")["last_run"]
        .as_i64()
        .unwrap();

    fake.set_status(None);
    wait_for(30, "the retried slot", || {
        let body = status_json(&server, &root);
        let schedule = schedule(&body, "consolidation");
        schedule["last_result"] == "ok" && schedule["last_run"] == json!(run)
    });
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let attempts: i64 = conn
        .query_row("SELECT attempts FROM jobs WHERE id = ?1", [run], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(attempts > 1, "the run was not retried");
}

#[test]
fn failed_export_is_reported_and_retried() {
    let fake = FakeProvider::start();
    let export_temp = tempfile::tempdir().unwrap();
    let (_bare, clone) = export_clone(export_temp.path());
    git(
        &root_of(export_temp.path()),
        &clone,
        &["remote", "set-url", "origin", "/nonexistent/export.git"],
    );
    let config = deepseek_config(
        &fake,
        &format!(
            "\n[consolidation]\nevery = \"off\"\n[export]\nevery = \"2s\"\ndir = \"{}\"\n",
            clone.display()
        ),
    );
    let server = TestServer::start_with_config(&config);
    let root = server.root().to_path_buf();

    wait_for(30, "the failed export", || {
        let body = status_json(&server, &root);
        schedule(&body, "export")["last_result"] == "failed"
    });
    let body = status_json(&server, &root);
    let first = schedule(&body, "export")["last_started_at"]
        .as_str()
        .unwrap()
        .to_string();
    let message = schedule(&body, "export")["last_message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(message.contains("git push failed"), "{message}");
    wait_for(30, "a later export slot", || {
        let body = status_json(&server, &root);
        schedule(&body, "export")["last_started_at"]
            .as_str()
            .is_some_and(|started| started > first.as_str())
    });
}

#[test]
fn off_schedules_never_run() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(
        &fake,
        "\n[consolidation]\nevery = \"off\"\n[export]\nevery = \"off\"\n",
    ));
    let root = server.root().to_path_buf();
    // The schedule loop ticks once a second; two ticks with `every = "off"`
    // and no run started is what the test asserts.
    std::thread::sleep(Duration::from_secs(2));

    let body = status_json(&server, &root);
    assert_eq!(schedule(&body, "consolidation")["state"], "off");
    assert_eq!(schedule(&body, "export")["state"], "off");
    assert!(schedule(&body, "consolidation")["last_run"].is_null());
    let text = server.ck(&root, &["status"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("schedule consolidation: off"), "{text}");
}
