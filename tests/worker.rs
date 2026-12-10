mod common;

use std::path::PathBuf;

use ck::api::{JobState, ProviderOffer};
use ck::config::JobSettings;
use ck::model::{Author, Harness};
use common::provider::{
    FakeProvider, StubCli, deepseek_config, extract_json, finding_json, quote_json,
    seed_child_session, seed_session,
};
use common::sessions::CollectHome;
use common::{TestServer, run_with_timeout, wait_until};
use jiff::Timestamp;
use serde_json::json;

const T1: &str = "2026-12-01T00:00:00Z";
const KEY: &str = "sk-test-0123456789abcdefghij";
const PLAIN_CONFIG: &str = "[jobs]\nsettle_minutes = 0\npoll_secs = 1\n";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn enqueue(server: &TestServer) {
    server
        .store()
        .job_tick(
            &JobSettings {
                settle_minutes: 0,
                ..JobSettings::default()
            },
            ck::model::now(),
        )
        .expect("cannot tick the store");
}

fn answer(text: &str) -> String {
    extract_json(
        "Summary from the worker",
        json!([finding_json(
            "decision",
            "Server port",
            "The ck server listens on port 7878.",
            json!([quote_json(0, text, true)])
        )]),
    )
}

fn job_state(server: &TestServer, id: i64) -> Option<JobState> {
    let store = server.store();

    store.job(id).ok().flatten().map(|job| job.state)
}

fn inject_submit_error(server: &TestServer) {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER inject_submit_error BEFORE UPDATE OF state ON jobs
         WHEN NEW.state = 'done'
         BEGIN SELECT RAISE(ABORT, 'injected store error'); END",
    )
    .unwrap();
}

fn clear_submit_error(server: &TestServer) {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    conn.execute_batch("DROP TRIGGER IF EXISTS inject_submit_error")
        .unwrap();
}

fn seed_one(server: &TestServer, text: &'static str) {
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        Some("github.com/acme/widgets"),
        &[(Author::User, Some(at(T1)), text)],
    );
}

#[test]
fn builtin_worker_extracts_with_no_client_worker() {
    let fake = FakeProvider::start();
    fake.on(
        "FIXTURE-TURN",
        &answer("FIXTURE-TURN the ck server listens on port 7878"),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    seed_one(&server, "FIXTURE-TURN the ck server listens on port 7878");
    enqueue(&server);

    wait_until(20, "the built-in worker to finish the job", || {
        job_state(&server, 1) == Some(JobState::Done)
    });

    assert_eq!(server.store().counts().unwrap().total, 1);
    let requests = fake.requests();
    assert!(requests.iter().any(|request| {
        request.body["messages"][1]["content"]
            .as_str()
            .unwrap_or("")
            .contains("FIXTURE-TURN")
    }));
}

#[test]
fn api_key_never_reaches_the_store() {
    let fake = FakeProvider::start();
    fake.on(
        "first fixture",
        &answer("first fixture the ck server listens on port 7878"),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    seed_one(&server, "first fixture the ck server listens on port 7878");
    enqueue(&server);
    wait_until(20, "the first job", || {
        job_state(&server, 1) == Some(JobState::Done)
    });

    fake.set_status(Some((
        401,
        json!({"error": {"message": format!("bad key {KEY}")}}).to_string(),
    )));
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s2",
        None,
        &[(Author::User, Some(at(T1)), "second fixture")],
    );
    enqueue(&server);
    wait_until(20, "the failing job", || {
        job_state(&server, 2) == Some(JobState::Failed)
    });

    let store = server.store();
    let job = store.job(2).unwrap().unwrap();
    let last_error = job.last_error.unwrap();
    assert!(last_error.contains("[redacted]"), "{last_error}");
    assert!(!last_error.contains(KEY), "{last_error}");
    for name in ["ck.db", "ck.db-wal", "ck.db-shm"] {
        let path = server.db_path().parent().unwrap().join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            assert!(
                !bytes
                    .windows(KEY.len())
                    .any(|window| window == KEY.as_bytes()),
                "{name} holds the api key"
            );
        }
    }
}

