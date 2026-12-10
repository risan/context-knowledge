mod common;

use common::proxy::RecordingProxy;
use common::sessions::{
    CollectHome, FixtureTurn, agy_conversation, append_claude, append_codex, append_omp,
    append_opencode, append_raw, claude_session, claude_subagent, codex_session, forget_touched,
    omp_child, omp_session, opencode_db, opencode_session,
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
    claude_session(home.home(), &cwd, "dup", start, &[FixtureTurn::User("dup")]);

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

const ONE_SESSION_SUMMARY: &str = "claude: 1 sessions, 1 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nagy: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n";

const MIXED_SUMMARY: &str = "claude: 4 sessions, 3 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nagy: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n";

#[test]
fn collect_sees_only_the_test_home() {
    let server = TestServer::start();
    let home = CollectHome::new();

    let output = home.ck(&server, &["collect", "--history"], None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    for harness in ["claude", "codex", "omp", "opencode", "agy"] {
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
    agy_conversation(home.home(), "agy-1", None, &cwd, start, &setup_turns());
    agy_conversation(
        home.home(),
        "agy-2",
        Some("agy-1"),
        &cwd,
        ts("2026-12-01T11:00:00Z"),
        &[
            FixtureTurn::Injected("task from the parent"),
            FixtureTurn::Assistant("sub-agent answer"),
        ],
    );

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    for (harness, session) in [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
        (ck::model::Harness::Agy, "agy-1"),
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
    let agy_child = session_row(&server, ck::model::Harness::Agy, "agy-2");
    assert_eq!(agy_child.parent.as_deref(), Some("agy-1"));
    assert_eq!(
        turn_texts(&server, ck::model::Harness::Agy, "agy-2"),
        vec![(ck::model::Author::Assistant, "sub-agent answer".to_string())]
    );
}

#[test]
fn harnesses_setting_chooses_what_collect_reads() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = ts("2026-12-01T10:00:00Z");
    claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[FixtureTurn::User("claude hi")],
    );
    agy_conversation(
        home.home(),
        "agy-1",
        None,
        &cwd,
        start,
        &[FixtureTurn::User("agy hi")],
    );
    let collected = |server: &TestServer| -> Vec<(ck::model::Harness, String)> {
        let mut rows: Vec<(ck::model::Harness, String)> = server
            .store()
            .list_sessions(false, 500)
            .unwrap()
            .into_iter()
            .map(|row| (row.harness, row.session))
            .collect();
        rows.sort();

        rows
    };

    home.write_config("[collect]\nharnesses = [\"agy\"]\n");
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let text = stdout_of(&output);
    assert!(
        text.starts_with("agy: 1 sessions, 1 turns\nskipped:"),
        "{text}"
    );
    assert_eq!(
        collected(&server),
        vec![(ck::model::Harness::Agy, "agy-1".to_string())]
    );

    // An empty list collects nothing and leaves stored sessions alone.
    home.write_config("[collect]\nharnesses = []\n");
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).starts_with("skipped:"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(collected(&server).len(), 1);

    home.write_config("[collect]\n");
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("uploaded 1 sessions, 1 turns"),
        "{}",
        stdout_of(&output)
    );
    assert_eq!(
        collected(&server),
        vec![
            (ck::model::Harness::Claude, "claude-1".to_string()),
            (ck::model::Harness::Agy, "agy-1".to_string()),
        ]
    );

    home.write_config("[collect]\nharnesses = [\"claude\", \"gemini\"]\n");
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(2), "{}", stdout_of(&output));
    assert!(
        stderr_of(&output).contains("\"gemini\""),
        "{}",
        stderr_of(&output)
    );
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
    for harness in ["claude", "omp", "opencode", "agy"] {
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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history >out </dev/null");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history 2>err");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history --dry-run");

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

    let run = home.ck_tty(&env, "\"$CK\" collect --history");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty(&env, "\"$CK\" collect --history >out </dev/null");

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
    let env = [("CK_SERVER", server.url()), ("CK_TOKEN", server.token())];

    let run = home.ck_tty_cols(30, &env, "\"$CK\" collect --history >out </dev/null");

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
        !run.output
            .contains("looking for repositories under include roots"),
        "{}",
        run.output
    );
    final_clear(&run.output);
}

fn ck_via(home: &CollectHome, url: &str, token: &str, args: &[&str]) -> std::process::Output {
    let mut command = home.command();
    command
        .args(args)
        .env("CK_SERVER", url)
        .env("CK_TOKEN", token);
    let finished = common::run_with_timeout_stdin(&mut command, 60, None);
    assert!(!finished.timed_out, "ck collect timed out");

    finished.output
}

fn identity(name: &str) -> String {
    format!("github.com/acme/{name}")
}

