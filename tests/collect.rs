mod common;

use common::sessions::{
    CollectHome, FixtureTurn, append_claude, append_codex, append_omp, append_opencode, append_raw,
    claude_session, claude_subagent, codex_session, omp_child, omp_session, opencode_db,
    opencode_session,
};
use common::{TEST_DEVICE, TestServer, free_port_url};
use jiff::Timestamp;
use serde_json::{Value, json};

fn ts(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn final_clear(output: &str) -> usize {
    let index = output
        .rfind("\r\x1b[K")
        .unwrap_or_else(|| panic!("no progress clear in {output:?}"));
    let rest = &output[index..];
    for marker in ["scanning ", "looking for repositories", "uploading "] {
        assert!(
            !rest.contains(marker),
            "{marker:?} after the final clear in {output:?}"
        );
    }

    index
}

fn turn_texts(
    server: &TestServer,
    harness: ck::model::Harness,
    session: &str,
) -> Vec<(ck::model::Author, String)> {
    server
        .store()
        .session_turns(harness, session, 0)
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|stored| (stored.turn.author, stored.turn.text))
        .collect()
}

fn session_row(
    server: &TestServer,
    harness: ck::model::Harness,
    session: &str,
) -> ck::api::SessionSummary {
    server
        .store()
        .list_sessions(false, 500)
        .unwrap()
        .into_iter()
        .find(|row| row.harness == harness && row.session == session)
        .unwrap_or_else(|| panic!("no {harness:?} session {session}"))
}

fn all_turn_texts(server: &TestServer) -> Vec<String> {
    let mut texts = Vec::new();
    for row in server.store().list_sessions(false, 500).unwrap() {
        for stored in server
            .store()
            .session_turns(row.harness, &row.session, 0)
            .unwrap()
            .unwrap()
        {
            texts.push(stored.turn.text);
        }
    }

    texts
}

fn setup_turns() -> Vec<FixtureTurn<'static>> {
    vec![
        FixtureTurn::User("user said"),
        FixtureTurn::Thinking,
        FixtureTurn::Assistant("assistant said"),
        FixtureTurn::ToolCall("Bash", json!({"command":"ls"})),
        FixtureTurn::ToolResult("a.txt"),
        FixtureTurn::Injected("injected text"),
    ]
}

fn four_harnesses(
    home: &CollectHome,
    cwd: &str,
    start: Timestamp,
) -> (
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
    rusqlite::Connection,
) {
    let claude = claude_session(home.home(), cwd, "claude-1", start, &setup_turns());
    let codex = codex_session(
        home.home(),
        cwd,
        "codex-1",
        start,
        &setup_turns(),
        None,
        None,
    );
    let omp = omp_session(home.home(), cwd, "omp-1", start, &setup_turns());
    let conn = opencode_db(home.home());
    opencode_session(&conn, "opencode-1", None, cwd, start, &setup_turns());

    (claude, codex, omp, conn)
}

fn one_session(home: &CollectHome) {
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("hi")],
    );
}

fn mixed_outcomes(home: &CollectHome, server: &TestServer) {
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    claude_session(
        home.home(),
        &cwd,
        "dup",
        start,
        &[FixtureTurn::User("dup")],
    );

    let output = home.ck(server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    std::fs::remove_dir_all(home.home().join(".local/state/ck")).unwrap();

    claude_session(
        home.home(),
        &cwd,
        "kept",
        start,
        &[FixtureTurn::User("kept")],
    );
    claude_session(
        home.home(),
        &cwd,
        "private",
        start,
        &[FixtureTurn::User("<private>gone</private>")],
    );
    claude_session(
        home.home(),
        &format!("/{}", "a".repeat(4096)),
        "too-long",
        start,
        &[FixtureTurn::User("refused")],
    );
}

const ONE_SESSION_SUMMARY: &str = "claude: 1 sessions, 1 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n";

const MIXED_SUMMARY: &str = "claude: 4 sessions, 3 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n";

#[test]
fn collect_sees_only_the_test_home() {
    let server = TestServer::start();
    let home = CollectHome::new();

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    for harness in ["claude", "codex", "omp", "opencode"] {
        assert!(
            text.contains(&format!("{harness}: not installed")),
            "{text}"
        );
    }
    assert!(home.home().join(".local/state/ck/collect.db").is_file());
}

#[test]
fn collects_each_harness_into_normalized_form() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    let (claude, _codex, _omp, _conn) = four_harnesses(&home, &cwd, start);
    let subagent = claude_subagent(
        &claude,
        "x",
        &cwd,
        ts("2026-12-01T11:00:00Z"),
        &[FixtureTurn::User("prompt")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    for (harness, session) in [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
    ] {
        let row = session_row(&server, harness, session);
        assert_eq!(row.cwd, cwd);
        assert_eq!(row.repo.as_deref(), Some("github.com/acme/widgets"));
        assert_eq!(row.started_at, start);
        let texts = turn_texts(&server, harness, session);
        let mut expected = vec![
            (ck::model::Author::User, "user said".to_string()),
            (ck::model::Author::Assistant, "assistant said".to_string()),
            (
                ck::model::Author::Tool,
                "Bash {\"command\":\"ls\"}".to_string(),
            ),
            (ck::model::Author::Tool, "a.txt".to_string()),
        ];
        if harness == ck::model::Harness::Omp {
            expected.push((ck::model::Author::Assistant, "injected text".to_string()));
        }
        assert_eq!(texts, expected, "{harness:?}");
    }

    let child = session_row(&server, ck::model::Harness::Claude, "claude-1/agent-x");
    assert_eq!(child.parent.as_deref(), Some("claude-1"));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Claude, "claude-1/agent-x"),
        vec![(ck::model::Author::Assistant, "prompt".to_string())]
    );
    assert!(subagent.is_file());
}

