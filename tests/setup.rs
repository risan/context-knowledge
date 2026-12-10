mod common;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::sessions::{
    CollectHome, FixtureTurn, claude_session, codex_session, omp_session, opencode_db,
    opencode_session,
};
use common::{TestServer, free_port_url};
use jiff::Timestamp;
use serde_json::Value;

fn ts(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn setup(home: &CollectHome, server: &TestServer) -> std::process::Output {
    home.ck(
        server,
        &["setup", "--server", server.url()],
        Some(&format!("{}\n", server.token())),
    )
}

fn seed_homes(home: &CollectHome) {
    for directory in [".claude", ".codex", ".omp/agent", "config/opencode"] {
        std::fs::create_dir_all(home.home().join(directory)).unwrap();
    }
    std::fs::write(home.home().join(".claude/CLAUDE.md"), "# Claude notes\n").unwrap();
    std::fs::write(home.home().join(".codex/AGENTS.md"), "# Codex notes").unwrap();
    std::fs::write(
        home.home().join("config/opencode/AGENTS.md"),
        "# OpenCode notes\n",
    )
    .unwrap();
}

fn count_markers(text: &str) -> (usize, usize) {
    (
        text.matches("<!-- ck:begin -->").count(),
        text.matches("<!-- ck:end -->").count(),
    )
}

fn collect_keys(value: &Value, keys: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                keys.insert(key.clone());
                collect_keys(item, keys);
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
fn setup_twice_leaves_one_block_and_the_rest_identical() {
    let server = TestServer::start();
    let home = CollectHome::new();
    for directory in [
        ".claude",
        ".codex",
        ".omp/agent",
        "config/opencode",
        ".gemini/antigravity-cli",
        ".gemini/config",
    ] {
        std::fs::create_dir_all(home.home().join(directory)).unwrap();
    }
    std::fs::write(home.home().join(".claude/CLAUDE.md"), "# Claude notes\n").unwrap();
    std::fs::write(home.home().join(".codex/AGENTS.md"), "# Codex notes").unwrap();
    std::fs::write(
        home.home().join("config/opencode/AGENTS.md"),
        "# OpenCode notes\n",
    )
    .unwrap();
    std::fs::write(
        home.home().join(".gemini/config/AGENTS.md"),
        "# Agy notes\n",
    )
    .unwrap();
    std::fs::write(home.home().join(".claude/settings.json"), "{\"a\":1}\n").unwrap();
    std::fs::write(home.home().join(".codex/config.toml"), "model = \"x\"\n").unwrap();
    std::fs::write(home.home().join(".omp/agent/config.yml"), "agent: x\n").unwrap();

    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let files = [
        (".claude/CLAUDE.md", "# Claude notes\n"),
        (".codex/AGENTS.md", "# Codex notes"),
        ("config/opencode/AGENTS.md", "# OpenCode notes\n"),
        (".gemini/config/AGENTS.md", "# Agy notes\n"),
    ];
    for (name, original) in files {
        let text = std::fs::read_to_string(home.home().join(name)).unwrap();
        assert!(text.starts_with(original), "{name}");
        assert_eq!(count_markers(&text), (1, 1), "{name}");
    }
    let omp = std::fs::read_to_string(home.home().join(".omp/agent/AGENTS.md")).unwrap();
    assert_eq!(count_markers(&omp), (1, 1));

    let before: Vec<(String, std::time::SystemTime)> = [
        ".claude/CLAUDE.md",
        ".codex/AGENTS.md",
        ".omp/agent/AGENTS.md",
        "config/opencode/AGENTS.md",
        ".gemini/config/AGENTS.md",
    ]
    .into_iter()
    .map(|name| {
        let path = home.home().join(name);
        (
            std::fs::read_to_string(&path).unwrap(),
            std::fs::metadata(&path).unwrap().modified().unwrap(),
        )
    })
    .collect();

    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        stdout_of(&output).matches("block unchanged").count(),
        5,
        "{}",
        stdout_of(&output)
    );
    for (index, name) in [
        ".claude/CLAUDE.md",
        ".codex/AGENTS.md",
        ".omp/agent/AGENTS.md",
        "config/opencode/AGENTS.md",
        ".gemini/config/AGENTS.md",
    ]
    .into_iter()
    .enumerate()
    {
        let path = home.home().join(name);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before[index].0);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before[index].1,
            "{name} was rewritten"
        );
    }
    for (name, original) in [
        (".claude/settings.json", "{\"a\":1}\n"),
        (".codex/config.toml", "model = \"x\"\n"),
        (".omp/agent/config.yml", "agent: x\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(home.home().join(name)).unwrap(),
            original
        );
    }
}

#[test]
fn setup_registers_server_and_token_and_keeps_other_config() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    home.write_config("# keep me\n[collect]\ninclude = [\"~/code\"]\n");

    let output = setup(&home, &server);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let path = home.home().join("config/ck/config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains(&format!("server = \"{}\"", server.url())),
        "{text}"
    );
    assert!(
        text.contains(&format!("token = \"{}\"", server.token())),
        "{text}"
    );
    assert!(text.contains("# keep me"), "{text}");
    assert!(text.contains("[collect]"), "{text}");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let output = home.ck_plain(&["status"], &[], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
}