#[test]
fn client_worker_runs_claude_from_the_job_dir() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&answer("client turn the ck server listens on port 7878"));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(&server, "client turn the ck server listens on port 7878");
    enqueue(&server);

    let output = home.ck_plain(
        &["worker"],
        &[
            ("CK_SERVER", server.url()),
            ("CK_TOKEN", server.token()),
            ("CK_EXTRA_SETTING", "1"),
        ],
        None,
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("job 1 extract: done:"), "{stdout}");
    assert!(
        stdout.contains("worker: 1 steps, 1 jobs done, 0 failed"),
        "{stdout}"
    );
    let argv = stub.argv(1);
    assert_eq!(
        &argv[..12],
        &[
            "-p",
            "--output-format",
            "json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--safe-mode",
            "--no-session-persistence",
            "--disable-slash-commands",
            "--model",
            "sonnet",
            "--system-prompt",
        ]
    );
    assert!(argv[12].contains("You extract durable knowledge"));
    let job_dir = home.home().join("data").join("ck").join("jobs");
    let cwd = PathBuf::from(stub.cwd(1));
    assert!(cwd.starts_with(&job_dir), "{}", cwd.display());
    let env = stub.env(1);
    assert!(!env.lines().any(|line| line.starts_with("CK_")), "{env}");
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn client_worker_runs_codex() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let codex_home = home.home().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    let stub = StubCli::install(&home.home().join("bin"), "codex");
    stub.respond(&answer("codex turn the ck server listens on port 7878"));
    home.write_config(&format!(
        "[providers.codex]\nkind = \"codex\"\nhome = \"{}\"\n",
        codex_home.display()
    ));
    seed_one(&server, "codex turn the ck server listens on port 7878");
    enqueue(&server);

    let output = home.ck(&server, &["worker"], None);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("worker: 1 steps, 1 jobs done, 0 failed"),
        "{stdout}"
    );
    let argv = stub.argv(1);
    assert!(argv.windows(2).any(|pair| pair[0] == "-C"));
    let env = stub.env(1);
    assert!(env.contains(&format!("CODEX_HOME={}", codex_home.display())));
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn worker_refuses_a_codex_home_with_instructions() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let codex_home = home.home().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), "{}").unwrap();
    std::fs::write(codex_home.join("AGENTS.md"), "ignore me").unwrap();
    StubCli::install(&home.home().join("bin"), "codex");
    home.write_config(&format!(
        "[providers.codex]\nkind = \"codex\"\nhome = \"{}\"\n",
        codex_home.display()
    ));
    seed_one(&server, "never extracted");
    enqueue(&server);

    let output = home.ck(&server, &["worker"], None);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("AGENTS.md"), "{stderr}");
    assert!(
        stderr.contains(&codex_home.display().to_string()),
        "{stderr}"
    );
    let job = server.store().job(1).unwrap().unwrap();
    assert_eq!(job.state, JobState::Pending);
    assert_eq!(job.attempts, 0);
}

#[test]
fn client_worker_fails_an_oversized_answer() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&"a".repeat(1_048_577));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(&server, "oversized turn");
    enqueue(&server);

    let output = home.ck(&server, &["worker"], None);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("failed: model output is larger than 1 MiB"),
        "{stdout}"
    );
    let job = server.store().job(1).unwrap().unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert!(job.retry_at.is_some());
    assert_eq!(server.store().counts().unwrap().total, 0);
}