#[test]
fn rerun_uploads_nothing_and_appended_turns_once() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    let (claude, codex, omp, conn) = four_harnesses(&home, &cwd, start);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let before: Vec<i64> = [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
    ]
    .into_iter()
    .map(|(harness, session)| session_row(&server, harness, session).turn_count)
    .collect();

    let output = home.ck(&server, &["collect", "--history"], None);
    assert!(
        stdout_of(&output).contains("uploaded 0 sessions, 0 turns"),
        "{}",
        stdout_of(&output)
    );

    let later = ts("2026-12-02T10:00:00Z");
    let appended = [
        FixtureTurn::User("appended user"),
        FixtureTurn::Assistant("appended assistant"),
    ];
    append_claude(&claude, &cwd, "claude-1", later, &appended);
    append_codex(&codex, &cwd, later, &appended);
    append_omp(&omp, "omp-1", later, &appended);
    append_opencode(&conn, "opencode-1", later, &appended);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert!(
        stdout_of(&output).contains("uploaded 4 sessions, 8 turns"),
        "{}",
        stdout_of(&output)
    );
    let sessions = [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
    ];
    for (index, (harness, session)) in sessions.into_iter().enumerate() {
        let row = session_row(&server, harness, session);
        assert_eq!(row.turn_count, before[index] + 2, "{harness:?}");
        let texts = turn_texts(&server, harness, session);
        assert_eq!(texts[texts.len() - 2].1, "appended user", "{harness:?}");
        assert_eq!(
            texts[texts.len() - 1].1,
            "appended assistant",
            "{harness:?}"
        );
    }

    let output = home.ck(&server, &["collect", "--history"], None);
    assert!(
        stdout_of(&output).contains("uploaded 0 sessions, 0 turns"),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn stopped_server_exits_2_and_loses_nothing() {
    let mut server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    let (claude, codex, omp, conn) = four_harnesses(&home, &cwd, start);

    let dead = free_port_url();
    let output = home.ck_plain(
        &["collect", "--history"],
        &[("CK_SERVER", &dead), ("CK_TOKEN", server.token())],
        None,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr_of(&output).contains(&dead), "{}", stderr_of(&output));
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .unwrap();
    assert_eq!(state.position(ck::model::Harness::Claude, "claude-1"), None);
    drop(state);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    server.stop();
    let later = ts("2026-12-02T10:00:00Z");
    let appended = [
        FixtureTurn::User("after stop"),
        FixtureTurn::Assistant("still here"),
    ];
    append_claude(&claude, &cwd, "claude-1", later, &appended);
    append_codex(&codex, &cwd, later, &appended);
    append_omp(&omp, "omp-1", later, &appended);
    append_opencode(&conn, "opencode-1", later, &appended);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));

    server.restart();
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 4 sessions, 8 turns"),
        "{}",
        stdout_of(&output)
    );
    for (harness, session) in [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
    ] {
        let row = session_row(&server, harness, session);
        let turns = server
            .store()
            .session_turns(harness, session, 0)
            .unwrap()
            .unwrap();
        assert_eq!(turns.len() as i64, row.turn_count, "{harness:?}");
        let seqs: Vec<i64> = turns.iter().map(|stored| stored.seq).collect();
        assert_eq!(seqs, (0..row.turn_count).collect::<Vec<_>>(), "{harness:?}");
    }
}

#[test]
fn include_root_collects_repo_and_worktree_only() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"~/code\"]\n");
    let repo = home.repo("code/widgets", "git@github.com:acme/widgets.git");
    let worktree = home.home().join("elsewhere/widgets-wt");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    home.worktree(&repo, &worktree);
    let other = home.work_dir("other");
    let start = ts("2026-12-01T10:00:00Z");

    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        start,
        &[FixtureTurn::User("in repo")],
    );
    codex_session(
        home.home(),
        worktree.to_str().unwrap(),
        "codex-1",
        start,
        &[FixtureTurn::User("in worktree")],
        None,
        Some("git@github.com:acme/widgets.git"),
    );
    omp_session(
        home.home(),
        other.to_str().unwrap(),
        "omp-1",
        start,
        &[FixtureTurn::User("outside")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 outside include roots"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1")
            .repo
            .as_deref(),
        Some("github.com/acme/widgets")
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Codex, "codex-1")
            .repo
            .as_deref(),
        Some("github.com/acme/widgets")
    );
    assert!(
        server
            .store()
            .list_sessions(false, 500)
            .unwrap()
            .iter()
            .all(|row| row.session != "omp-1")
    );
}

#[test]
fn include_owner_pattern_collects_only_chains_rooted_in_that_owner() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"github.com/acme/*\"]\n");
    let widgets = home.repo("widgets", "git@github.com:acme/widgets.git");
    let other = home.repo("other-x", "git@github.com:other/x.git");
    let widgets_cwd = widgets.to_str().unwrap().to_string();
    let other_cwd = other.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");

    let acme = claude_session(
        home.home(),
        &widgets_cwd,
        "acme-1",
        start,
        &[FixtureTurn::User("acme work")],
    );
    claude_subagent(
        &acme,
        "a",
        &other_cwd,
        start,
        &[FixtureTurn::Assistant("other work")],
    );
    let outside = claude_session(
        home.home(),
        &other_cwd,
        "other-1",
        start,
        &[FixtureTurn::User("outside work")],
    );
    claude_subagent(
        &outside,
        "b",
        &widgets_cwd,
        start,
        &[FixtureTurn::Assistant("widgets work")],
    );

    let output = home.ck(&server, &["collect", "--history", "--dry-run"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        stdout_of(&output),
        "would collect claude github.com/acme/widgets: 1 sessions\n\
         would collect claude github.com/other/x: 1 sessions\n\
         skipped: 0 excluded, 0 own jobs, 2 outside include roots, 0 before setup, 0 with unknown parent\n\
         would collect 2 sessions; nothing uploaded\n"
    );
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    assert!(text.contains("2 outside include roots"), "{text}");
    assert!(text.contains("uploaded 2 sessions, 2 turns"), "{text}");

    let sessions = server.store().list_sessions(false, 500).unwrap();
    let mut ids: Vec<&str> = sessions.iter().map(|row| row.session.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["acme-1", "acme-1/agent-a"]);
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "acme-1")
            .repo
            .as_deref(),
        Some("github.com/acme/widgets")
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "acme-1/agent-a")
            .repo
            .as_deref(),
        Some("github.com/other/x")
    );
}