fn init_repo(home: &CollectHome, name: &str) -> std::path::PathBuf {
    let path = home.home().join(name);
    std::fs::create_dir_all(&path).unwrap();
    let mut git = common::base_command(home.home(), "git");
    git.args(["init", "-q"]).current_dir(&path);
    assert!(git.status().unwrap().success(), "git init {name}");

    path
}

fn codex_function_call(path: &std::path::Path, arguments: serde_json::Value) {
    append_raw(
        path,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"function_call","name":"shell","arguments":arguments.to_string()}
        }),
    );
}

#[test]
fn touched_repos_per_harness() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/c", "git@github.com:acme/c.git");
    home.repo("code/d", "git@github.com:acme/d.git");
    home.repo("code/g", "git@github.com:acme/g.git");
    home.repo("code/my repo", "git@github.com:acme/spaced.git");
    home.repo("code/q repo", "git@github.com:acme/q.git");
    home.repo("code/patch", "git@github.com:acme/patch.git");
    home.repo("code/x", "git@github.com:acme/x.git");
    init_repo(&home, "code/noremote");
    std::fs::create_dir_all(home.home().join("notes")).unwrap();
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    let spaced = format!("{root}/code/my repo/README.md");
    let q = format!("{root}/code/\"q repo\"/src");
    let calls = [
        json!({"file_path": format!("{root}/code/a/src/x.rs")}),
        json!({"file_path": "~/code/b/y.rs"}),
        json!({"command": "cd ../c && make"}),
        json!({"command": format!("cat \"{spaced}\"")}),
        json!({"command": format!("ls {q}")}),
        json!({"command": "cd ../d/sub && cd ../g"}),
        json!({"command": "cat $HOME/code/x/f"}),
        json!({"command": "ls code/x/*.rs"}),
        json!({"command": format!("ls {root}/code/x/*.rs")}),
        json!({"file_path": format!("{root}/code/x/*.rs")}),
        json!({"command": format!("cat {root}/code/x/$(whoami)")}),
        json!({"file_path": format!("{root}/notes/f.txt")}),
        json!({"file_path": format!("{root}/code/noremote/f")}),
    ];

    let mut claude_turns: Vec<FixtureTurn> = vec![FixtureTurn::User("start")];
    for input in &calls {
        claude_turns.push(FixtureTurn::ToolCall("Read", input.clone()));
    }
    claude_turns.push(FixtureTurn::ToolResult("{\"file_path\": \"/abs/x\"}"));
    claude_session(home.home(), &cwd, "claude-1", start, &claude_turns);
    let user_text = format!("see {root}/code/x/f");
    let claude_path = home
        .home()
        .join(".claude/projects")
        .join(cwd.replace(['/', '.'], "-"))
        .join("claude-1.jsonl");
    append_raw(
        &claude_path,
        json!({"type":"user","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:20Z","version":"2.1.337","uuid":"u20",
            "message":{"role":"user","content":user_text}}),
    );
    append_raw(
        &claude_path,
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:21Z","version":"2.1.337","uuid":"a21",
            "message":{"id":"m21","role":"assistant",
                "content":[{"type":"text","text":user_text}]}}),
    );

    let codex = codex_session(home.home(), &cwd, "codex-1", start, &[], None, None);
    codex_function_call(&codex, json!({"path": format!("{root}/code/a/src/x.rs")}));
    codex_function_call(&codex, json!({"path": "~/code/b/y.rs"}));
    codex_function_call(
        &codex,
        json!({"command": ["bash", "-lc", "cd ../c && make"]}),
    );
    codex_function_call(
        &codex,
        json!({"command": ["bash", "-lc", format!("cat \"{spaced}\"")]}),
    );
    codex_function_call(
        &codex,
        json!({"command": ["bash", "-lc", format!("ls {q}")]}),
    );
    codex_function_call(
        &codex,
        json!({"command": ["bash", "-lc", "cd ../d/sub && cd ../g"]}),
    );
    append_raw(
        &codex,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"custom_tool_call","name":"apply_patch",
                "input":format!("*** Begin Patch\n*** Update File: ../patch/src/lib.rs\n+*** Update File: {root}/code/x/evil.rs\n*** End Patch\n")}
        }),
    );
    append_raw(
        &codex,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"function_call","name":"shell",
                "arguments":format!("{{\"path\":\"{root}/code/x\"")}
        }),
    );
    append_raw(
        &codex,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"function_call_output",
                "output":format!("{{\"file_path\":\"{root}/code/x/f\"}}")}
        }),
    );

    let mut omp_turns: Vec<FixtureTurn> = vec![FixtureTurn::User("start")];
    for input in &calls {
        omp_turns.push(FixtureTurn::ToolCall("Read", input.clone()));
    }
    omp_turns.push(FixtureTurn::ToolResult("{\"file_path\": \"/abs/x\"}"));
    omp_session(home.home(), &cwd, "omp-1", start, &omp_turns);

    let conn = opencode_db(home.home());
    let mut opencode_turns: Vec<FixtureTurn> = vec![FixtureTurn::User("start")];
    for input in &calls {
        opencode_turns.push(FixtureTurn::ToolCall("Read", input.clone()));
    }
    opencode_turns.push(FixtureTurn::ToolResult("{\"file_path\": \"/abs/x\"}"));
    opencode_session(&conn, "opencode-1", None, &cwd, start, &opencode_turns);

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let mut expected = vec![
        identity("a"),
        identity("b"),
        identity("c"),
        identity("d"),
        identity("g"),
        identity("spaced"),
        identity("q"),
    ];
    expected.sort();
    for (harness, session, extra) in [
        (ck::model::Harness::Claude, "claude-1", None),
        (ck::model::Harness::Omp, "omp-1", None),
        (ck::model::Harness::Opencode, "opencode-1", None),
        (
            ck::model::Harness::Codex,
            "codex-1",
            Some(identity("patch")),
        ),
    ] {
        let stored = server.store().touched_repos(harness, session).unwrap();
        assert_eq!(stored.first(), Some(&identity("a")), "{harness:?}");
        let mut sorted = stored.clone();
        sorted.sort();
        let mut want = expected.clone();
        if let Some(extra) = extra {
            want.push(extra);
            want.sort();
        }
        assert_eq!(sorted, want, "{harness:?}");
    }
}

