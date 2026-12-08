mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use ck::consolidate::prompt::REVIEW_MARKER;
use ck::extract::prompt::EXTRACT_MARKER;
use ck::model::{Author, Harness, RecordState};
use common::consolidation::handles;
use common::provider::{
    FakeProvider, deepseek_config, extract_json, finding_json, quote_json, seed_session,
};
use common::{OWNER_PASSWORD, TestServer};
use serde_json::{Value, json};

fn now_at() -> jiff::Timestamp {
    ck::model::now()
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

fn fixture(fake: &FakeProvider) -> TestServer {
    let server =
        TestServer::start_with_config(&deepseek_config(fake, "consolidation = \"fake\"\n"));
    fake.on(
        EXTRACT_MARKER,
        &extract_json(
            "fixture notes",
            json!([
                finding_json(
                    "fact",
                    "Deploy cadence",
                    "Deploys happen weekly.",
                    json!([quote_json(0, "fixture notes", false)])
                ),
                finding_json(
                    "fact",
                    "Deploy cadence again",
                    "Deploys happen every week.",
                    json!([quote_json(0, "fixture notes", false)])
                ),
                finding_json(
                    "fact",
                    "API port 8080",
                    "The API listens on port 8080.",
                    json!([quote_json(0, "fixture notes", false)])
                ),
                finding_json(
                    "fact",
                    "API port 7878",
                    "The API listens on port 7878.",
                    json!([quote_json(0, "fixture notes", false)])
                ),
                finding_json(
                    "fact",
                    "Freeze",
                    "There is a freeze.",
                    json!([quote_json(0, "fixture notes", false)])
                ),
            ]),
        ),
    );
    fake.on_judge_all_new();
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        None,
        &[(Author::User, Some(now_at()), "fixture notes")],
    );
    wait_for(30, "the extraction", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row("SELECT COUNT(*) FROM records", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
            == 5
    });
    let mut store = server.store();
    let id: String = rusqlite::Connection::open(server.db_path())
        .unwrap()
        .query_row("SELECT id FROM records WHERE title = 'Freeze'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let freeze = store.get_record(&id).unwrap().unwrap();
    let mut content = freeze.state.content.clone();
    content.valid_until = Some(now_at() - jiff::SignedDuration::from_secs(86_400));
    store
        .write_version(
            &id,
            freeze.version,
            RecordState {
                content,
                ..freeze.state.clone()
            },
            &ck::model::Change {
                action: ck::model::Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    fake.on_with(REVIEW_MARKER, |user: &Value| {
        let map = handles(&user.to_string());
        let mut merges = Vec::new();
        let mut contradictions = Vec::new();
        for item in user["items"].as_array().cloned().unwrap_or_default() {
            let record = item["record"]["title"].as_str().unwrap_or("");
            let handle = item["record"]["handle"].as_str().unwrap_or("");
            for candidate in item["candidates"].as_array().cloned().unwrap_or_default() {
                let title = candidate["title"].as_str().unwrap_or("");
                let other = candidate["handle"].as_str().unwrap_or("");
                if record == "Deploy cadence" && title == "Deploy cadence again" {
                    merges.push(json!({"records": [handle, other], "reason": "same cadence"}));
                }
                if record == "API port 8080" && title == "API port 7878" {
                    contradictions.push(json!({"records": [handle, other], "reason": "the port cannot be both"}));
                }
            }
        }
        let _ = map;
        json!({"merges": merges, "contradictions": contradictions, "durable": [], "trivial": [], "checks": []})
            .to_string()
    });

    server
}

fn start_run(server: &TestServer, root: &Path) -> i64 {
    let output = server.ck(root, &["consolidate"]);
    assert!(
        output.status.success(),
        "consolidate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("queued") || text.contains("already"),
        "{text}"
    );
    wait_for(60, "the consolidation run", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM consolidation_runs cr JOIN jobs j ON j.id = cr.job_id
             WHERE j.state = 'done'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            >= 1
    });
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    conn.query_row("SELECT MAX(job_id) FROM consolidation_runs", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn report_json(server: &TestServer, root: &Path, run: Option<i64>) -> Value {
    let mut args = vec!["consolidate", "report"];
    let run_text;
    if let Some(run) = run {
        run_text = run.to_string();
        args.push(&run_text);
    }
    args.push("--json");
    let output = server.ck(root, &args);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("a JSON report")
}

#[test]
fn ck_consolidate_runs_and_reports_with_reason_and_evidence() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    let run = start_run(&server, &root);

    let report = report_json(&server, &root, Some(run));
    assert_eq!(report["summary"]["state"], "done");
    assert!(!report["changes"].as_array().unwrap().is_empty());
    for change in report["changes"].as_array().unwrap() {
        assert!(!change["operations"].as_array().unwrap().is_empty());
        for operation in change["operations"].as_array().unwrap() {
            assert!(!operation["reason"].as_str().unwrap_or("").is_empty());
            assert!(!operation["evidence"].as_array().unwrap().is_empty());
        }
    }
    let text = server.ck(&root, &["consolidate", "report"]);
    assert_eq!(text.status.code(), Some(0));
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("change "), "{text}");
    assert!(text.contains("merge"), "{text}");
    assert!(text.contains("contradiction"), "{text}");
}

fn set_unfinished_sweeps(server: &TestServer, run: i64, names: &[&str]) {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let text: Option<String> = conn
        .query_row(
            "SELECT report FROM consolidation_runs WHERE job_id = ?1",
            [run],
            |row| row.get(0),
        )
        .unwrap();
    let mut report: Value = text
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| json!({}));
    report["sweeps_unfinished"] = json!(names);
    conn.execute(
        "UPDATE consolidation_runs SET report = ?2 WHERE job_id = ?1",
        rusqlite::params![run, report.to_string()],
    )
    .unwrap();
}

#[test]
fn report_shows_unfinished_sweeps() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    let run = start_run(&server, &root);

    let empty = report_json(&server, &root, Some(run));
    assert_eq!(empty["sweeps_unfinished"], json!([]));
    let text = server.ck(&root, &["consolidate", "report"]);
    assert!(
        !String::from_utf8_lossy(&text.stdout).contains("unfinished sweeps:"),
        "a finished report printed an unfinished-sweeps line"
    );

    set_unfinished_sweeps(&server, run, &["expire", "settle"]);
    let report = report_json(&server, &root, Some(run));
    assert_eq!(report["sweeps_unfinished"], json!(["expire", "settle"]));

    let text = server.ck(&root, &["consolidate", "report", &run.to_string()]);
    assert_eq!(text.status.code(), Some(0));
    let text = String::from_utf8_lossy(&text.stdout);
    let line = "unfinished sweeps: expire, settle";
    let line_at = text
        .find(line)
        .unwrap_or_else(|| panic!("no {line:?} in {text}"));
    let summary_at = text
        .find(&format!("run {run} "))
        .unwrap_or_else(|| panic!("no summary in {text}"));
    assert!(summary_at < line_at, "the line is not after the summary");
}