#[test]
fn exclude_owner_pattern_uploads_nothing_from_that_owner() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\nexclude = [\"github.com/acme/*\"]\n");
    let widgets = home.repo("widgets", "git@github.com:acme/widgets.git");
    let team_tool = home.repo("team-tool", "git@github.com:acme/team/tool.git");
    let other = home.repo("other-x", "git@github.com:other/x.git");
    let widgets_cwd = widgets.to_str().unwrap().to_string();
    let other_cwd = other.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");

    claude_session(
        home.home(),
        &widgets_cwd,
        "w-1",
        start,
        &[FixtureTurn::User("acme root")],
    );
    claude_session(
        home.home(),
        team_tool.to_str().unwrap(),
        "t-1",
        start,
        &[FixtureTurn::User("acme team")],
    );
    let visible = claude_session(
        home.home(),
        &other_cwd,
        "o-1",
        start,
        &[FixtureTurn::User("visible work")],
    );
    claude_subagent(
        &visible,
        "c",
        &widgets_cwd,
        start,
        &[FixtureTurn::Assistant("acme child")],
    );
    let widgets_file = home
        .home()
        .join(".claude/projects")
        .join(widgets_cwd.replace(['/', '.'], "-"))
        .join("w-1.jsonl");
    claude_subagent(
        &widgets_file,
        "d",
        &other_cwd,
        start,
        &[FixtureTurn::Assistant("outside child")],
    );
    let gone = home
        .home()
        .join(".claude/projects")
        .join(widgets_cwd.replace(['/', '.'], "-"))
        .join("gone.jsonl");
    claude_subagent(
        &gone,
        "x",
        &widgets_cwd,
        start,
        &[FixtureTurn::Assistant("orphan")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    assert!(text.contains("4 excluded"), "{text}");
    assert!(text.contains("1 with unknown parent"), "{text}");
    let sessions = server.store().list_sessions(false, 500).unwrap();
    let ids: Vec<&str> = sessions.iter().map(|row| row.session.as_str()).collect();
    assert_eq!(ids, ["o-1"]);
    assert_eq!(all_turn_texts(&server), ["visible work"]);
}

#[test]
fn plain_run_writes_the_exact_summary_and_nothing_on_stderr() {
    let server = TestServer::start();
    let home = CollectHome::new();
    one_session(&home);

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(stdout_of(&output), ONE_SESSION_SUMMARY);
    assert_eq!(stderr_of(&output), "");
}

#[test]
fn summary_counts_cleaned_unchanged_and_refused_sessions() {
    let server = TestServer::start();
    let home = CollectHome::new();
    mixed_outcomes(&home, &server);

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert_eq!(stdout_of(&output), MIXED_SUMMARY);
    assert_eq!(
        stderr_of(&output),
        "ck: 1 sessions were refused or a harness failed; see ck status\n"
    );
}

#[test]
fn private_text_excluded_repo_and_keys_never_reach_the_server() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\nexclude = [\"github.com/acme/secret\"]\n");
    let widgets = home.repo("widgets", "git@github.com:acme/widgets.git");
    let secret = home.repo("secret-repo", "git@github.com:acme/secret.git");
    let start = ts("2026-12-01T10:00:00Z");

    claude_session(
        home.home(),
        secret.to_str().unwrap(),
        "secret-1",
        start,
        &[FixtureTurn::User("zebracorn")],
    );
    let long_key = format!("sk-ant-api03-{}", "x".repeat(40));
    let private = format!("<private>launch codes 4417</private> AKIAIOSFODNN7EXAMPLE {long_key}");
    claude_session(
        home.home(),
        widgets.to_str().unwrap(),
        "claude-1",
        start,
        &[
            FixtureTurn::User(&private),
            FixtureTurn::ToolCall(
                "Bash",
                json!({
                    "url":"https://api.example.com",
                    "headers":{"Authorization":"Bearer abcdefgh12345678"},
                    "raw":"Authorization:\tBearer\tqwertyui87654321"
                }),
            ),
            FixtureTurn::ToolCall(
                "Bash",
                json!({
                    "connection":"Server=db;Password=\"quokka7;wombat9\";Note=<private>okapi-note</private>",
                    "command":"export DB_PASSWORD=\"numbat42x\""
                }),
            ),
        ],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let sessions = server.store().list_sessions(false, 500).unwrap();
    assert!(sessions.iter().all(|row| row.session != "secret-1"));
    assert!(sessions.iter().any(|row| row.session == "claude-1"));
    let texts = all_turn_texts(&server);
    for forbidden in [
        "zebracorn",
        "launch codes",
        "AKIAIOSFODNN7EXAMPLE",
        "sk-ant-api03",
        "abcdefgh12345678",
        "qwertyui87654321",
        "quokka7",
        "wombat9",
        "okapi-note",
        "numbat42x",
        "fixture-credential-zq9",
    ] {
        assert!(
            texts.iter().all(|text| !text.contains(forbidden)),
            "{forbidden} reached the server"
        );
    }
    let joined = texts.join("\n");
    assert!(joined.contains("Server=db"), "{joined}");
    assert!(joined.contains("[redacted aws-access-key]"));
    assert!(joined.contains("[redacted api-key]"));
    assert!(joined.contains("[redacted token]"));
}

#[test]
fn job_directory_sessions_and_children_are_skipped() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let jobs = home.home().join("data/ck/jobs/run1");
    std::fs::create_dir_all(&jobs).unwrap();
    let ordinary = home.work_dir("ordinary");
    let start = ts("2026-12-01T10:00:00Z");
    let jobs_text = jobs.to_str().unwrap();
    let ordinary_text = ordinary.to_str().unwrap();

    let claude = claude_session(
        home.home(),
        jobs_text,
        "claude-parent",
        start,
        &[FixtureTurn::User("job")],
    );
    claude_subagent(
        &claude,
        "x",
        ordinary_text,
        ts("2026-12-01T11:00:00Z"),
        &[FixtureTurn::User("claude child")],
    );
    codex_session(
        home.home(),
        jobs_text,
        "codex-parent",
        start,
        &[FixtureTurn::User("job")],
        None,
        None,
    );
    codex_session(
        home.home(),
        ordinary_text,
        "codex-child",
        start,
        &[FixtureTurn::User("codex child")],
        Some("codex-parent"),
        None,
    );
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-parent",
        None,
        jobs_text,
        start,
        &[FixtureTurn::User("job")],
    );
    opencode_session(
        &conn,
        "opencode-child",
        Some("opencode-parent"),
        ordinary_text,
        start,
        &[FixtureTurn::User("opencode child")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("6 own jobs"),
        "{}",
        stdout_of(&output)
    );
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());
}