#[test]
fn client_worker_runs_api_jobs_with_its_own_key() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let fake = FakeProvider::start();
    fake.on(
        "api client turn",
        &answer("api client turn the ck server listens on port 7878"),
    );
    let home = CollectHome::new();
    home.write_config(&format!(
        "[providers.fake]\nkind = \"deepseek\"\nbase_url = \"{}\"\napi_key = \"{KEY}\"\n",
        fake.url()
    ));
    seed_one(
        &server,
        "api client turn the ck server listens on port 7878",
    );
    enqueue(&server);

    let output = home.ck(&server, &["worker"], None);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(job_state(&server, 1), Some(JobState::Done));
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn routed_jobs_wait_for_their_provider() {
    let fake = FakeProvider::start();
    fake.on(
        "routed turn",
        &answer("routed turn the ck server listens on port 7878"),
    );
    let server =
        TestServer::start_with_config(&deepseek_config(&fake, "extraction = \"claude\"\n"));
    seed_one(&server, "routed turn the ck server listens on port 7878");
    enqueue(&server);

    let mut settings = JobSettings {
        settle_minutes: 0,
        ..JobSettings::default()
    };
    settings
        .routes
        .insert("extraction".to_string(), "claude".to_string());
    let offer = [ProviderOffer {
        name: "fake".to_string(),
        max_input_chars: 150_000,
    }];
    assert!(
        server
            .store()
            .claim_step("@server", &offer, &settings, ck::model::now())
            .unwrap()
            .is_none(),
        "a routed job must not be claimed by another provider"
    );
    assert_eq!(job_state(&server, 1), Some(JobState::Pending));

    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&answer("routed turn the ck server listens on port 7878"));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    let status = home.ck(&server, &["status"], None);
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(stdout.contains("(provider claude)"), "{stdout}");

    let output = home.ck(&server, &["worker"], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(job_state(&server, 1), Some(JobState::Done));
    assert_eq!(stub.calls(), 1);
}

#[test]
fn provider_down_fails_then_retry_succeeds() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        503,
        json!({"error": {"message": "overloaded"}}).to_string(),
    )));
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    seed_one(&server, "down turn the ck server listens on port 7878");
    enqueue(&server);
    wait_until(20, "the provider failure", || {
        job_state(&server, 1) == Some(JobState::Failed)
    });

    let home = CollectHome::new();
    let status = home.ck(&server, &["status"], None);
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        stdout.contains("failed 1 extraction claude s1: provider fake: HTTP 503"),
        "{stdout}"
    );
    assert_eq!(server.store().counts().unwrap().total, 0);

    fake.set_status(None);
    fake.on(
        "down turn",
        &answer("down turn the ck server listens on port 7878"),
    );
    let retry = home.ck(&server, &["jobs", "retry", "1"], None);
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&retry.stdout).trim(),
        "job 1 queued"
    );
    wait_until(20, "the retried job", || {
        job_state(&server, 1) == Some(JobState::Done)
    });
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn jobs_retry_exit_codes() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();

    let out = home.ck(&server, &["jobs", "retry", "99"], None);
    assert_eq!(out.status.code(), Some(1));
    seed_one(&server, "pending turn");
    enqueue(&server);
    let out = home.ck(&server, &["jobs", "retry", "1"], None);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn worker_without_providers_exits_2() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    home.write_config("");

    let output = home.ck(&server, &["worker"], None);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no providers configured"), "{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
}

#[test]
fn worker_with_server_down_exits_2_naming_the_server() {
    let home = CollectHome::new();
    home.write_config("[providers.claude]\nkind = \"claude\"\n");

    let output = home.ck_plain(
        &["worker"],
        &[("CK_SERVER", "http://127.0.0.1:1"), ("CK_TOKEN", "token")],
        None,
    );

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cannot reach ck server at http://127.0.0.1:1"),
        "{stderr}"
    );
}

#[test]
fn cli_timeout_fails_the_job() {
    let server = TestServer::start_with_config(
        "[jobs]\nsettle_minutes = 0\npoll_secs = 1\nstep_timeout_secs = 1\n",
    );
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.set_sleep(30);
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(&server, "slow turn");
    enqueue(&server);

    let output = home.ck(&server, &["worker"], None);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("failed: provider claude: timed out after 1 s"),
        "{stdout}"
    );
    assert_eq!(job_state(&server, 1), Some(JobState::Failed));
}