#[test]
fn touched_repos_respect_exclusions_and_privacy() {
    let server = TestServer::start();
    let home = CollectHome::new();
    home.write_config(
        "[collect]\nexclude = [\"github.com/acme/secret\", \"github.com/other/*\", \"~/scratch\"]\n",
    );
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/secret", "git@github.com:acme/secret.git");
    home.repo("code/o", "git@github.com:other/thing.git");
    let scratch = home.repo("scratch/s", "git@github.com:acme/s.git");
    home.repo("code/k", "git@github.com:acme/k.git");
    home.repo("code/k2", "git@github.com:acme/k2.git");
    home.repo("code/p", "git@github.com:acme/p.git");
    std::os::unix::fs::symlink(&scratch, a.join("link")).unwrap();
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let mut git = common::base_command(home.home(), "git");
    git.args(["init", "-q"]).current_dir(tmp.path());
    assert!(git.status().unwrap().success());
    let mut remote = common::base_command(home.home(), "git");
    remote
        .args(["remote", "add", "origin", "git@github.com:acme/tmp.git"])
        .current_dir(tmp.path());
    assert!(remote.status().unwrap().success());
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    let secret_text = format!("{root}/code/secret/f");
    let turns = vec![
        FixtureTurn::User("start"),
        FixtureTurn::ToolCall("Read", json!({"file_path": secret_text})),
        FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/o/f")})),
        FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/scratch/s/f")})),
        FixtureTurn::ToolCall(
            "Read",
            json!({"file_path": format!("{root}/code/a/link/f")}),
        ),
        FixtureTurn::ToolCall(
            "Read",
            json!({"file_path": tmp.path().join("f").display().to_string()}),
        ),
        FixtureTurn::ToolCall("Read", json!({"api_token": format!("{root}/code/k/f")})),
        FixtureTurn::ToolCall(
            "Read",
            json!({
                "api_token": format!("{root}/code/k2/f"),
                "description": format!("see {root}/code/k2/f")
            }),
        ),
        FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/b/f")})),
    ];
    let path = claude_session(home.home(), &cwd, "claude-1", start, &turns);
    append_raw(
        &path,
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:10Z","version":"2.1.337","uuid":"a10",
            "message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"before <private>alpha"}]}}),
    );
    append_raw(
        &path,
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:11Z","version":"2.1.337","uuid":"a11",
            "message":{"id":"m1","role":"assistant","content":[
                {"type":"tool_use","id":"t11","name":"Read",
                 "input":{"file_path":format!("{root}/code/p/f")}}]}}),
    );
    append_raw(
        &path,
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:12Z","version":"2.1.337","uuid":"a12",
            "message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"beta</private> after"}]}}),
    );

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let want = vec![identity("a"), identity("b")];
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(!bodies.is_empty());
    for body in &bodies {
        assert_eq!(body["touched_repos"], json!(want), "{body}");
        let repos = body["touched_repos"].as_array().unwrap();
        assert!(
            repos
                .iter()
                .all(|repo| !repo.as_str().unwrap().starts_with('/'))
        );
    }
    let stored = server
        .store()
        .touched_repos(ck::model::Harness::Claude, "claude-1")
        .unwrap();
    assert_eq!(stored, want);
    let texts = all_turn_texts(&server);
    assert!(
        texts.iter().any(|text| text.contains(&secret_text)),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .all(|text| !text.contains("alpha") && !text.contains("beta")),
        "{texts:?}"
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").cwd,
        cwd
    );
}