#[test]
fn scheduled_run_skips_sessions_before_setup_and_history_collects_them() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let now = ts("2026-12-08T10:00:00Z");
    home.mark_setup(now);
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
        now + jiff::SignedDuration::from_secs(2),
        &[FixtureTurn::User("new")],
    );

    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 before setup"),
        "{}",
        stdout_of(&output)
    );
    assert!(
        server
            .store()
            .list_sessions(false, 500)
            .unwrap()
            .iter()
            .any(|row| row.session == "newer")
    );
    assert!(
        !server
            .store()
            .list_sessions(false, 500)
            .unwrap()
            .iter()
            .any(|row| row.session == "older")
    );

    let output = home.ck(&server, &["collect", "--history", "--dry-run"], None);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        text.contains("would collect claude github.com/acme/widgets: 1 sessions"),
        "{text}"
    );
    assert!(
        text.contains("would collect 1 sessions; nothing uploaded"),
        "{text}"
    );
    assert_eq!(server.store().list_sessions(false, 500).unwrap().len(), 1);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(server.store().list_sessions(false, 500).unwrap().len(), 2);

    let older = home
        .home()
        .join(".claude/projects")
        .join(cwd.replace(['/', '.'], "-"))
        .join("older.jsonl");
    append_claude(
        &older,
        &cwd,
        "older",
        ts("2026-12-09T10:00:00Z"),
        &[FixtureTurn::User("new line")],
    );
    let output = home.ck(&server, &["collect"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 1 sessions, 1 turns"),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn collect_without_setup_exits_2() {
    let server = TestServer::start();
    let home = CollectHome::new();

    let output = home.ck(&server, &["collect"], None);

    assert_eq!(output.status.code(), Some(2));
    let error = stderr_of(&output);
    assert!(error.contains("ck setup"), "{error}");
    assert!(error.contains("--history"), "{error}");
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());
}

#[test]
fn partial_line_waits_for_the_next_run() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "partial",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("one")],
    );
    let line = json!({
        "type":"user","sessionId":"partial","cwd":cwd,
        "timestamp":"2026-12-01T10:00:05Z","version":"2.1.337","uuid":"u9",
        "message":{"role":"user","content":"two"}
    })
    .to_string();
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(line.as_bytes()).unwrap();
    }

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Claude, "partial")
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        ["one"]
    );

    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"\n").unwrap();
    }
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let texts: Vec<String> = turn_texts(&server, ck::model::Harness::Claude, "partial")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts, ["one", "two"]);
}

#[test]
fn malformed_record_is_counted_and_the_rest_collected() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "malformed",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("one"), FixtureTurn::User("two")],
    );
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(2, "{not json");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 malformed records skipped"),
        "{}",
        stdout_of(&output)
    );
    let texts: Vec<String> = turn_texts(&server, ck::model::Harness::Claude, "malformed")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts, ["one", "two"]);
}

#[test]
fn missing_harnesses_report_zero_sessions() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    codex_session(
        home.home(),
        repo.to_str().unwrap(),
        "codex-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("hi")],
        None,
        None,
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    for harness in ["claude", "omp", "opencode"] {
        assert!(
            text.contains(&format!("{harness}: not installed")),
            "{text}"
        );
    }
}

#[test]
fn unknown_format_session_is_skipped_and_reported() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let path = home
        .home()
        .join(".omp/agent/sessions/-work-widgets/2026_x.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n",
            json!({"type":"title","v":1}),
            json!({"type":"session","version":4,"id":"future","cwd":"/work/widgets",
                "timestamp":"2026-12-01T10:00:00Z"})
        ),
    )
    .unwrap();

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 sessions in unknown format"),
        "{}",
        stdout_of(&output)
    );
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());
    let report = server.store().collect_runs().unwrap();
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].report.unknown_format_sessions.len(), 1);
    assert_eq!(
        report[0].report.unknown_format_sessions[0].session,
        "future"
    );
}

#[test]
fn opencode_is_read_while_a_writer_is_open() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-1",
        None,
        &cwd,
        start,
        &[FixtureTurn::User("committed")],
    );
    let writer = rusqlite::Connection::open(home.home().join("data/opencode/opencode.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    writer
        .execute(
            "INSERT INTO session_message
             (id, session_id, type, seq, time_created, time_updated, data)
             VALUES ('pending', 'opencode-1', 'user', 99, 0, 0, '{\"text\":\"pending\"}')",
            [],
        )
        .unwrap();

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Opencode, "opencode-1")
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        ["committed"]
    );

    writer.execute_batch("COMMIT").unwrap();
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Opencode, "opencode-1")
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        ["committed", "pending"]
    );
}