#[test]
fn setup_narrows_an_existing_config_to_0600() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let text = format!(
        "server = \"{}\"\ntoken = \"{}\"\n",
        server.url(),
        server.token()
    );
    home.write_config(&text);
    let path = home.home().join("config/ck/config.toml");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let output = setup(&home, &server);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let stdout = stdout_of(&output);
    assert!(stdout.contains("config: unchanged"), "{stdout}");
    assert!(
        stdout.contains("config: permissions set to 0600"),
        "{stdout}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn timer_uses_the_config_path_setup_used() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    let output = home.ck_plain(
        &["setup", "--server", server.url()],
        &[("CK_CONFIG", "custom/ck.toml")],
        Some(&format!("{}\n", server.token())),
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let service =
        std::fs::read_to_string(home.home().join("config/systemd/user/ck-collect.service"))
            .unwrap();
    let config_path = home.home().join("custom/ck.toml");
    assert!(
        service.contains("UnsetEnvironment=CK_SERVER CK_TOKEN"),
        "{service}"
    );
    assert!(
        service.contains(&format!(
            "Environment=\"CK_CONFIG={}\"",
            config_path.display()
        )),
        "{service}"
    );
    assert!(
        service.contains(&format!(
            "Environment=\"XDG_CONFIG_HOME={}\"",
            home.home().join("config").display()
        )),
        "{service}"
    );
    assert!(
        service.contains(&format!(
            "Environment=\"XDG_DATA_HOME={}\"",
            home.home().join("data").display()
        )),
        "{service}"
    );
    assert!(
        service.contains(&format!(
            "Environment=\"XDG_STATE_HOME={}\"",
            home.home().join(".local/state").display()
        )),
        "{service}"
    );

    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ck::model::now() + jiff::SignedDuration::from_secs(60),
        &[FixtureTurn::User("after setup")],
    );
    let other_state = home.home().join("other-state");
    let other_data = home.home().join("other-data");
    let dead = free_port_url();
    let output = home.run_unit(&[
        ("CK_SERVER", &dead),
        ("CK_TOKEN", "wrong"),
        ("XDG_STATE_HOME", other_state.to_str().unwrap()),
        ("XDG_DATA_HOME", other_data.to_str().unwrap()),
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(server.store().collect_runs().unwrap().len(), 1);
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .unwrap();
    assert!(
        state
            .position(ck::model::Harness::Claude, "claude-1")
            .is_some(),
        "the timer used the wrong state directory"
    );
    assert!(!other_state.exists());
}

#[test]
fn setup_installs_the_timer_through_systemctl() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);

    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let service =
        std::fs::read_to_string(home.home().join("config/systemd/user/ck-collect.service"))
            .unwrap();
    assert!(
        service.contains(&format!(
            "ExecStart=\"{}\" collect",
            env!("CARGO_BIN_EXE_ck")
        )),
        "{service}"
    );
    assert!(
        home.home()
            .join("config/systemd/user/ck-collect.timer")
            .is_file()
    );
    assert_eq!(
        home.systemctl_calls(),
        [
            "--user daemon-reload",
            "--user enable --now ck-collect.timer"
        ]
    );

    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        home.systemctl_calls(),
        [
            "--user daemon-reload",
            "--user enable --now ck-collect.timer",
            "--user enable --now ck-collect.timer"
        ]
    );
}

#[test]
fn setup_keeps_the_setup_time_on_rerun() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);

    let first = setup(&home, &server);
    let second = setup(&home, &server);

    assert_eq!(first.status.code(), Some(0), "{}", stderr_of(&first));
    assert_eq!(second.status.code(), Some(0), "{}", stderr_of(&second));
    let time_line = |output: &std::process::Output| {
        stdout_of(output)
            .lines()
            .find(|line| line.starts_with("setup time: "))
            .map(str::to_string)
            .expect("a setup time line")
    };
    assert!(!time_line(&first).contains("(kept)"));
    assert!(time_line(&second).contains("(kept)"));
    assert_eq!(time_line(&first), time_line(&second).replace(" (kept)", ""));
}

#[test]
fn setup_with_unreachable_server_writes_nothing() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let dead = free_port_url();

    let output = home.ck(
        &server,
        &["setup", "--server", &dead],
        Some(&format!("{}\n", server.token())),
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr_of(&output).contains(&dead), "{}", stderr_of(&output));
    assert!(!home.home().join("config/ck/config.toml").exists());
    assert!(!home.home().join(".claude/CLAUDE.md").exists());
    assert!(!home.home().join("config/systemd/user").exists());
    assert!(home.systemctl_calls().is_empty());
}

#[test]
fn setup_without_a_token_exits_2() {
    let server = TestServer::start();
    let home = CollectHome::new();

    let output = home.ck(&server, &["setup", "--server", server.url()], None);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_of(&output).contains("no device token given"),
        "{}",
        stderr_of(&output)
    );
    assert!(!home.home().join("config/ck/config.toml").exists());
}