#[test]
fn ck_consolidate_revert_restores_prior_versions() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    let store = server.store();
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let before: Vec<(String, RecordState, i64)> = {
        let mut statement = conn.prepare("SELECT id FROM records ORDER BY seq").unwrap();
        let ids: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        ids.into_iter()
            .map(|id| {
                let record = store.get_record(&id).unwrap().unwrap();
                (id, record.state, record.version)
            })
            .collect()
    };
    let run = start_run(&server, &root);
    let report = report_json(&server, &root, Some(run));
    let changed: Vec<String> = report["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["record"].as_str().unwrap().to_string())
        .collect();
    let duplicate = before
        .iter()
        .find(|(id, _, _)| {
            store.get_record(id).unwrap().unwrap().state.content.title == "Deploy cadence again"
        })
        .map(|(id, _, _)| id.clone())
        .unwrap();
    let history = server.ck(&root, &["search", "Deploy cadence again", "--history"]);
    assert!(String::from_utf8_lossy(&history.stdout).contains(&duplicate));

    let run_text = run.to_string();
    let revert = server.ck_tty(
        &root,
        &["consolidate", "revert", &run_text],
        &[OWNER_PASSWORD],
    );
    assert_eq!(revert.exit_code, Some(0), "{}", revert.output);
    assert!(!revert.timed_out);

    for (id, state, _) in &before {
        if !changed.contains(id) {
            continue;
        }
        let output = server.ck(&root, &["get", id, "--json"]);
        assert_eq!(output.status.code(), Some(0));
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(view["body"], state.content.body);
        assert_eq!(view["status"], state.status.as_str());
        assert_eq!(view["updated_by"]["action"], "revert");
    }
}

#[test]
fn revert_needs_the_owner_password() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    let run = start_run(&server, &root);
    let run_text = run.to_string();
    let before = report_json(&server, &root, Some(run));

    let wrong = server.ck_tty(
        &root,
        &["consolidate", "revert", &run_text],
        &["wrong password"],
    );
    assert_eq!(wrong.exit_code, Some(2), "{}", wrong.output);
    let after = report_json(&server, &root, Some(run));
    assert_eq!(before["changes"], after["changes"]);

    let output = server.ck(&root, &["consolidate", "revert", &run_text]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("needs the owner password typed at a terminal"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn second_consolidate_while_open_reports_it() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    fake.set_delay(Duration::from_secs(2));
    let first = server.ck(&root, &["consolidate"]);
    assert!(first.status.success());
    let second = server.ck(&root, &["consolidate"]);
    assert!(second.status.success());
    let text = String::from_utf8_lossy(&second.stdout);
    assert!(
        text.contains("is already pending") || text.contains("is already running"),
        "{text}"
    );
    fake.set_delay(Duration::ZERO);
    wait_for(60, "the run", || {
        let conn = rusqlite::Connection::open(server.db_path()).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'consolidation' AND state = 'done'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            >= 1
    });
}

#[test]
fn status_shows_the_last_run_and_schedules() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    let run = start_run(&server, &root);

    let output = server.ck(&root, &["status"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("schedule consolidation: every 24h"), "{text}");
    assert!(text.contains("schedule export: not configured"), "{text}");
    assert!(
        text.contains(&format!("consolidation: run {run} done")),
        "{text}"
    );
    assert!(text.contains("change "), "{text}");

    let output = server.ck(&root, &["status", "--json"]);
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(body["schedules"][0]["next_at"].is_string());
    assert_eq!(body["consolidation"]["last_run"]["run"], json!(run));
}

fn collect_keys(value: &Value, keys: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                keys.insert(key.clone());
                collect_keys(value, keys);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_keys(item, keys);
            }
        }
        _ => {}
    }
}

#[test]
fn consolidation_json_fields_appear_in_docs() {
    let fake = FakeProvider::start();
    let server = fixture(&fake);
    let root = server.root().to_path_buf();
    start_run(&server, &root);
    let docs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md"))
        .expect("cannot read docs/json.md");
    let mut keys = BTreeSet::new();
    for output in [
        server.ck(&root, &["status", "--json"]),
        server.ck(&root, &["consolidate", "report", "--json"]),
    ] {
        assert_eq!(output.status.code(), Some(0));
        collect_keys(&serde_json::from_slice(&output.stdout).unwrap(), &mut keys);
    }
    for key in keys {
        assert!(
            docs.contains(&format!("`{key}`")),
            "docs/json.md does not document `{key}`"
        );
    }
}