#[test]
fn default_scope_skips_cache_and_tmp() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.repo("widgets", "git@github.com:acme/widgets.git");
    let start = ts("2026-12-01T10:00:00Z");
    let cache = home.home().join(".cache/job1");
    std::fs::create_dir_all(&cache).unwrap();
    let other = home.work_dir("other");

    claude_session(
        home.home(),
        cache.to_str().unwrap(),
        "cache",
        start,
        &[FixtureTurn::User("cache")],
    );
    claude_session(
        home.home(),
        "/tmp/ck-fixture-x",
        "tmp",
        start,
        &[FixtureTurn::User("tmp")],
    );
    claude_session(
        home.home(),
        other.to_str().unwrap(),
        "kept",
        start,
        &[FixtureTurn::User("kept")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("2 excluded"),
        "{}",
        stdout_of(&output)
    );
    let sessions = server.store().list_sessions(false, 500).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session, "kept");
}

#[test]
fn concurrent_run_is_refused() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let state_dir = home.home().join(".local/state/ck");
    std::fs::create_dir_all(&state_dir).unwrap();
    let lock = std::fs::File::create(state_dir.join("collect.lock")).unwrap();
    lock.try_lock().unwrap();

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_of(&output).contains("another ck collect is running"),
        "{}",
        stderr_of(&output)
    );
    drop(lock);
}

#[test]
fn run_report_is_posted() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("hi"), FixtureTurn::Assistant("hello")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let runs = server.store().collect_runs().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].device, TEST_DEVICE);
    assert_eq!(runs[0].report.result, ck::api::RunResult::Ok);
    assert_eq!(runs[0].report.harnesses[0].sessions, 1);
    assert_eq!(runs[0].report.harnesses[0].turns, 2);
    assert_eq!(
        runs[0].report.next_run_at, None,
        "history without setup schedules nothing"
    );
}

#[test]
fn refused_session_is_reported_and_others_continue() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let start = ts("2026-12-01T10:00:00Z");
    let long_cwd = format!("/{}", "a".repeat(4096));
    claude_session(
        home.home(),
        &long_cwd,
        "too-long",
        start,
        &[FixtureTurn::User("refused")],
    );
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "kept",
        start,
        &[FixtureTurn::User("kept")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    let sessions = server.store().list_sessions(false, 500).unwrap();
    assert!(sessions.iter().any(|row| row.session == "kept"));
    assert!(sessions.iter().all(|row| row.session != "too-long"));
    let runs = server.store().collect_runs().unwrap();
    assert_eq!(runs[0].report.result, ck::api::RunResult::Partial);
    assert!(!runs[0].report.errors.is_empty());
}

#[test]
fn shrunken_file_is_renumbered_from_zero() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let turns: Vec<FixtureTurn> = (0..10)
        .map(|index| {
            if index % 2 == 0 {
                FixtureTurn::User("x")
            } else {
                FixtureTurn::Assistant("y")
            }
        })
        .collect();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &turns,
    );
    let original = std::fs::read_to_string(&path).unwrap();

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count,
        10
    );

    let lines: Vec<&str> = original.lines().collect();
    let cut = format!("{}\n", lines[..10].join("\n"));
    std::fs::write(&path, &cut).unwrap();
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count,
        10
    );

    std::fs::write(&path, &original).unwrap();
    append_claude(
        &path,
        &cwd,
        "claude-1",
        ts("2026-12-02T10:00:00Z"),
        &[
            FixtureTurn::User("eleven"),
            FixtureTurn::Assistant("twelve"),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let row = session_row(&server, ck::model::Harness::Claude, "claude-1");
    assert_eq!(row.turn_count, 12);
    let texts: Vec<String> = turn_texts(&server, ck::model::Harness::Claude, "claude-1")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts[10], "eleven");
    assert_eq!(texts[11], "twelve");
    let stored = server
        .store()
        .session_turns(ck::model::Harness::Claude, "claude-1", 0)
        .unwrap()
        .unwrap();
    assert_eq!(stored.len() as i64, row.turn_count);
}

#[test]
fn one_record_larger_than_a_batch_is_split() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let cwd = home
        .repo("widgets", "git@github.com:acme/widgets.git")
        .to_str()
        .unwrap()
        .to_string();
    let start = ts("2026-12-01T10:00:00Z");

    let claude = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[FixtureTurn::User("first")],
    );
    let block = "b".repeat(60_000);
    let mut content = Vec::new();
    for index in 0..20 {
        content.push(
            json!({"type":"tool_result","tool_use_id":format!("t{index}"),
            "content":format!("{block}{index}")}),
        );
    }
    append_raw(
        &claude,
        json!({"type":"user","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:05:00Z","version":"2.1.337","uuid":"big",
            "message":{"role":"user","content":content}}),
    );

    let conn = opencode_db(home.home());
    let names: Vec<String> = (0..300).map(|index| format!("tool{index}")).collect();
    let inputs: Vec<Value> = (0..300).map(|index| json!({"i": index})).collect();
    let results: Vec<String> = (0..300).map(|index| format!("result {index}")).collect();
    let mut turns = Vec::new();
    for index in 0..300 {
        turns.push(FixtureTurn::ToolCall(&names[index], inputs[index].clone()));
        turns.push(FixtureTurn::ToolResult(&results[index]));
    }
    opencode_session(&conn, "opencode-1", None, &cwd, start, &turns);

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    for (harness, session) in [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
    ] {
        let row = session_row(&server, harness, session);
        let stored = server
            .store()
            .session_turns(harness, session, 0)
            .unwrap()
            .unwrap();
        assert_eq!(stored.len() as i64, row.turn_count, "{harness:?}");
        let seqs: Vec<i64> = stored.iter().map(|stored| stored.seq).collect();
        assert_eq!(seqs, (0..row.turn_count).collect::<Vec<_>>(), "{harness:?}");
    }
    // The Claude line's 20 blocks (over 1 MiB together) all arrive, in order,
    // after the first turn.
    let claude_texts: Vec<String> = turn_texts(&server, ck::model::Harness::Claude, "claude-1")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(claude_texts.len(), 21);
    assert_eq!(claude_texts[0], "first");
    for index in 0..20 {
        assert_eq!(claude_texts[index + 1], format!("{block}{index}"));
    }

    let texts: Vec<String> = turn_texts(&server, ck::model::Harness::Opencode, "opencode-1")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts.len(), 600);
    for index in 0..300 {
        assert_eq!(texts[index * 2], format!("tool{index} {{\"i\":{index}}}"));
        assert_eq!(texts[index * 2 + 1], format!("result {index}"));
    }
}