#[test]
fn setup_skips_missing_harnesses() {
    let server = TestServer::start();
    let home = CollectHome::new();
    std::fs::create_dir_all(home.home().join(".claude")).unwrap();
    std::fs::create_dir_all(home.home().join(".codex")).unwrap();
    std::fs::create_dir_all(home.home().join("config/opencode")).unwrap();

    let output = setup(&home, &server);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("omp: not installed; skipped"),
        "{}",
        stdout_of(&output)
    );
    assert!(!home.home().join(".omp").exists());
}

#[test]
fn setup_with_failing_systemctl_exits_2() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    home.set_systemctl_exit(1);

    let output = setup(&home, &server);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_of(&output).contains("cannot enable the collection timer"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn timer_run_after_setup_skips_an_older_session() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    let output = setup(&home, &server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &cwd,
        "older",
        ts("2026-01-01T00:00:00Z"),
        &[FixtureTurn::User("old")],
    );
    claude_session(
        home.home(),
        &cwd,
        "newer",
        ck::model::now() + jiff::SignedDuration::from_secs(60),
        &[FixtureTurn::User("new")],
    );

    let output = home.run_unit(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let sessions = server.store().list_sessions(false, 500).unwrap();
    assert!(sessions.iter().any(|row| row.session == "newer"));
    assert!(sessions.iter().all(|row| row.session != "older"));

    let output = home.ck(&server, &["collect", "--history", "--dry-run"], None);
    assert!(
        stdout_of(&output).contains("would collect claude github.com/acme/widgets: 1 sessions"),
        "{}",
        stdout_of(&output)
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        server
            .store()
            .list_sessions(false, 500)
            .unwrap()
            .iter()
            .any(|row| row.session == "older")
    );
}

#[test]
fn status_shows_per_harness_counts_and_last_and_next_run() {
    let server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    let setup_output = setup(&home, &server);
    assert_eq!(
        setup_output.status.code(),
        Some(0),
        "{}",
        stderr_of(&setup_output)
    );
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ck::model::now() + jiff::SignedDuration::from_secs(60);
    claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[FixtureTurn::User("a")],
    );
    codex_session(
        home.home(),
        &cwd,
        "codex-1",
        start,
        &[FixtureTurn::User("b")],
        None,
        Some("git@github.com:acme/widgets.git"),
    );
    omp_session(home.home(), &cwd, "omp-1", start, &[FixtureTurn::User("c")]);
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-1",
        None,
        &cwd,
        start,
        &[FixtureTurn::User("d")],
    );

    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let output = home.ck(&server, &["status"], None);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        text.contains("sessions: 4 total; claude 1, codex 1, omp 1, opencode 1"),
        "{text}"
    );
    let json_output = home.ck(&server, &["status", "--json"], None);
    let body: Value = serde_json::from_slice(&json_output.stdout).unwrap();
    let next = body["collection"]["runs"][0]["next_run_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(body["collection"]["runs"][0]["device"], "test-device");
    assert!(
        text.contains(&format!(
            "collect test-device: last run {} ok, 4 sessions,",
            body["collection"]["runs"][0]["finished_at"]
                .as_str()
                .unwrap()
        )),
        "{text}"
    );
    assert!(text.contains(&format!("next run {next}")), "{text}");

    let unknown = home
        .home()
        .join(".omp/agent/sessions/-work-widgets/2026_unknown.jsonl");
    std::fs::create_dir_all(unknown.parent().unwrap()).unwrap();
    std::fs::write(
        &unknown,
        "{\"type\":\"title\",\"v\":1}\n{\"type\":\"session\",\"version\":4,\"id\":\"future\",\"cwd\":\"/work/widgets\",\"timestamp\":\"2026-12-01T10:00:00Z\"}\n",
    )
    .unwrap();
    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let output = home.ck(&server, &["status"], None);
    assert!(
        stdout_of(&output).contains("  unknown format: omp 1 sessions"),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn status_with_a_run_documents_every_key() {
    let mut server = TestServer::start();
    let home = CollectHome::new();
    seed_homes(&home);
    let setup_output = setup(&home, &server);
    assert_eq!(
        setup_output.status.code(),
        Some(0),
        "{}",
        stderr_of(&setup_output)
    );
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ck::model::now() + jiff::SignedDuration::from_secs(60),
        &[FixtureTurn::User("a")],
    );
    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    // A run whose report never reached the server fills `local_run`, so its
    // keys (with `delivery_error`) are checked too.
    server.stop();
    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    server.restart();

    let docs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md"))
        .expect("cannot read docs/json.md");
    let output = home.ck(&server, &["status", "--json"], None);
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        body["collection"]["local_run"]["delivery_error"].is_string(),
        "{body}"
    );
    let mut keys = BTreeSet::new();
    collect_keys(&body, &mut keys);

    for key in keys {
        assert!(
            docs.contains(&format!("`{key}`")),
            "docs/json.md does not document `{key}`"
        );
    }
}