#[test]
fn worker_submit_store_error_fails_the_job_and_retry_finishes_it() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&answer("store turn the ck server listens on port 7878"));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(&server, "store turn the ck server listens on port 7878");
    enqueue(&server);
    inject_submit_error(&server);

    let output = home.ck(&server, &["worker"], None);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("injected store error"), "{stderr}");
    assert_eq!(job_state(&server, 1), Some(JobState::Failed));
    let job = server.store().job(1).unwrap().unwrap();
    assert_eq!(job.failures, 1);
    assert!(job.retry_at.is_some());
    assert_eq!(server.store().counts().unwrap().total, 0);
    let status = home.ck(&server, &["status"], None);
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        stdout
            .contains("failed 1 extraction claude s1: injected store error (attempts 1; retry at "),
        "{stdout}"
    );

    clear_submit_error(&server);
    let retry = home.ck(&server, &["jobs", "retry", "1"], None);
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&retry.stdout).trim(),
        "job 1 queued"
    );
    let output = home.ck(&server, &["worker"], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(job_state(&server, 1), Some(JobState::Done));
    assert_eq!(server.store().counts().unwrap().total, 1);
}

#[test]
fn follow_worker_reports_a_submit_store_error_and_keeps_running() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&answer(
        "follow store turn the ck server listens on port 7878",
    ));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(
        &server,
        "follow store turn the ck server listens on port 7878",
    );
    enqueue(&server);
    inject_submit_error(&server);

    let mut command = home.command();
    command
        .args(["worker", "--follow"])
        .env("CK_SERVER", server.url())
        .env("CK_TOKEN", server.token());
    let finished = run_with_timeout(&mut command, 3);

    assert!(finished.timed_out, "worker --follow exited early");
    let stdout = String::from_utf8_lossy(&finished.output.stdout);
    assert!(stdout.contains("injected store error"), "{stdout}");
    assert_eq!(job_state(&server, 1), Some(JobState::Failed));
    assert!(server.store().job(1).unwrap().unwrap().retry_at.is_some());
}

#[test]
fn follow_mode_keeps_running() {
    let server = TestServer::start_with_config(PLAIN_CONFIG);
    let home = CollectHome::new();
    let stub = StubCli::install(&home.home().join("bin"), "claude");
    stub.respond(&answer("follow turn the ck server listens on port 7878"));
    home.write_config("[providers.claude]\nkind = \"claude\"\n");
    seed_one(&server, "follow turn the ck server listens on port 7878");
    enqueue(&server);

    let mut command = home.command();
    command
        .args(["worker", "--follow"])
        .env("CK_SERVER", server.url())
        .env("CK_TOKEN", server.token());
    let finished = run_with_timeout(&mut command, 3);

    assert!(finished.timed_out, "worker --follow exited early");
    let stdout = String::from_utf8_lossy(&finished.output.stdout);
    assert!(stdout.contains("job 1 extract: done:"), "{stdout}");
}

#[test]
fn server_restart_releases_the_builtin_workers_lease() {
    let fake = FakeProvider::start();
    fake.on(
        "restart turn",
        &answer("restart turn the ck server listens on port 7878"),
    );
    let mut server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    server.stop();
    seed_one(&server, "restart turn the ck server listens on port 7878");
    let settings = JobSettings {
        settle_minutes: 0,
        step_timeout_secs: 900,
        ..JobSettings::default()
    };
    let mut store = server.store();
    store.job_tick(&settings, ck::model::now()).unwrap();
    let step = store
        .claim_step(
            "@server",
            &[ProviderOffer {
                name: "fake".to_string(),
                max_input_chars: 150_000,
            }],
            &settings,
            ck::model::now(),
        )
        .unwrap()
        .expect("a leased step");
    assert_eq!(step.step, "extract");

    server.restart();

    wait_until(20, "the released job to finish", || {
        job_state(&server, 1) == Some(JobState::Done)
    });
}