#[test]
fn touched_list_is_bounded_and_ranked() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let own = home.repo("code/r00", "git@github.com:acme/r00.git");
    for index in 1..25 {
        home.repo(
            &format!("code/r{index:02}"),
            &format!("git@github.com:acme/r{index:02}.git"),
        );
    }
    let root = home.home().display().to_string();
    let cwd = own.to_str().unwrap().to_string();
    let call = |index: usize| {
        FixtureTurn::ToolCall(
            "Read",
            json!({"file_path": format!("{root}/code/r{index:02}/f")}),
        )
    };
    let mut turns = vec![FixtureTurn::User("start")];
    for index in 1..25 {
        turns.push(call(index));
    }
    for _ in 0..3 {
        turns.push(call(24));
    }
    for _ in 0..2 {
        turns.push(call(23));
    }
    turns.push(call(1));
    turns.push(FixtureTurn::ToolCall(
        "Bash",
        json!({"command": format!("ls {root}/code/r22/f {root}/code/r22/g {root}/code/r22/h")}),
    ));
    claude_session(home.home(), &cwd, "claude-1", start, &turns);

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let mut want = vec![
        identity("r00"),
        identity("r24"),
        identity("r23"),
        identity("r01"),
        identity("r22"),
    ];
    for index in 2..17 {
        want.push(identity(&format!("r{index:02}")));
    }
    assert_eq!(want.len(), 20);
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(!bodies.is_empty());
    for body in &bodies {
        assert_eq!(body["touched_repos"], json!(want), "{body}");
    }
}

#[test]
fn ranking_counts_the_whole_source_before_the_first_upload() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let own = home.repo("code/r00", "git@github.com:acme/r00.git");
    for index in 1..22 {
        home.repo(
            &format!("code/r{index:02}"),
            &format!("git@github.com:acme/r{index:02}.git"),
        );
    }
    let root = home.home().display().to_string();
    let cwd = own.to_str().unwrap().to_string();
    let call = |index: usize| {
        FixtureTurn::ToolCall(
            "Read",
            json!({"file_path": format!("{root}/code/r{index:02}/f")}),
        )
    };
    let mut turns = vec![FixtureTurn::User("start")];
    for index in 1..21 {
        turns.push(call(index));
    }
    turns.extend((0..1979).map(|_| FixtureTurn::User("filler")));
    for _ in 0..5 {
        turns.push(call(21));
    }
    claude_session(home.home(), &cwd, "claude-1", start, &turns);

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let wanted = proxy.bodies("/api/v1/sessions").first().cloned().unwrap();
    let list = wanted["touched_repos"].as_array().unwrap();
    assert_eq!(list[0], identity("r00"));
    assert_eq!(list[1], identity("r21"));

    let home = CollectHome::new();
    home.repo("code/r00", "git@github.com:acme/r00.git");
    for index in 1..22 {
        home.repo(
            &format!("code/r{index:02}"),
            &format!("git@github.com:acme/r{index:02}.git"),
        );
    }
    let root = home.home().display().to_string();
    let cwd = home.home().join("code/r00").to_str().unwrap().to_string();
    let call = |index: usize| {
        FixtureTurn::ToolCall(
            "Read",
            json!({"file_path": format!("{root}/code/r{index:02}/f")}),
        )
    };
    let mut turns = vec![FixtureTurn::User("start")];
    for index in 1..21 {
        turns.push(call(index));
    }
    turns.extend((0..1979).map(|_| FixtureTurn::User("filler")));
    for _ in 0..5 {
        turns.push(call(21));
    }
    claude_session(home.home(), &cwd, "claude-1", start, &turns);

    let proxy = RecordingProxy::start(server.url());
    proxy.fail_sessions(true);
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_ne!(output.status.code(), Some(0), "{}", stderr_of(&output));

    proxy.fail_sessions(false);
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let retried = proxy.bodies("/api/v1/sessions").last().cloned().unwrap();
    assert_eq!(retried["touched_repos"], wanted["touched_repos"]);
}

fn positions(
    home: &CollectHome,
    ids: &[(ck::model::Harness, &str)],
) -> Vec<Option<ck::collect::state::Position>> {
    let path = home.home().join(".local/state/ck/collect.db");
    let state = ck::collect::state::CollectState::open(&path).unwrap();
    ids.iter()
        .map(|(harness, id)| state.position(*harness, id))
        .collect()
}