#[test]
fn private_block_split_across_lines_and_runs_is_removed() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("start")],
    );
    let assistant = |content: Value, offset: &str| {
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":format!("2026-12-01T10:00:{offset}Z"),"version":"2.1.337",
            "uuid":"a1","message":{"id":"m1","role":"assistant","content":content}})
    };
    append_raw(
        &path,
        assistant(
            json!([{"type":"text","text":"before <private>alpha"}]),
            "10",
        ),
    );
    append_raw(
        &path,
        assistant(
            json!([{"type":"tool_use","id":"t1","name":"Bash",
            "input":{"command":"leaked"}}]),
            "11",
        ),
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let joined = all_turn_texts(&server).join("\n");
    assert!(joined.contains("before "), "{joined}");

    append_raw(
        &path,
        assistant(json!([{"type":"text","text":"beta</private> after"}]), "12"),
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let texts = all_turn_texts(&server);
    let joined = texts.join("\n");
    for forbidden in ["alpha", "beta", "leaked"] {
        assert!(
            texts.iter().all(|text| !text.contains(forbidden)),
            "{forbidden} reached the server"
        );
    }
    assert!(joined.contains(" after"), "{joined}");
}

#[test]
fn run_report_with_many_unknown_sessions_is_stored() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let directory = home.home().join(".omp/agent/sessions/-work-widgets");
    std::fs::create_dir_all(&directory).unwrap();
    for index in 0..21 {
        std::fs::write(
            directory.join(format!("2026_x{index}.jsonl")),
            format!(
                "{}\n{}\n",
                json!({"type":"title","v":1}),
                json!({"type":"session","version":4,"id":format!("future-{index}"),
                    "cwd":"/work/widgets","timestamp":"2026-12-01T10:00:00Z"})
            ),
        )
        .unwrap();
    }

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let runs = server.store().collect_runs().unwrap();
    assert_eq!(runs[0].report.unknown_format_sessions.len(), 20);
    assert_eq!(runs[0].report.harnesses[2].unknown_format, 21);
}

#[test]
fn claude_session_upgraded_mid_file_waits_at_the_new_version() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[
            FixtureTurn::User("one"),
            FixtureTurn::Assistant("two"),
            FixtureTurn::User("three"),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let state_path = home.home().join(".local/state/ck/collect.db");
    let state = ck::collect::state::CollectState::open(&state_path).unwrap();
    let position = state
        .position(ck::model::Harness::Claude, "claude-1")
        .unwrap();
    drop(state);
    let old_offset = position.offset;

    for (index, text) in ["newer one", "newer two"].into_iter().enumerate() {
        append_raw(
            &path,
            json!({"type":"user","sessionId":"claude-1","cwd":cwd,
                "timestamp":format!("2026-12-02T10:00:0{index}Z"),"version":"3.0.0",
                "uuid":format!("n{index}"),"message":{"role":"user","content":text}}),
        );
    }

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 sessions in unknown format"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count,
        3
    );
    let state = ck::collect::state::CollectState::open(&state_path).unwrap();
    assert_eq!(
        state
            .position(ck::model::Harness::Claude, "claude-1")
            .unwrap()
            .offset,
        old_offset
    );
    let runs = server.store().collect_runs().unwrap();
    assert_eq!(runs[0].report.unknown_format_sessions.len(), 1);
}

#[test]
fn private_key_split_across_lines_is_removed() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("start")],
    );
    let assistant = |text: &str, offset: &str| {
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":format!("2026-12-01T10:00:{offset}Z"),"version":"2.1.337",
            "uuid":"a2","message":{"id":"m2","role":"assistant",
                "content":[{"type":"text","text":text}]}})
    };
    append_raw(&path, assistant("key -----BEGIN PRIVATE KEY-----", "20"));
    append_raw(&path, assistant("MIIEvQIBADANBgtopsecret", "21"));

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        all_turn_texts(&server)
            .iter()
            .all(|text| !text.contains("MIIEvQ"))
    );

    append_raw(&path, assistant("-----END PRIVATE KEY----- done", "22"));
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let texts = all_turn_texts(&server);
    assert!(texts.iter().all(|text| !text.contains("MIIEvQ")));
    assert!(texts.join("\n").contains("[redacted private-key]"));
    assert!(texts.iter().any(|text| text.contains(" done")));
}

#[test]
fn long_session_is_read_in_chunks() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let texts: Vec<String> = (0..2100).map(|index| format!("turn {index}")).collect();
    let turns: Vec<FixtureTurn> = texts.iter().map(|text| FixtureTurn::User(text)).collect();
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &turns,
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let row = session_row(&server, ck::model::Harness::Claude, "claude-1");
    assert_eq!(row.turn_count, 2100);
    let stored: Vec<String> = turn_texts(&server, ck::model::Harness::Claude, "claude-1")
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(stored, texts);
}

#[test]
fn failed_run_shows_in_status_until_the_next_run() {
    let mut server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("one")],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    server.stop();
    append_claude(
        &path,
        &cwd,
        "claude-1",
        ts("2026-12-02T10:00:00Z"),
        &[FixtureTurn::User("two")],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .unwrap();
    assert!(state.undelivered_run().is_some());
    drop(state);

    server.restart();
    let output = home.ck(&server, &["status"], None);
    let text = stdout_of(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let url = server.url();
    assert!(
        text.contains("collect (this machine): last run")
            && text.contains("failed")
            && text.contains(url)
            && text.contains("; not reported to the server:"),
        "{text}"
    );
    let output = home.ck(&server, &["status", "--json"], None);
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["collection"]["local_run"]["result"], "failed");

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let output = home.ck(&server, &["status"], None);
    assert!(!stdout_of(&output).contains("(this machine)"));
    let output = home.ck(&server, &["status", "--json"], None);
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["collection"]["local_run"], Value::Null);
    assert_eq!(
        server.store().collect_runs().unwrap()[0].report.result,
        ck::api::RunResult::Ok
    );
}

