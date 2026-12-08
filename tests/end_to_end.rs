mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use ck::api::JobState;
use ck::collect::state::Position;
use ck::config::JobSettings;
use ck::consolidate::prompt::REVIEW_MARKER;
use ck::correct::CORRECT_MARKER;
use ck::model::{Author, Harness};
use ck::portable::format;
use common::consolidation::review_answer;
use common::embedding::{test_hash_config, wait_embedded};
use common::portable::{no_network, views};
use common::provider::{FakeProvider, extract_json, finding_json};
use common::sessions::{
    CollectHome, FixtureTurn, append_claude, append_codex, append_omp, append_opencode,
    claude_session, codex_session, omp_session, opencode_db, opencode_session,
};
use common::web::{Web, input_value};
use common::{OWNER_PASSWORD, TestServer, base_command, ck_bin, run_with_timeout, wait_until};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

const KEY: &str = "sk-test-0123456789abcdefghij";
const REPO: &str = "github.com/acme/widgets";

// One fact per harness; the query words below are absent from every stored
// title, body and alias and only reach the fact through the concept groups.
const CLAUDE_TITLE: &str = "Quartz cache flush";
const CLAUDE_BODY: &str = "Quartz cache flush hourly.";
const CLAUDE_QUERY: &str = "gizmo hoard purge periodic";
const CODEX_TITLE: &str = "Amber ledger rotate";
const CODEX_BODY: &str = "Amber ledger rotate weekly.";
const CODEX_QUERY: &str = "sienna bookkeeper twirl hebdomadal";
const OMP_TITLE: &str = "Cobalt ingress quota";
const OMP_BODY: &str = "Cobalt ingress quota doubles nightly.";
const OMP_QUERY: &str = "azure entry allowance nocturnal";
const OPENCODE_TITLE: &str = "Ember shard retention";
const OPENCODE_BODY: &str = "Ember shard retention lasts fortnightly.";
const OPENCODE_QUERY: &str = "crimson fragment keep biweekly";

const SCRATCH_TITLE: &str = "Scratch note";
const SCRATCH_BODY: &str = "Scratch note for the fixture run.";

const CLAUDE_FACT: &str = "E2INIT-CLAUDE-FACT";
const SCRATCH_MARKER: &str = "E2INIT-CLAUDE-SCRATCH";
const CODEX_FACT: &str = "E2INIT-CODEX-FACT";
const OMP_FACT: &str = "E2INIT-OMP-FACT";
const OPENCODE_FACT: &str = "E2INIT-OPENCODE-FACT";
const CLAUDE_APPENDED: &str = "E2APPEND-CLAUDE";
const CODEX_APPENDED: &str = "E2APPEND-CODEX";
const OMP_APPENDED: &str = "E2APPEND-OMP";
const OPENCODE_APPENDED: &str = "E2APPEND-OPENCODE";

const CLAUDE_FACT_TEXT: &str =
    "E2INIT-CLAUDE-FACT the quartz cache flush runs hourly in the fixture";
const SCRATCH_TEXT: &str = "E2INIT-CLAUDE-SCRATCH scratch note for the fixture run";
const CODEX_FACT_TEXT: &str = "E2INIT-CODEX-FACT the amber ledger rotate weekly in the fixture";
const OMP_FACT_TEXT: &str =
    "E2INIT-OMP-FACT the cobalt ingress quota doubles nightly in the fixture";
const OPENCODE_FACT_TEXT: &str =
    "E2INIT-OPENCODE-FACT the ember shard retention lasts fortnightly in the fixture";
const CLAUDE_APPENDED_TEXT: &str = "E2APPEND-CLAUDE a follow-up turn from the fixture";
const CODEX_APPENDED_TEXT: &str = "E2APPEND-CODEX a follow-up turn from the fixture";
const OMP_APPENDED_TEXT: &str = "E2APPEND-OMP a follow-up turn from the fixture";
const OPENCODE_APPENDED_TEXT: &str = "E2APPEND-OPENCODE a follow-up turn from the fixture";

const CODEX_CORRECTED: &str = "Amber ledger rotate monthly.";
const OMP_CORRECTED: &str = "Cobalt ingress quota triples nightly.";