fn backfill_sessions(home: &CollectHome, cwd: &str, start: Timestamp) {
    let root = home.home().display().to_string();
    let b = format!("{root}/code/b/f");
    let claude = claude_session(
        home.home(),
        cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": b})),
        ],
    );
    let assistant = |text: &str, offset: &str| {
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":format!("2026-12-01T10:00:{offset}Z"),"version":"2.1.337",
            "uuid":"a9","message":{"id":"m9","role":"assistant",
                "content":[{"type":"text","text":text}]}})
    };
    append_raw(&claude, assistant("before <private>alpha", "20"));
    append_raw(
        &claude,
        json!({"type":"assistant","sessionId":"claude-1","cwd":cwd,
            "timestamp":"2026-12-01T10:00:21Z","version":"2.1.337","uuid":"a9",
            "message":{"id":"m9","role":"assistant","content":[
                {"type":"tool_use","id":"t9","name":"Read",
                 "input":{"file_path":format!("{root}/code/p/f")}}]}}),
    );
    let codex = codex_session(
        home.home(),
        cwd,
        "codex-1",
        start,
        &[FixtureTurn::User("start")],
        None,
        None,
    );
    append_raw(
        &codex,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"function_call","name":"shell",
                "arguments":json!({"path":format!("{root}/code/b/f")}).to_string()}
        }),
    );
    omp_session(
        home.home(),
        cwd,
        "omp-1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/b/f")})),
        ],
    );
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-1",
        None,
        cwd,
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/b/f")})),
        ],
    );
    let notes = home.work_dir("notes");
    claude_session(
        home.home(),
        notes.to_str().unwrap(),
        "notes-1",
        start,
        &[FixtureTurn::User("hello")],
    );
}

#[test]
fn backfill_delivers_touched_repos_without_resending_turns() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/p", "git@github.com:acme/p.git");
    let cwd = a.to_str().unwrap().to_string();
    backfill_sessions(&home, &cwd, start);
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let ids = [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
        (ck::model::Harness::Claude, "notes-1"),
    ];
    let before = positions(&home, &ids);
    forget_touched(&home, &server);

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert_eq!(bodies.len(), 5, "{bodies:?}");
    let want = vec![identity("a"), identity("b")];
    for body in &bodies {
        assert_eq!(body["turns"], json!([]), "{body}");
        let session = body["session"].as_str().unwrap();
        let harness = ck::model::Harness::parse(body["harness"].as_str().unwrap()).unwrap();
        assert_eq!(
            body["first_turn"].as_i64().unwrap(),
            session_row(&server, harness, session).turn_count,
            "{session}"
        );
        if session == "notes-1" {
            assert_eq!(body["touched_repos"], json!([]));
        } else {
            assert_eq!(body["touched_repos"], json!(want), "{session}");
        }
    }
    for (harness, session) in &ids {
        let stored = server.store().touched_repos(*harness, session).unwrap();
        if *session == "notes-1" {
            assert!(stored.is_empty());
        } else {
            assert_eq!(stored, want, "{session}");
        }
        assert!(!stored.iter().any(|repo| repo.ends_with("/p")));
    }
    assert_eq!(positions(&home, &ids), before);
    let path = home.home().join(".local/state/ck/collect.db");
    let state = ck::collect::state::CollectState::open(&path).unwrap();
    for (harness, session) in &ids {
        assert!(
            state
                .touched(*harness, session)
                .is_some_and(|touched| touched.delivered),
            "{session}"
        );
    }
    drop(state);

    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(proxy.bodies("/api/v1/sessions").len(), 5);
}

#[test]
fn backfill_retries_after_a_server_error() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/p", "git@github.com:acme/p.git");
    let cwd = a.to_str().unwrap().to_string();
    backfill_sessions(&home, &cwd, start);
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    forget_touched(&home, &server);
    let proxy = RecordingProxy::start(server.url());
    proxy.fail_sessions(true);
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_ne!(output.status.code(), Some(0));
    for (harness, session) in [
        (ck::model::Harness::Claude, "claude-1"),
        (ck::model::Harness::Codex, "codex-1"),
        (ck::model::Harness::Omp, "omp-1"),
        (ck::model::Harness::Opencode, "opencode-1"),
        (ck::model::Harness::Claude, "notes-1"),
    ] {
        assert!(
            server
                .store()
                .touched_repos(harness, session)
                .unwrap()
                .is_empty(),
            "{session}"
        );
    }
    proxy.fail_sessions(false);
    let before = proxy.bodies("/api/v1/sessions").len();
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(proxy.bodies("/api/v1/sessions").len(), before + 5);
}