#[test]
fn report_post_failure_is_kept_locally() {
    let mut server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    claude_session(
        home.home(),
        repo.to_str().unwrap(),
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("one")],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    server.stop();
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(
        stderr_of(&output).contains("cannot report the run to the server"),
        "{}",
        stderr_of(&output)
    );
    // The summary is still printed before the delivery error (C10).
    assert!(
        stdout_of(&output).contains("uploaded 0 sessions, 0 turns"),
        "{}",
        stdout_of(&output)
    );

    server.restart();
    let output = home.ck(&server, &["status"], None);
    assert!(
        stdout_of(&output).contains("; not reported to the server: cannot reach ck server"),
        "{}",
        stdout_of(&output)
    );
    let output = home.ck(&server, &["status", "--json"], None);
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(body["collection"]["local_run"]["delivery_error"].is_string());
}

#[test]
fn gap_beyond_the_first_chunk_recovers() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let texts: Vec<String> = (0..4500).map(|index| format!("turn {index}")).collect();
    let turns: Vec<FixtureTurn> = texts.iter().map(|text| FixtureTurn::User(text)).collect();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &turns,
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    conn.execute("DELETE FROM session_turns WHERE seq >= 3000", [])
        .unwrap();
    conn.execute("UPDATE sessions SET turn_count = 3000", [])
        .unwrap();
    drop(conn);

    append_claude(
        &path,
        &cwd,
        "claude-1",
        ts("2026-12-02T10:00:00Z"),
        &[
            FixtureTurn::User("turn 4500"),
            FixtureTurn::User("turn 4501"),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let row = session_row(&server, ck::model::Harness::Claude, "claude-1");
    assert_eq!(row.turn_count, 4502);
    let stored = server
        .store()
        .session_turns(ck::model::Harness::Claude, "claude-1", 0)
        .unwrap()
        .unwrap();
    assert_eq!(stored.len(), 4502);
    let seqs: Vec<i64> = stored.iter().map(|stored| stored.seq).collect();
    assert_eq!(seqs, (0..4502).collect::<Vec<_>>());
    let mut expected = texts.clone();
    expected.push("turn 4500".to_string());
    expected.push("turn 4501".to_string());
    for (index, stored) in stored.iter().enumerate().skip(3000) {
        assert_eq!(stored.turn.text, expected[index], "seq {index}");
    }
}

#[test]
fn child_without_its_parent_waits() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let parent = home
        .home()
        .join(".claude/projects")
        .join(cwd.replace(['/', '.'], "-"))
        .join("parent.jsonl");
    let child = claude_subagent(
        &parent,
        "x",
        &cwd,
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("prompt")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("1 with unknown parent"),
        "{}",
        stdout_of(&output)
    );
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());

    claude_session(
        home.home(),
        &cwd,
        "parent",
        ts("2026-12-01T09:00:00Z"),
        &[FixtureTurn::User("root")],
    );
    assert!(child.is_file());
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(server.store().list_sessions(false, 500).unwrap().len(), 2);
}

#[test]
fn codex_subagent_without_a_parent_id_is_not_collected() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let directory = home.home().join(".codex/sessions/2026/12/08");
    std::fs::create_dir_all(&directory).unwrap();
    for (name, parent) in [("absent", None), ("null", Some(Value::Null))] {
        let mut payload = json!({
            "id": format!("child-{name}"),
            "cwd": home.home().join("other").to_str().unwrap(),
            "timestamp": "2026-12-01T10:00:00Z",
            "cli_version": "0.174.0",
            "source": {"subagent": {"other": "guardian"}}
        });
        if let Some(parent) = parent {
            payload["parent_thread_id"] = parent;
        }
        std::fs::write(
            directory.join(format!("rollout-{name}.jsonl")),
            format!(
                "{}\n{}\n",
                json!({"timestamp":"2026-12-01T10:00:00Z","type":"session_meta","payload":payload}),
                json!({"timestamp":"2026-12-01T10:00:01Z","type":"response_item",
                    "payload":{"type":"message","role":"user",
                        "content":[{"type":"input_text","text":"prompt"}]}})
            ),
        )
        .unwrap();
    }

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("2 with unknown parent"),
        "{}",
        stdout_of(&output)
    );
    assert!(server.store().list_sessions(false, 500).unwrap().is_empty());
    let state =
        ck::collect::state::CollectState::open(&home.home().join(".local/state/ck/collect.db"))
            .unwrap();
    assert_eq!(
        state.position(ck::model::Harness::Codex, "child-absent"),
        None
    );
    assert_eq!(
        state.position(ck::model::Harness::Codex, "child-null"),
        None
    );
}

#[test]
fn worktree_of_a_deep_repo_counts_for_include() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"~/code\"]\n");
    let repo = home.repo("code/a/b/c/d/deep", "git@github.com:acme/deep.git");
    let worktree = home.home().join("elsewhere/deep-wt");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    home.worktree(&repo, &worktree);
    codex_session(
        home.home(),
        worktree.to_str().unwrap(),
        "codex-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("deep worktree")],
        None,
        None,
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let row = session_row(&server, ck::model::Harness::Codex, "codex-1");
    assert_eq!(row.repo.as_deref(), Some("github.com/acme/deep"));
}

#[test]
fn omp_child_is_collected_as_a_child() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let root = omp_session(
        home.home(),
        &cwd,
        "omp-root",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("root")],
    );
    let child = omp_child(
        &root,
        "Watcher",
        ts("2026-12-01T10:00:02Z"),
        &[FixtureTurn::User("child prompt")],
    );

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(child.is_file());
    let row = session_row(&server, ck::model::Harness::Omp, "child-Watcher");
    assert_eq!(row.parent.as_deref(), Some("omp-root"));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Omp, "child-Watcher"),
        vec![(ck::model::Author::Assistant, "child prompt".to_string())]
    );
}