const CONCEPTS: &[&[&str]] = &[
    &["quartz", "gizmo"],
    &["cache", "hoard"],
    &["flush", "purge"],
    &["hourly", "periodic"],
    &["amber", "sienna"],
    &["ledger", "bookkeeper"],
    &["rotate", "twirl"],
    &["weekly", "hebdomadal"],
    &["cobalt", "azure"],
    &["ingress", "entry"],
    &["quota", "allowance"],
    &["nightly", "nocturnal"],
    &["ember", "crimson"],
    &["shard", "fragment"],
    &["retention", "keep"],
    &["fortnightly", "biweekly"],
];

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn off_schedules() -> &'static str {
    "[consolidation]\nevery = \"off\"\n[export]\nevery = \"off\"\n"
}

fn server_config(schedules: &str) -> String {
    format!(
        "[jobs]\nsettle_minutes = 0\npoll_secs = 1\n{}{schedules}",
        test_hash_config(CONCEPTS)
    )
}

fn write_server_config(server: &TestServer, schedules: &str) {
    let path = server.root().join("config/ck/server.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, server_config(schedules)).unwrap();
}

fn seed_harness_dirs(home: &CollectHome) {
    for directory in [".claude", ".codex", ".omp/agent", "config/opencode"] {
        std::fs::create_dir_all(home.home().join(directory)).unwrap();
    }
}

fn setup(home: &CollectHome, server: &TestServer) -> Output {
    home.ck(
        server,
        &["setup", "--server", server.url()],
        Some(&format!("{}\n", server.token())),
    )
}

fn setup_at(home: &CollectHome) -> Timestamp {
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .expect("cannot open the collect state");

    state.setup_at().expect("a recorded setup time")
}

fn checkpoint(home: &CollectHome, harness: Harness, session: &str) -> Option<Position> {
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .expect("cannot open the collect state");

    state.position(harness, session)
}

fn job_settings() -> JobSettings {
    JobSettings {
        settle_minutes: 0,
        poll_secs: 1,
        ..JobSettings::default()
    }
}

fn jobs(server: &TestServer) -> ck::api::JobsStatus {
    server
        .store()
        .jobs_status(&job_settings(), ck::model::now())
        .expect("cannot read the job status")
}

fn drain_jobs(home: &CollectHome, server: &TestServer) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            Instant::now() < deadline,
            "the jobs did not settle within 60 s: {}",
            serde_json::to_string(&jobs(server)).unwrap()
        );
        let output = home.ck(server, &["worker"], None);
        assert!(
            output.status.success(),
            "ck worker failed: {}",
            stderr_of(&output)
        );
        let status = jobs(server);
        assert_eq!(
            status.counts.failed,
            0,
            "a job failed: {}",
            serde_json::to_string(&status).unwrap()
        );
        if status.counts.pending == 0 && status.counts.running == 0 && status.waiting_sessions == 0
        {
            assert!(
                Instant::now() <= deadline,
                "the jobs settled after the 60 s deadline: {}",
                serde_json::to_string(&status).unwrap()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn record_by_title(server: &TestServer, title: &str) -> String {
    let store = server.store();
    for id in store.record_ids().expect("cannot read the record ids") {
        let record = store.get_record(&id).unwrap().expect("a listed record");
        if record.state.content.title == title {
            return id;
        }
    }
    panic!("no record titled {title:?}");
}

fn version_total(server: &TestServer, ids: &[String]) -> i64 {
    let store = server.store();
    ids.iter()
        .map(|id| {
            store
                .record_history(id)
                .unwrap()
                .expect("a listed record history")
                .versions
                .len() as i64
        })
        .sum()
}

/// Each record's session sources, with their ordered quotes.
fn session_sources(
    server: &TestServer,
    ids: &[String],
) -> BTreeMap<String, Vec<ck::model::Source>> {
    let store = server.store();
    ids.iter()
        .map(|id| {
            let record = store.get_record(id).unwrap().expect("a listed record");
            let sources: Vec<ck::model::Source> = record
                .state
                .sources
                .into_iter()
                .filter(|source| matches!(source, ck::model::Source::Session { .. }))
                .collect();
            (id.clone(), sources)
        })
        .collect()
}

fn get_json(server: &TestServer, id: &str) -> Value {
    let output = server.ck(server.root(), &["get", id, "--json"]);
    assert!(
        output.status.success(),
        "get {id} failed: {}",
        stderr_of(&output)
    );
    serde_json::from_slice(&output.stdout).expect("a JSON record view")
}

fn get_version_json(server: &TestServer, id: &str, version: i64) -> Value {
    let version = version.to_string();
    let output = server.ck(server.root(), &["get", id, "--version", &version, "--json"]);
    assert!(
        output.status.success(),
        "get {id} v{version} failed: {}",
        stderr_of(&output)
    );
    serde_json::from_slice(&output.stdout).expect("a JSON record view")
}

fn record_titles(server: &TestServer) -> BTreeSet<String> {
    let store = server.store();
    store
        .record_ids()
        .unwrap()
        .into_iter()
        .map(|id| {
            store
                .get_record(&id)
                .unwrap()
                .expect("a listed record")
                .state
                .content
                .title
        })
        .collect()
}

/// Maps each item's own input record title to its handle. Unlike
/// `common::consolidation::handles`, a candidate repeating a title cannot
/// shadow the item's record.
fn item_handles(prompt: &str) -> BTreeMap<String, String> {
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

fn turn_quote(user: &Value, marker: &str) -> Value {
    let turns = user["turns"].as_array().expect("an extraction prompt");
    let turn = turns
        .iter()
        .find(|turn| {
            turn["text"]
                .as_str()
                .is_some_and(|text| text.contains(marker))
        })
        .unwrap_or_else(|| panic!("no uploaded turn holds {marker}"));

    json!({"turn": turn["turn"], "text": turn["text"], "states_fact": true})
}

fn one_finding(user: &Value, marker: &str, title: &str, body: &str) -> String {
    extract_json(
        "fixture session",
        json!([finding_json(
            "fact",
            title,
            body,
            json!([turn_quote(user, marker)])
        )]),
    )
}

fn fixture_provider(fake: &FakeProvider) {
    // These prompts repeat recorded quotes, which hold the extraction markers,
    // so the correction and consolidation rules must come first.
    fake.on_judge_all_new();
    fake.on_with(CORRECT_MARKER, |user| {
        let title = user["record"]["title"].as_str().unwrap_or("");
        let body = match title {
            CODEX_TITLE => CODEX_CORRECTED,
            OMP_TITLE => OMP_CORRECTED,
            _ => "changed by the fixture",
        };
        let agent = user["note_by"] == json!("agent");
        let note = user["note"].as_str().unwrap_or("");
        let runs = user["marked"]["runs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let replacements: Vec<Value> = runs
            .iter()
            .map(|run| json!({"from": run["from"], "to": run["to"], "text": body}))
            .collect();

        json!({
            "title": Value::Null,
            "replacements": replacements,
            "note_states_change": agent,
            "note_quote": if agent { json!(note) } else { Value::Null },
        })
        .to_string()
    });
    fake.on_with(REVIEW_MARKER, |user| {
        let handles = item_handles(&user.to_string());
        match handles.get(SCRATCH_TITLE) {
            Some(handle) => json!({
                "merges": [],
                "contradictions": [],
                "durable": [],
                "trivial": [{
                    "record": handle,
                    "reason": "a one-off scratch note has no lasting value",
                }],
                "checks": [],
            })
            .to_string(),
            None => review_answer(&[], &[]),
        }
    });
    fake.on_with(CLAUDE_FACT, |user| {
        extract_json(
            "the fixture session mentions a cache flush and a scratch note",
            json!([
                finding_json(
                    "fact",
                    CLAUDE_TITLE,
                    CLAUDE_BODY,
                    json!([turn_quote(user, CLAUDE_FACT)])
                ),
                finding_json(
                    "fact",
                    SCRATCH_TITLE,
                    SCRATCH_BODY,
                    json!([turn_quote(user, SCRATCH_MARKER)])
                ),
            ]),
        )
    });
    fake.on_with(CODEX_FACT, |user| {
        one_finding(user, CODEX_FACT, CODEX_TITLE, CODEX_BODY)
    });
    fake.on_with(OMP_FACT, |user| {
        one_finding(user, OMP_FACT, OMP_TITLE, OMP_BODY)
    });
    fake.on_with(OPENCODE_FACT, |user| {
        one_finding(user, OPENCODE_FACT, OPENCODE_TITLE, OPENCODE_BODY)
    });
    for marker in [
        CLAUDE_APPENDED,
        CODEX_APPENDED,
        OMP_APPENDED,
        OPENCODE_APPENDED,
    ] {
        fake.on(
            marker,
            &extract_json("appended fixture turns hold no new finding", json!([])),
        );
    }
}

fn status_json(server: &TestServer) -> Value {
    let output = server.ck(server.root(), &["status", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    serde_json::from_slice(&output.stdout).expect("a JSON status body")
}

fn schedule<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["schedules"]
        .as_array()
        .expect("a schedules array")
        .iter()
        .find(|schedule| schedule["name"] == name)
        .unwrap_or_else(|| panic!("no {name} schedule"))
}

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
        .expect("a UTF-8 git output")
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

/// A bare origin, a seed clone that pushes `main`, and the work clone the
/// scheduled export writes and pushes.
fn export_clone(root: &Path) -> (PathBuf, PathBuf) {
    let bare = root.join("export.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(root, &bare, &["init", "-q", "--bare", "-b", "main"]);
    let seed = root.join("export-seed");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&seed);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git clone failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );
    std::fs::write(seed.join("README.md"), "seed\n").unwrap();
    git(root, &seed, &["add", "."]);
    commit(root, &seed, "seed");
    git(root, &seed, &["push", "-q", "origin", "main"]);
    let clone = root.join("export-work");
    let mut command = base_command(root, "git");
    command.args(["clone", "-q"]).arg(&bare).arg(&clone);
    let finished = run_with_timeout(&mut command, 20);
    assert!(
        finished.output.status.success(),
        "git clone failed: {}",
        String::from_utf8_lossy(&finished.output.stderr)
    );

    (bare, clone)
}

/// Reads `path` from the bare origin's `main` branch.
fn pushed_file(root: &Path, bare: &Path, path: &str) -> String {
    git(root, bare, &["show", &format!("main:{path}")])
}

fn session_rows(server: &TestServer) -> Vec<ck::api::SessionSummary> {
    server.store().list_sessions(false, 500).unwrap()
}

fn row_for<'a>(
    rows: &'a [ck::api::SessionSummary],
    harness: Harness,
    session: &str,
) -> &'a ck::api::SessionSummary {
    rows.iter()
        .find(|row| row.harness == harness && row.session == session)
        .unwrap_or_else(|| panic!("no {harness:?} session {session}"))
}

#[test]
fn session_to_restored_export() {
    let fake = FakeProvider::start();
    fixture_provider(&fake);
    let mut server = TestServer::start_with_config(&server_config(off_schedules()));
    let home = CollectHome::new();
    seed_harness_dirs(&home);
    home.write_config(&format!(
        "[providers.fake]\nkind = \"deepseek\"\nbase_url = \"{}\"\napi_key = \"{KEY}\"\n",
        fake.url()
    ));

    // D1: setup installs the timer and the service, and keeps the provider table.
    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let first_setup_at = setup_at(&home);
    let config_text = std::fs::read_to_string(home.home().join("config/ck/config.toml")).unwrap();
    assert!(config_text.contains("[providers.fake]"), "{config_text}");
    assert!(
        config_text.contains(&format!("server = \"{}\"", server.url())),
        "{config_text}"
    );
    let service =
        std::fs::read_to_string(home.home().join("config/systemd/user/ck-collect.service"))
            .unwrap();
    assert!(
        service.contains(&format!("ExecStart=\"{}\" collect", ck_bin())),
        "{service}"
    );
    assert!(
        service.contains("UnsetEnvironment=CK_SERVER CK_TOKEN"),
        "{service}"
    );
    assert!(service.contains("Environment=\"CK_CONFIG="), "{service}");
    let timer =
        std::fs::read_to_string(home.home().join("config/systemd/user/ck-collect.timer")).unwrap();
    assert!(timer.contains("OnCalendar=*:0/15"), "{timer}");
    assert!(timer.contains("Persistent=true"), "{timer}");
    assert!(timer.contains("WantedBy=timers.target"), "{timer}");
    assert_eq!(
        home.systemctl_calls(),
        [
            "--user daemon-reload",
            "--user enable --now ck-collect.timer"
        ]
    );

    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = first_setup_at + SignedDuration::from_secs(1);
    let claude = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User(CLAUDE_FACT_TEXT),
            FixtureTurn::User(SCRATCH_TEXT),
        ],
    );
    let codex = codex_session(
        home.home(),
        &cwd,
        "codex-1",
        start,
        &[FixtureTurn::User(CODEX_FACT_TEXT)],
        None,
        None,
    );
    let omp = omp_session(
        home.home(),
        &cwd,
        "omp-1",
        start,
        &[FixtureTurn::User(OMP_FACT_TEXT)],
    );
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-1",
        None,
        &cwd,
        start,
        &[FixtureTurn::User(OPENCODE_FACT_TEXT)],
    );

    let output = home.run_unit(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 4 sessions, 5 turns"),
        "{}",
        stdout_of(&output)
    );
    let sessions = session_rows(&server);
    assert_eq!(sessions.len(), 4, "{sessions:?}");
    assert_eq!(
        row_for(&sessions, Harness::Claude, "claude-1").turn_count,
        2
    );
    for (harness, session) in [
        (Harness::Codex, "codex-1"),
        (Harness::Omp, "omp-1"),
        (Harness::Opencode, "opencode-1"),
    ] {
        assert_eq!(row_for(&sessions, harness, session).turn_count, 1);
    }
    for row in &sessions {
        assert_eq!(row.repo.as_deref(), Some(REPO), "{:?}", row.harness);
        assert_eq!(row.cwd, cwd);
    }

    // D2: the client worker runs the recorded extraction responses.
    drain_jobs(&home, &server);
    let status = jobs(&server);
    assert_eq!(status.counts.failed, 0);
    assert_eq!(
        status.counts.done,
        4,
        "{}",
        serde_json::to_string(&status).unwrap()
    );
    assert_eq!(
        record_titles(&server),
        BTreeSet::from([
            CLAUDE_TITLE.to_string(),
            CODEX_TITLE.to_string(),
            OMP_TITLE.to_string(),
            OPENCODE_TITLE.to_string(),
            SCRATCH_TITLE.to_string(),
        ])
    );

    // D3: each paraphrased query reaches its own fact by the semantic path.
    wait_embedded(&server);
    let pairs = [
        (CLAUDE_QUERY, CLAUDE_TITLE),
        (CODEX_QUERY, CODEX_TITLE),
        (OMP_QUERY, OMP_TITLE),
        (OPENCODE_QUERY, OPENCODE_TITLE),
    ];
    for (query, title) in pairs {
        let id = record_by_title(&server, title);
        let output = server.ck(&repo, &["search", "--json", query]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{query}: {}",
            stderr_of(&output)
        );
        let body: Value = serde_json::from_slice(&output.stdout).expect("a JSON search body");
        assert_eq!(body["fallback"], false, "{query}: {body}");
        assert_eq!(body["results"][0]["id"], id, "{query}: {body}");
        assert_eq!(body["results"][0]["match"], "semantic", "{query}: {body}");
        let record = server
            .store()
            .get_record(&id)
            .unwrap()
            .expect("the expected record");
        let stored = format!(
            "{}\n{}\n{}",
            record.state.content.title,
            record.state.content.body,
            record.state.content.aliases.join("\n")
        )
        .to_lowercase();
        for word in query.split_whitespace() {
            assert!(
                !stored.contains(word),
                "query word {word:?} is stored for {title:?}"
            );
        }
    }

    // D8 (AC2): a collection while the server is down loses and duplicates nothing.
    // The appended turns hold no finding, so recovery must leave every record,
    // version and quote exactly as it was before the outage.
    let ids_pre = server.store().record_ids().unwrap();
    assert_eq!(ids_pre.len(), 5, "{ids_pre:?}");
    let versions_pre = version_total(&server, &ids_pre);
    let sources_pre = session_sources(&server, &ids_pre);
    let tracked = [
        (Harness::Claude, "claude-1"),
        (Harness::Codex, "codex-1"),
        (Harness::Omp, "omp-1"),
        (Harness::Opencode, "opencode-1"),
    ];
    let rows_before = session_rows(&server);
    let before: Vec<(Option<Position>, i64)> = tracked
        .iter()
        .map(|(harness, session)| {
            let row = row_for(&rows_before, *harness, session);
            (checkpoint(&home, *harness, session), row.turn_count)
        })
        .collect();
    let appended_at = start + SignedDuration::from_secs(120);
    append_claude(
        &claude,
        &cwd,
        "claude-1",
        appended_at,
        &[FixtureTurn::User(CLAUDE_APPENDED_TEXT)],
    );
    append_codex(
        &codex,
        &cwd,
        appended_at,
        &[FixtureTurn::User(CODEX_APPENDED_TEXT)],
    );
    append_omp(
        &omp,
        "omp-1",
        appended_at,
        &[FixtureTurn::User(OMP_APPENDED_TEXT)],
    );
    append_opencode(
        &conn,
        "opencode-1",
        appended_at,
        &[FixtureTurn::User(OPENCODE_APPENDED_TEXT)],
    );

    let old_url = server.url().to_string();
    server.stop();
    let output = home.run_unit(&[]);
    assert_eq!(output.status.code(), Some(2), "{}", stdout_of(&output));
    let error = stderr_of(&output);
    assert!(error.contains(&old_url), "{error}");
    assert!(error.contains("cannot reach"), "{error}");
    for (index, (harness, session)) in tracked.iter().enumerate() {
        assert_eq!(
            checkpoint(&home, *harness, session),
            before[index].0,
            "{harness:?} advanced its checkpoint while the server was down"
        );
    }

    server.restart();
    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("(kept)"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(setup_at(&home), first_setup_at);
    let output = home.run_unit(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 4 sessions, 4 turns"),
        "{}",
        stdout_of(&output)
    );
    wait_embedded(&server);
    drain_jobs(&home, &server);

    let rows = session_rows(&server);
    assert_eq!(rows.len(), 4, "{rows:?}");
    let expected = [
        (
            Harness::Claude,
            "claude-1",
            &[CLAUDE_FACT_TEXT, SCRATCH_TEXT, CLAUDE_APPENDED_TEXT][..],
        ),
        (
            Harness::Codex,
            "codex-1",
            &[CODEX_FACT_TEXT, CODEX_APPENDED_TEXT][..],
        ),
        (
            Harness::Omp,
            "omp-1",
            &[OMP_FACT_TEXT, OMP_APPENDED_TEXT][..],
        ),
        (
            Harness::Opencode,
            "opencode-1",
            &[OPENCODE_FACT_TEXT, OPENCODE_APPENDED_TEXT][..],
        ),
    ];
    for (index, (harness, session, texts)) in expected.iter().enumerate() {
        let row = row_for(&rows, *harness, session);
        assert_eq!(row.turn_count, before[index].1 + 1, "{harness:?}");
        assert_eq!(row.extracted_turns, row.turn_count, "{harness:?}");
        let stored = server
            .store()
            .session_turns(*harness, session, 0)
            .unwrap()
            .unwrap();
        let seqs: Vec<i64> = stored.iter().map(|stored| stored.seq).collect();
        assert_eq!(seqs, (0..row.turn_count).collect::<Vec<_>>(), "{harness:?}");
        let held: Vec<(Author, &str)> = stored
            .iter()
            .map(|stored| (stored.turn.author, stored.turn.text.as_str()))
            .collect();
        let wanted: Vec<(Author, &str)> = texts.iter().map(|text| (Author::User, *text)).collect();
        assert_eq!(held, wanted, "{harness:?} turns differ from the fixture");
    }
    for (title, text) in [
        (CLAUDE_TITLE, CLAUDE_FACT_TEXT),
        (CODEX_TITLE, CODEX_FACT_TEXT),
        (OMP_TITLE, OMP_FACT_TEXT),
        (OPENCODE_TITLE, OPENCODE_FACT_TEXT),
        (SCRATCH_TITLE, SCRATCH_TEXT),
    ] {
        let id = record_by_title(&server, title);
        let record = server.store().get_record(&id).unwrap().unwrap();
        let quoted = record.state.sources.iter().any(|source| match source {
            ck::model::Source::Session { quotes, .. } => quotes
                .iter()
                .any(|quote| quote.author == Author::User && quote.text == text),
            _ => false,
        });
        assert!(quoted, "{title} lost its evidence {text:?}");
    }
    let ids_before = server.store().record_ids().unwrap();
    assert_eq!(ids_before, ids_pre, "recovery added or removed a record");
    let versions_before = version_total(&server, &ids_before);
    assert_eq!(versions_before, versions_pre, "recovery added a version");
    let sources_before = session_sources(&server, &ids_before);
    assert_eq!(sources_before, sources_pre, "recovery changed the evidence");
    let output = home.run_unit(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 0 sessions, 0 turns"),
        "{}",
        stdout_of(&output)
    );
    let output = home.ck(&server, &["worker"], None);
    assert!(output.status.success(), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("worker: 0 steps, 0 jobs done, 0 failed"),
        "{}",
        stdout_of(&output)
    );
    let ids_after = server.store().record_ids().unwrap();
    assert_eq!(ids_after, ids_before);
    assert_eq!(version_total(&server, &ids_after), versions_before);
    assert_eq!(session_sources(&server, &ids_after), sources_before);

    // D4: one web correction and one ck flag each add one version. The web
    // correction's note does not state the replacement, so it stays
    // unverified; a flag is agent-originated and stays unverified even when
    // the response claims the note states the change.
    let codex_id = record_by_title(&server, CODEX_TITLE);
    let omp_id = record_by_title(&server, OMP_TITLE);
    let sources_uncorrected = session_sources(&server, &[codex_id.clone(), omp_id.clone()]);
    let web_note = "the ledger cadence needs a review";
    let mut web = Web::new(server.url());
    assert_eq!(web.login(OWNER_PASSWORD).status, 303);
    let page = web.get(&format!("/records/{codex_id}"));
    let pairs = [
        ("csrf".to_string(), input_value(&page.body, "csrf")),
        (
            "base_version".to_string(),
            input_value(&page.body, "base_version"),
        ),
        (
            "base_fingerprint".to_string(),
            input_value(&page.body, "base_fingerprint"),
        ),
        ("note".to_string(), web_note.to_string()),
        ("line".to_string(), "1".to_string()),
    ];
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let response = web.post(&format!("/records/{codex_id}/corrections"), &refs);
    assert_eq!(response.status, 303, "{}", response.body);
    let flag_note = "the quota is actually triples";
    let output = server.ck(server.root(), &["flag", &omp_id, "--note", flag_note]);
    assert!(output.status.success(), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("queued"),
        "{}",
        stdout_of(&output)
    );
    drain_jobs(&home, &server);

    let view = get_json(&server, &codex_id);
    assert_eq!(view["id"], codex_id);
    assert_eq!(view["version"], 2, "{view}");
    assert_eq!(view["current_version"], 2, "{view}");
    assert_eq!(view["status"], "unverified", "{view}");
    assert_eq!(view["body"], CODEX_CORRECTED, "{view}");
    assert_eq!(view["updated_by"]["action"], "correct", "{view}");
    assert_eq!(get_version_json(&server, &codex_id, 1)["body"], CODEX_BODY);

    let view = get_json(&server, &omp_id);
    assert_eq!(view["id"], omp_id);
    assert_eq!(view["version"], 2, "{view}");
    assert_eq!(view["status"], "unverified", "{view}");
    assert_eq!(view["body"], OMP_CORRECTED, "{view}");
    assert_eq!(view["current_version"], 2, "{view}");
    assert_eq!(view["updated_by"]["action"], "correct", "{view}");
    assert_eq!(get_version_json(&server, &omp_id, 1)["body"], OMP_BODY);
    assert_eq!(
        session_sources(&server, &[codex_id.clone(), omp_id.clone()]),
        sources_uncorrected,
        "a correction changed the session evidence"
    );

    // D5: the configured schedule queues one run; restarting with the schedule
    // off keeps it queued for the client worker.
    write_server_config(
        &server,
        "[consolidation]\nevery = \"2s\"\n[export]\nevery = \"off\"\n",
    );
    server.restart();
    wait_embedded(&server);
    // The next slot would only report the same open run, so the id is taken
    // from the first status that shows one.
    let mut scheduled_run = None;
    wait_until(60, "the scheduled consolidation run", || {
        scheduled_run = schedule(&status_json(&server), "consolidation")["last_run"].as_i64();
        scheduled_run.is_some()
    });
    let run = scheduled_run.expect("a run id");
    write_server_config(&server, off_schedules());
    server.restart();
    wait_embedded(&server);
    let body = status_json(&server);
    assert_eq!(schedule(&body, "consolidation")["state"], "off", "{body}");
    assert_eq!(schedule(&body, "export")["state"], "off", "{body}");
    drain_jobs(&home, &server);
    assert_eq!(
        server.store().job(run).unwrap().expect("the run").state,
        JobState::Done
    );

    let output = server.ck(
        server.root(),
        &["consolidate", "report", &run.to_string(), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let report: ck::api::RunReportView =
        serde_json::from_slice(&output.stdout).expect("a JSON consolidation report");
    let scratch_id = record_by_title(&server, SCRATCH_TITLE);
    assert_eq!(report.summary.run, run, "{report:?}");
    assert_eq!(report.summary.trigger, "schedule", "{report:?}");
    assert_eq!(report.changes.len(), 1, "{report:?}");
    let change = &report.changes[0];
    assert_eq!(change.record, scratch_id);
    assert_eq!(change.from_version, Some(1));
    assert_eq!(change.to_version, 2);
    assert!(
        change.operations.iter().any(|operation| {
            operation.op == "trivial"
                && !operation.reason.is_empty()
                && !operation.evidence.is_empty()
        }),
        "{report:?}"
    );
    let view = get_json(&server, &scratch_id);
    assert_eq!(view["version"], 2, "{view}");
    assert_eq!(view["status"], "archived", "{view}");

    // The scheduled export pushes the post-consolidation tree.
    let export_temp = tempfile::tempdir().unwrap();
    let (bare, clone) = export_clone(export_temp.path());
    write_server_config(
        &server,
        &format!(
            "[consolidation]\nevery = \"off\"\n[export]\nevery = \"2s\"\ndir = \"{}\"\npush = true\n",
            clone.display()
        ),
    );
    server.restart();
    wait_embedded(&server);
    wait_until(60, "a successful scheduled export", || {
        let body = status_json(&server);
        schedule(&body, "export")["last_result"] == "ok"
    });
    let body = status_json(&server);
    assert_eq!(schedule(&body, "export")["state"], "on", "{body}");

    let codex_id = record_by_title(&server, CODEX_TITLE);
    let omp_id = record_by_title(&server, OMP_TITLE);
    let claude_id = record_by_title(&server, CLAUDE_TITLE);
    let opencode_id = record_by_title(&server, OPENCODE_TITLE);
    for (id, version, marker) in [
        (&codex_id, 2, CODEX_CORRECTED),
        (&omp_id, 2, OMP_CORRECTED),
        (&scratch_id, 2, SCRATCH_BODY),
        (&claude_id, 1, CLAUDE_BODY),
        (&opencode_id, 1, OPENCODE_BODY),
    ] {
        let record = server.store().get_record(id).unwrap().unwrap();
        let path =
            format::record_path(&record.state.content.scope, &record.state.content.title, id);
        let text = pushed_file(export_temp.path(), &bare, &path.to_string_lossy());
        assert!(
            text.contains(&format!("version = {version}")),
            "{id}: {text}"
        );
        assert!(text.contains(marker), "{id}: {text}");
    }
    let scratch_path = {
        let record = server.store().get_record(&scratch_id).unwrap().unwrap();
        format::record_path(
            &record.state.content.scope,
            &record.state.content.title,
            &scratch_id,
        )
    };
    let scratch_text = pushed_file(export_temp.path(), &bare, &scratch_path.to_string_lossy());
    assert!(
        scratch_text.contains("status = \"archived\""),
        "{scratch_text}"
    );
    assert_eq!(
        git(export_temp.path(), &bare, &["rev-list", "--count", "main"]),
        "2",
        "the scheduled export should have pushed one commit over the seed"
    );

    write_server_config(&server, off_schedules());
    server.restart();
    let body = status_json(&server);
    assert_eq!(schedule(&body, "consolidation")["state"], "off", "{body}");
    assert_eq!(schedule(&body, "export")["state"], "off", "{body}");

    // D6: the pushed export restores into a fresh database with no network.
    let restore = export_temp.path().join("restore");
    git(
        export_temp.path(),
        export_temp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            restore.to_str().unwrap(),
        ],
    );
    let mut target = TestServer::start_with_config(
        "[embedding]\nmodel = \"none\"\n[consolidation]\nevery = \"off\"\n[export]\nevery = \"off\"\n",
    );
    let source_ids = server.store().record_ids().unwrap();
    let source_versions = version_total(&server, &source_ids);
    let import = no_network(
        target.root(),
        &[
            "import",
            restore.to_str().unwrap(),
            "--db",
            target.db_path().to_str().unwrap(),
        ],
        &[],
    );
    assert!(
        import.status.success(),
        "import failed: {}",
        stderr_of(&import)
    );
    assert!(
        stdout_of(&import).contains(&format!(
            "imported {} records ({} versions)",
            source_ids.len(),
            source_versions
        )),
        "{}",
        stdout_of(&import)
    );
    let isolated = no_network(
        target.root(),
        &["status"],
        &[("CK_SERVER", server.url()), ("CK_TOKEN", server.token())],
    );
    assert_eq!(isolated.status.code(), Some(2), "{}", stdout_of(&isolated));
    assert!(
        stderr_of(&isolated).contains("cannot reach"),
        "{}",
        stderr_of(&isolated)
    );
    target.restart();

    // D7: every record, version and view matches the source exactly.
    let source_counts = server.store().counts().unwrap();
    let target_counts = target.store().counts().unwrap();
    assert_eq!(target_counts, source_counts);
    assert_eq!(target.store().record_ids().unwrap(), source_ids);
    assert_eq!(version_total(&target, &source_ids), source_versions);
    assert_eq!(views(&target, &source_ids), views(&server, &source_ids));
}