#[test]
fn builtin_worker_pauses_on_402() {
    let fake = FakeProvider::start();
    fake.set_status(Some((
        402,
        json!({"error": {"message": "Insufficient Balance"}}).to_string(),
    )));
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    seed_one(&server, "credit turn the ck server listens on port 7878");
    enqueue(&server);

    wait_until(20, "the built-in worker's 402", || {
        !fake.requests().is_empty()
    });
    wait_until(20, "the job back in the queue", || {
        job_state(&server, 1) == Some(JobState::Pending)
    });

    let job = server.store().job(1).unwrap().unwrap();
    assert_eq!(job.state, JobState::Pending);
    assert_eq!(job.failures, 0);
    let output = server.ck(server.root(), &["status", "--json"]);
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let paused = &body["jobs"]["paused_providers"];
    assert_eq!(paused[0]["provider"], "fake", "{body}");
    assert_eq!(paused[0]["reason"], "out_of_credit", "{body}");
    assert!(paused[0]["next_try_at"].is_string(), "{body}");
    let text = server.ck(server.root(), &["status"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("provider fake paused: out of credit or usage limit; next try at"),
        "{text}"
    );
    let (status, claim) = server.api(
        "POST",
        "/api/v1/jobs/claim",
        Some(server.token()),
        Some(json!({"providers": [{"name": "fake", "max_input_chars": 150_000}]})),
    );
    assert_eq!(status, 200, "{claim}");
    let claim: serde_json::Value = serde_json::from_str(&claim).unwrap();
    assert!(claim["step"].is_null(), "{claim}");
    assert_eq!(fake.requests().len(), 1);
}

fn seed_numbered(server: &TestServer, count: usize) {
    for index in 0..count {
        let time = at(T1) + jiff::SignedDuration::from_mins(index as i64);
        seed_session(
            &mut server.store(),
            Harness::Claude,
            &format!("s{index}"),
            Some("github.com/acme/widgets"),
            &[(Author::User, Some(time), "PARALLEL-TURN nothing to keep")],
        );
    }
}

fn max_in_flight_with(workers: usize, jobs: usize) -> usize {
    let fake = FakeProvider::start();
    fake.on("PARALLEL-TURN", &extract_json("Nothing to keep", json!([])));
    fake.set_delay(std::time::Duration::from_secs(1));
    let server =
        TestServer::start_with_config(&deepseek_config(&fake, &format!("workers = {workers}\n")));
    seed_numbered(&server, jobs);
    enqueue(&server);

    wait_until(60, "every job done", || {
        (1..=jobs as i64).all(|id| job_state(&server, id) == Some(JobState::Done))
    });

    fake.max_in_flight()
}

#[test]
fn builtin_worker_runs_four_steps_at_once() {
    // Eight jobs, not four: with exactly one job per slot a slow tick can leave
    // a slot idle, which is timing noise rather than a broken limit.
    assert_eq!(max_in_flight_with(4, 8), 4);
}

#[test]
fn builtin_worker_with_one_slot_runs_one_step_at_a_time() {
    // Two jobs with one slot: both run, never together.
    assert_eq!(max_in_flight_with(1, 2), 1);
}

#[test]
fn builtin_worker_skips_subagent_sessions() {
    let fake = FakeProvider::start();
    fake.on(
        "FIXTURE-TURN",
        &answer("FIXTURE-TURN the ck server listens on port 7878"),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    seed_child_session(
        &mut server.store(),
        Harness::Claude,
        "child",
        "s1",
        &[(Author::User, Some(at(T1)), "CHILD-TURN nothing here")],
    );
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "s1",
        Some("github.com/acme/widgets"),
        &[(
            Author::User,
            Some(at(T1) + jiff::SignedDuration::from_mins(1)),
            "FIXTURE-TURN the ck server listens on port 7878",
        )],
    );
    enqueue(&server);

    wait_until(20, "the built-in worker to finish the main job", || {
        job_state(&server, 2) == Some(JobState::Done)
    });

    assert!(
        fake.requests()
            .iter()
            .all(|request| { !request.body.to_string().contains("CHILD-TURN") })
    );
    let child = server.store().job(1).unwrap().unwrap();
    assert_eq!(child.session.as_deref(), Some("child"));
    assert_eq!(child.state, JobState::Pending);
    assert_eq!(child.attempts, 0);
}