#[test]
fn terminal_stderr_shows_progress_and_stdout_is_unchanged() {
    let server = TestServer::start();
    let home = CollectHome::new();
    one_session(&home);
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history >out </dev/null");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(run.output.contains("scanning claude"), "{}", run.output);
    assert!(
        run.output.contains("uploading 1/1 sessions, 1 turns"),
        "{}",
        run.output
    );
    final_clear(&run.output);
    assert_eq!(
        std::fs::read_to_string(home.home().join("out")).unwrap(),
        ONE_SESSION_SUMMARY
    );
}

#[test]
fn stderr_to_a_file_gets_no_progress() {
    let server = TestServer::start();
    let home = CollectHome::new();
    one_session(&home);
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history 2>err");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert_eq!(
        std::fs::read_to_string(home.home().join("err")).unwrap(),
        ""
    );
    assert!(
        run.output.contains("uploaded 1 sessions, 1 turns"),
        "{}",
        run.output
    );
    assert!(!run.output.contains("\x1b[K"), "{}", run.output);
    assert!(!run.output.contains("scanning "), "{}", run.output);
}

#[test]
fn dry_run_shows_scanning_but_no_upload() {
    let server = TestServer::start();
    let home = CollectHome::new();
    one_session(&home);
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history --dry-run");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(run.output.contains("scanning claude"), "{}", run.output);
    assert!(!run.output.contains("uploading "), "{}", run.output);
    let cleared = final_clear(&run.output);
    assert!(
        run.output[cleared..].contains("would collect 1 sessions; nothing uploaded"),
        "{}",
        run.output
    );
}

#[test]
fn failed_upload_clears_the_line_before_the_error() {
    let home = CollectHome::new();
    one_session(&home);
    let url = free_port_url();
    let env = [("CK_SERVER", url.as_str()), ("CK_TOKEN", "x")];

    let run = home.ck_tty(&env, "$CK collect --history");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert!(
        run.output.contains("uploading 0/1 sessions, 0 turns"),
        "{}",
        run.output
    );
    let cleared = final_clear(&run.output);
    let error = run.output.rfind("ck: ").expect("the error line");
    assert!(cleared < error, "{}", run.output);
}

#[test]
fn zero_candidates_show_no_upload_phase_and_still_report() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(run.output.contains("scanning claude"), "{}", run.output);
    assert!(!run.output.contains("uploading "), "{}", run.output);
    final_clear(&run.output);
    assert_eq!(server.store().collect_runs().unwrap().len(), 1);
}

#[test]
fn outside_root_worktree_shows_the_repository_walk() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"~/code\"]\n");
    let repo = home.repo("code/a/b/c/d/deep", "git@github.com:acme/deep.git");
    let worktree = home.home().join("elsewhere/deep-wt");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    home.worktree(&repo, &worktree);
    codex_session(
        home.home(),
        worktree.to_str().unwrap(),
        "codex-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("deep worktree")],
        None,
        None,
    );
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(
        run.output
            .contains("looking for repositories under include roots"),
        "{}",
        run.output
    );
    final_clear(&run.output);
    assert_eq!(
        session_row(&server, ck::model::Harness::Codex, "codex-1")
            .repo
            .as_deref(),
        Some("github.com/acme/deep")
    );
}

#[test]
fn owner_only_include_never_shows_the_repository_walk() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"github.com/acme/*\"]\n");
    let other = home.repo("other-x", "git@github.com:other/x.git");
    claude_session(
        home.home(),
        other.to_str().unwrap(),
        "claude-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("outside")],
    );
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    assert!(
        run.output.contains("1 outside include roots"),
        "{}",
        run.output
    );
    assert!(
        !run.output.contains("looking for repositories"),
        "{}",
        run.output
    );
}

#[test]
fn upload_counts_cover_cleaned_unchanged_and_refused_sessions() {
    let server = TestServer::start();
    let home = CollectHome::new();
    mixed_outcomes(&home, &server);
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty(&env, "$CK collect --history >out </dev/null");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(2), "{}", run.output);
    assert!(
        run.output.contains("uploading 0/4 sessions, 0 turns"),
        "{}",
        run.output
    );
    assert!(
        run.output.contains("uploading 4/4 sessions, 1 turns"),
        "{}",
        run.output
    );
    let cleared = final_clear(&run.output);
    let error = run.output.rfind("ck: ").expect("the error line");
    assert!(cleared < error, "{}", run.output);
    assert_eq!(
        std::fs::read_to_string(home.home().join("out")).unwrap(),
        MIXED_SUMMARY
    );
}

#[test]
fn narrow_terminal_keeps_one_line() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config("[collect]\ninclude = [\"~/code\"]\n");
    let repo = home.repo("code/a/b/c/d/deep", "git@github.com:acme/deep.git");
    let worktree = home.home().join("elsewhere/deep-wt");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    home.worktree(&repo, &worktree);
    codex_session(
        home.home(),
        worktree.to_str().unwrap(),
        "codex-1",
        ts("2026-12-01T10:00:00Z"),
        &[FixtureTurn::User("deep worktree")],
        None,
        None,
    );
    let env = [
        ("CK_SERVER", server.url()),
        ("CK_TOKEN", server.token()),
    ];

    let run = home.ck_tty_cols(30, &env, "$CK collect --history >out </dev/null");

    assert!(!run.timed_out, "{}", run.output);
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
    for piece in run.output.split('\r') {
        if let Some(before) = piece.split("\x1b[K").next()
            && piece.contains("\x1b[K")
        {
            assert!(
                before.chars().count() <= 29,
                "{before:?} in {:?}",
                run.output
            );
        }
    }
    assert!(
        run.output.contains("looking for reposito"),
        "{}",
        run.output
    );
    assert!(
        !run
            .output
            .contains("looking for repositories under include roots"),
        "{}",
        run.output
    );
    final_clear(&run.output);
}