#[test]
fn backfill_skips_deleted_and_excluded_sessions() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/p", "git@github.com:acme/p.git");
    let w2 = home.repo("code/w2", "git@github.com:acme/w2.git");
    let cwd = a.to_str().unwrap().to_string();
    backfill_sessions(&home, &cwd, start);
    let w2_cwd = w2.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &w2_cwd,
        "w2-1",
        start,
        &[FixtureTurn::User("w2")],
    );
    let omp = home.home().join(".omp/agent/sessions");
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    forget_touched(&home, &server);
    for entry in std::fs::read_dir(&omp).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            std::fs::remove_dir_all(entry.path()).unwrap();
        }
    }
    home.write_config("[collect]\nexclude = [\"github.com/acme/w2\"]\n");

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(bodies.iter().all(|body| body["session"] != "omp-1"));
    assert!(bodies.iter().all(|body| body["session"] != "w2-1"));
    assert!(!stderr_of(&output).contains("refused"));
}

#[test]
fn backfill_of_a_session_the_server_lost_reuploads_it() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    home.repo("code/p", "git@github.com:acme/p.git");
    let cwd = a.to_str().unwrap().to_string();
    backfill_sessions(&home, &cwd, start);
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let claude_turns = session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count;
    let notes_turns = session_row(&server, ck::model::Harness::Claude, "notes-1").turn_count;
    forget_touched(&home, &server);
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    conn.execute(
        "DELETE FROM session_repos WHERE session_seq IN
         (SELECT seq FROM sessions WHERE native_id IN ('claude-1', 'notes-1'))",
        [],
    )
    .unwrap();
    conn.execute(
        "DELETE FROM session_turns WHERE session_seq IN
         (SELECT seq FROM sessions WHERE native_id IN ('claude-1', 'notes-1'))",
        [],
    )
    .unwrap();
    conn.execute(
        "DELETE FROM sessions WHERE native_id IN ('claude-1', 'notes-1')",
        [],
    )
    .unwrap();
    drop(conn);

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count,
        claude_turns
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "notes-1").turn_count,
        notes_turns
    );
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "claude-1")
            .unwrap(),
        vec![identity("a"), identity("b")]
    );
}

#[test]
fn backfill_then_append_ranks_like_one_run() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    let b_repo = home.repo("code/B", "git@github.com:acme/B.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    let s2 = claude_session(
        home.home(),
        &cwd,
        "s2",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/a/f1")})),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let old = session_row(&server, ck::model::Harness::Claude, "s2").turn_count;
    forget_touched(&home, &server);
    append_claude(
        &s2,
        &cwd,
        "s2",
        ts("2026-12-02T10:00:00Z"),
        &[
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/B/f")})),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/a/f2")})),
        ],
    );
    let _ = b_repo;
    claude_session(
        home.home(),
        &cwd,
        "s1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/a/f1")})),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/B/f")})),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/a/f2")})),
        ],
    );

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    for body in proxy.bodies("/api/v1/sessions") {
        if body["session"] == "s2" {
            assert!(body["first_turn"].as_i64().unwrap() >= old, "{body}");
        }
    }
    let s1 = server
        .store()
        .touched_repos(ck::model::Harness::Claude, "s1")
        .unwrap();
    let s2 = server
        .store()
        .touched_repos(ck::model::Harness::Claude, "s2")
        .unwrap();
    assert_eq!(s1, s2);
    assert!(s1.iter().any(|repo| repo == &identity("b")), "{s1:?}");
}

#[test]
fn path_exclusion_added_after_a_failed_upload_is_never_sent() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/b/f")})),
        ],
    );
    let proxy = RecordingProxy::start(server.url());
    proxy.fail_sessions(true);
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_ne!(output.status.code(), Some(0));
    home.write_config("[collect]\nexclude = [\"~/code/b\"]\n");
    let failed = proxy.bodies("/api/v1/sessions").len();
    proxy.fail_sessions(false);
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(bodies.len() > failed);
    assert!(
        bodies[failed..]
            .iter()
            .all(|body| body["touched_repos"] == json!([identity("a")])),
        "{bodies:?}"
    );
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "claude-1")
            .unwrap(),
        vec![identity("a")]
    );
}

#[test]
fn exclusion_added_after_delivery_stops_future_lists() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    let path = claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/b/f")})),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    home.write_config("[collect]\nexclude = [\"~/code/b\"]\n");
    append_claude(
        &path,
        &cwd,
        "claude-1",
        ts("2026-12-02T10:00:00Z"),
        &[FixtureTurn::User("second")],
    );

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(!bodies.is_empty());
    assert!(
        bodies
            .iter()
            .all(|body| body["touched_repos"] == json!([identity("a")])),
        "{bodies:?}"
    );
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Claude, "claude-1")
            .unwrap(),
        vec![identity("a"), identity("b")]
    );
    let sent = proxy.bodies("/api/v1/sessions").len();
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(proxy.bodies("/api/v1/sessions").len(), sent);
}

#[test]
fn call_appended_during_upload_is_counted_next_run() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    let c = home.repo("code/c", "git@github.com:acme/c.git");
    home.repo("code/B", "git@github.com:acme/B.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();
    let mut turns = vec![
        FixtureTurn::User("start"),
        FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/c/f")})),
    ];
    turns.extend((0..1999).map(|_| FixtureTurn::User("filler")));
    let path = claude_session(home.home(), &cwd, "claude-1", start, &turns);
    let _ = c;

    let proxy = RecordingProxy::start(server.url());
    let appended = path.clone();
    let cwd_copy = cwd.clone();
    proxy.on_first(
        "/api/v1/sessions",
        Box::new(move || {
            append_raw(
                &appended,
                json!({"type":"assistant","sessionId":"claude-1","cwd":cwd_copy,
                    "timestamp":"2026-12-01T11:00:00Z","version":"2.1.337","uuid":"late",
                    "message":{"id":"late","role":"assistant","content":[
                        {"type":"tool_use","id":"late","name":"Read",
                         "input":{"file_path":format!("{root}/code/B/f")}}]}}),
            );
        }),
    );
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0]["turns"], json!([]));
    let list = bodies[0]["touched_repos"].as_array().unwrap();
    assert!(
        list.iter().any(|repo| repo == &json!(identity("b"))),
        "{list:?}"
    );

    let first_list = list.clone();
    std::fs::remove_dir_all(home.home().join(".local/state/ck")).unwrap();
    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let fresh = proxy.bodies("/api/v1/sessions").first().cloned().unwrap();
    assert_eq!(fresh["touched_repos"], json!(first_list));
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(proxy.bodies("/api/v1/sessions").len(), 1);
}

fn codex_script(path: &std::path::Path, input: &str) {
    append_raw(
        path,
        json!({
            "timestamp":"2026-12-01T10:00:01Z","type":"response_item",
            "payload":{"type":"custom_tool_call","name":"exec","input":input}
        }),
    );
}

#[test]
fn quoted_paths_in_a_script_input_are_touched() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/jb-admin-api", "git@github.com:acme/jb-admin-api.git");
    home.repo("code/pattern", "git@github.com:acme/pattern.git");
    home.repo("code/escaped", "git@github.com:acme/escaped.git");
    home.repo("code/neighbour", "git@github.com:acme/neighbour.git");
    home.repo("code/unterminated", "git@github.com:acme/unterminated.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();

    let codex = codex_session(home.home(), &cwd, "codex-1", start, &[], None, None);
    codex_script(
        &codex,
        &format!(
            "const out = await tools.exec_command({{cmd:\"nl -ba app/Services/PaginatedList.php\", workdir:\"{root}/code/jb-admin-api\"}});\ntext(out);"
        ),
    );
    codex_script(
        &codex,
        &format!(
            "tools.exec_command({{cmd:\"cat AGENTS.md\", workdir:\"{root}\"}}); read('{root}/AGENTS.md');"
        ),
    );
    codex_script(
        &codex,
        &format!("tools.exec_command({{cmd:\"rg\", args:[\"{root}/code/pattern/app/Models\"]}});"),
    );
    codex_script(
        &codex,
        &format!("log(\"{root}/code/escaped/x\\\" + \\\"{root}/code/neighbour\");"),
    );
    codex_script(&codex, &format!("log(\"{root}/code/unterminated"));

    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Codex, "codex-1")
            .unwrap(),
        vec![
            identity("a"),
            identity("jb-admin-api"),
            identity("pattern"),
            identity("escaped"),
        ]
    );
}

#[test]
fn quoted_paths_keep_the_list_at_twenty_and_the_ranking() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let own = home.repo("code/r00", "git@github.com:acme/r00.git");
    for index in 1..=20 {
        home.repo(
            &format!("code/r{index:02}"),
            &format!("git@github.com:acme/r{index:02}.git"),
        );
    }
    let root = home.home().display().to_string();
    let cwd = own.to_str().unwrap().to_string();

    let codex = codex_session(home.home(), &cwd, "codex-1", start, &[], None, None);
    for index in 1..=19 {
        codex_function_call(
            &codex,
            json!({"path": format!("{root}/code/r{index:02}/f")}),
        );
    }
    codex_script(&codex, &format!("read(\"{root}/code/r20/f\");"));
    codex_script(&codex, &format!("read('{root}/code/r05/f');"));

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let mut want = vec![identity("r00"), identity("r05")];
    for index in (1..=19).filter(|index| *index != 5) {
        want.push(identity(&format!("r{index:02}")));
    }
    assert_eq!(want.len(), 20);
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(!bodies.is_empty());
    for body in &bodies {
        assert_eq!(body["touched_repos"], json!(want), "{body}");
    }
}

#[test]
fn a_quoted_repo_found_after_a_full_list_is_stored_leaves_the_outgoing_list_at_twenty() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let own = home.repo("code/r00", "git@github.com:acme/r00.git");
    for index in 1..=21 {
        home.repo(
            &format!("code/r{index:02}"),
            &format!("git@github.com:acme/r{index:02}.git"),
        );
    }
    let root = home.home().display().to_string();
    let cwd = own.to_str().unwrap().to_string();

    let codex = codex_session(home.home(), &cwd, "codex-1", start, &[], None, None);
    for index in 1..=19 {
        codex_function_call(
            &codex,
            json!({"path": format!("{root}/code/r{index:02}/f")}),
        );
    }
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let mut stored = vec![identity("r00")];
    stored.extend((1..=19).map(|index| identity(&format!("r{index:02}"))));
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Codex, "codex-1")
            .unwrap(),
        stored
    );

    codex_script(&codex, &format!("read(\"{root}/code/r21/f\");"));
    codex_script(&codex, &format!("read('{root}/code/r21/g');"));
    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));

    let mut outgoing = vec![identity("r00"), identity("r21")];
    outgoing.extend((1..=18).map(|index| identity(&format!("r{index:02}"))));
    assert_eq!(outgoing.len(), 20);
    let bodies = proxy.bodies("/api/v1/sessions");
    assert!(!bodies.is_empty());
    for body in &bodies {
        assert_eq!(body["touched_repos"], json!(outgoing), "{body}");
    }
    // The server keeps what it stored first and appends the new repository.
    stored.push(identity("r21"));
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Codex, "codex-1")
            .unwrap(),
        stored
    );
}

/// Puts the client state back as a client with the earlier detection rules
/// left it: the old key, and no count for the repositories the new rules find.
fn restore_old_detection(home: &CollectHome, server: &TestServer, found_later: &[&str]) {
    let path = home.home().join(".local/state/ck/collect.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    // The earlier key is the exclusion fingerprint alone.
    conn.execute(
        "UPDATE touched SET rules_key = substr(rules_key, instr(rules_key || char(10), char(10)) + 1)
         WHERE rules_key LIKE 'touched-detection%'",
        [],
    )
    .unwrap();
    for name in found_later {
        conn.execute(
            "DELETE FROM touched_repos WHERE identity = ?1",
            [identity(name)],
        )
        .unwrap();
    }
    drop(conn);
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    for name in found_later {
        conn.execute(
            "DELETE FROM session_repos WHERE repo = ?1",
            [identity(name)],
        )
        .unwrap();
    }
}

#[test]
fn sessions_counted_under_an_old_key_are_recounted_and_delivered_once() {
    let server = TestServer::start();
    let home = CollectHome::new();
    let start = ts("2026-12-01T10:00:00Z");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    home.repo("code/b", "git@github.com:acme/b.git");
    let root = home.home().display().to_string();
    let cwd = a.to_str().unwrap().to_string();

    let codex = codex_session(
        home.home(),
        &cwd,
        "codex-1",
        start,
        &[FixtureTurn::User("start"), FixtureTurn::Assistant("done")],
        None,
        None,
    );
    codex_script(
        &codex,
        &format!("tools.exec_command({{cmd:\"ls\", workdir:\"{root}/code/b\"}});"),
    );
    claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User("start"),
            FixtureTurn::ToolCall("Read", json!({"file_path": format!("{root}/code/a/f")})),
        ],
    );
    let output = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let codex_turns = session_row(&server, ck::model::Harness::Codex, "codex-1").turn_count;
    let claude_turns = session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count;
    let before = positions(
        &home,
        &[
            (ck::model::Harness::Codex, "codex-1"),
            (ck::model::Harness::Claude, "claude-1"),
        ],
    );
    restore_old_detection(&home, &server, &["b"]);
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Codex, "codex-1")
            .unwrap(),
        vec![identity("a")]
    );

    let proxy = RecordingProxy::start(server.url());
    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let bodies = proxy.bodies("/api/v1/sessions");
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    for body in &bodies {
        assert_eq!(body["turns"], json!([]), "{body}");
    }
    let codex_body = bodies
        .iter()
        .find(|body| body["session"] == "codex-1")
        .unwrap();
    assert_eq!(
        codex_body["touched_repos"],
        json!([identity("a"), identity("b")])
    );
    assert_eq!(
        server
            .store()
            .touched_repos(ck::model::Harness::Codex, "codex-1")
            .unwrap(),
        vec![identity("a"), identity("b")]
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Codex, "codex-1").turn_count,
        codex_turns
    );
    assert_eq!(
        session_row(&server, ck::model::Harness::Claude, "claude-1").turn_count,
        claude_turns
    );
    assert_eq!(
        positions(
            &home,
            &[
                (ck::model::Harness::Codex, "codex-1"),
                (ck::model::Harness::Claude, "claude-1"),
            ],
        ),
        before
    );

    let output = ck_via(
        &home,
        &proxy.url(),
        server.token(),
        &["collect", "--history"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(proxy.bodies("/api/v1/sessions").len(), 2);
}
