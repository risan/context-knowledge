mod common;

use std::path::Path;
use std::process::Output;

use ck::model::{Author, Harness, Quote, RecordContent, RecordState, Source, Status};
use ck::store::Store;
use common::provider::{
    FakeProvider, deepseek_config, extract_json, finding_json, judge_json, quote_json, seed_session,
};
use common::sessions::{
    CollectHome, FixtureTurn, append_claude, claude_session, codex_session, forget_touched,
    omp_session, opencode_db, opencode_session,
};
use common::{TestServer, run_with_timeout, wait_until};
use jiff::Timestamp;
use serde_json::{Value, json};

const T0: &str = "2026-11-01T00:00:00Z";
const T1: &str = "2026-12-01T10:00:00Z";
const T2: &str = "2026-12-02T00:00:00Z";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn count(server: &TestServer, table: &str) -> i64 {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();

    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn ck_in(home: &CollectHome, server: &TestServer, dir: &Path, args: &[&str]) -> Output {
    let mut command = home.command();
    command
        .current_dir(dir)
        .args(args)
        .env("CK_SERVER", server.url())
        .env("CK_TOKEN", server.token());
    let finished = run_with_timeout(&mut command, 20);
    assert!(!finished.timed_out, "ck {args:?} timed out");

    finished.output
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn wait_summaries(server: &TestServer, expected: i64) {
    wait_until(40, "the extraction jobs to finish", || {
        count(server, "session_summaries") >= expected
    });
}

#[test]
fn four_harness_fixtures_each_yield_a_summary_and_cited_findings() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on(
        "FIXTURE-CLAUDE",
        &extract_json(
            "Claude fixture summary",
            json!([finding_json(
                "fact",
                "Claude fixture fact",
                "The claude fixture records its own note.",
                json!([quote_json(0, "FIXTURE-CLAUDE: claude session note", true)])
            )]),
        ),
    );
    fake.on(
        "FIXTURE-CODEX",
        &extract_json(
            "Codex fixture summary",
            json!([finding_json(
                "vendor-contract",
                "Acme support contract renews every March",
                "The Acme support contract with the vendor renews every March.",
                json!([quote_json(
                    0,
                    "FIXTURE-CODEX: the Acme support contract renews every March",
                    true
                )])
            )]),
        ),
    );
    fake.on(
        "FIXTURE-OMP",
        &extract_json(
            "Omp fixture summary",
            json!([finding_json(
                "gotcha",
                "Omp fixture gotcha",
                "The omp fixture records a gotcha.",
                json!([quote_json(0, "FIXTURE-OMP: omp session note", true)])
            )]),
        ),
    );
    fake.on(
        "FIXTURE-OPENCODE",
        &extract_json(
            "Opencode fixture summary",
            json!([finding_json(
                "procedure",
                "Opencode fixture procedure",
                "The opencode fixture records a procedure.",
                json!([quote_json(
                    0,
                    "FIXTURE-OPENCODE: opencode session note",
                    true
                )])
            )]),
        ),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let start = at(T1);
    claude_session(
        home.home(),
        &cwd,
        "claude-1",
        start,
        &[
            FixtureTurn::User("FIXTURE-CLAUDE: claude session note"),
            FixtureTurn::Assistant("noted"),
        ],
    );
    codex_session(
        home.home(),
        &cwd,
        "codex-1",
        start,
        &[
            FixtureTurn::User("FIXTURE-CODEX: the Acme support contract renews every March"),
            FixtureTurn::Assistant("noted"),
        ],
        None,
        None,
    );
    omp_session(
        home.home(),
        &cwd,
        "omp-1",
        start,
        &[
            FixtureTurn::User("FIXTURE-OMP: omp session note"),
            FixtureTurn::Assistant("noted"),
        ],
    );
    let conn = opencode_db(home.home());
    opencode_session(
        &conn,
        "opencode-1",
        None,
        &cwd,
        start,
        &[
            FixtureTurn::User("FIXTURE-OPENCODE: opencode session note"),
            FixtureTurn::Assistant("noted"),
        ],
    );
    drop(conn);

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(
        collect.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&collect.stderr)
    );
    wait_summaries(&server, 4);

    let store = server.store();
    for (harness, session) in [
        (Harness::Claude, "claude-1"),
        (Harness::Codex, "codex-1"),
        (Harness::Omp, "omp-1"),
        (Harness::Opencode, "opencode-1"),
    ] {
        let summary = store
            .session_summary(harness, session)
            .unwrap()
            .unwrap_or_else(|| panic!("{harness:?} has no summary"));
        assert!(!summary.record_ids.is_empty(), "{harness:?}");
        let turns = store.session_turns(harness, session, 0).unwrap().unwrap();
        for record_id in &summary.record_ids {
            let record = store.get_record(record_id).unwrap().unwrap();
            for source in &record.state.sources {
                if let Source::Session { quotes, .. } = source {
                    for quote in quotes {
                        assert_eq!(quote.author, Author::User);
                        assert!(
                            turns
                                .iter()
                                .any(|turn| collapse(&turn.turn.text)
                                    .contains(&collapse(&quote.text))),
                            "{harness:?} quote {:?} is not in the stored turns",
                            quote.text
                        );
                    }
                }
            }
        }
    }

    let codex_summary = store
        .session_summary(Harness::Codex, "codex-1")
        .unwrap()
        .unwrap();
    let contract = store
        .get_record(&codex_summary.record_ids[0])
        .unwrap()
        .unwrap();
    assert_eq!(contract.state.content.kind, "vendor-contract");
    assert_eq!(
        contract.state.content.title,
        "Acme support contract renews every March"
    );

    let found = ck_in(
        &home,
        &server,
        &repo,
        &["search", "acme", "support", "contract"],
    );
    assert_eq!(found.status.code(), Some(0));
    let text = String::from_utf8_lossy(&found.stdout);
    let first = text.lines().next().unwrap_or("");
    assert!(first.contains(&contract.id), "{first}");
}

#[test]
fn short_session_with_one_decision_yields_it() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on(
        "We'll use port 7878",
        &extract_json(
            "Port decision.",
            json!([finding_json(
                "decision",
                "Server port",
                "The ck server uses port 7878.",
                json!([quote_json(
                    0,
                    "We'll use port 7878 for the ck server.",
                    true
                )])
            )]),
        ),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &cwd,
        "short-1",
        at(T1),
        &[
            FixtureTurn::User("We'll use port 7878 for the ck server."),
            FixtureTurn::Assistant("OK."),
        ],
    );

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_summaries(&server, 1);

    let store = server.store();
    assert_eq!(store.counts().unwrap().total, 1);
    let summary = store
        .session_summary(Harness::Claude, "short-1")
        .unwrap()
        .unwrap();
    let record = store.get_record(&summary.record_ids[0]).unwrap().unwrap();
    assert_eq!(record.state.content.kind, "decision");
    assert_eq!(record.state.status, Status::Confirmed);
}

#[test]
fn fabricated_quote_is_rejected_others_kept() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on(
        "FABRICATED-TURN",
        &extract_json(
            "One kept.",
            json!([
                finding_json(
                    "fact",
                    "Kept fact",
                    "A real fact.",
                    json!([quote_json(0, "FABRICATED-TURN real fact", true)])
                ),
                finding_json(
                    "fact",
                    "Fabricated fact",
                    "A made up fact.",
                    json!([quote_json(0, "words that were never said", true)])
                ),
            ]),
        ),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &cwd,
        "fabricated-1",
        at(T1),
        &[
            FixtureTurn::User("FABRICATED-TURN real fact"),
            FixtureTurn::Assistant("ok"),
        ],
    );

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_summaries(&server, 1);

    assert_eq!(server.store().counts().unwrap().total, 1);
    let status = home.ck(&server, &["status"], None);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(
        text.contains("findings: 1 accepted, 1 rejected (quote not found), 0 invalid"),
        "{text}"
    );
}

#[test]
fn user_preference_confirmed_assistant_recommendation_unverified() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on(
        "I prefer tabs over spaces",
        &extract_json(
            "Preference and recommendation.",
            json!([
                finding_json(
                    "preference",
                    "Indentation",
                    "Tabs are preferred over spaces in this repo.",
                    json!([quote_json(
                        0,
                        "I prefer tabs over spaces in this repo.",
                        true
                    )])
                ),
                finding_json(
                    "fact",
                    "Linting",
                    "Clippy pedantic is recommended.",
                    json!([quote_json(1, "I recommend enabling clippy pedantic.", true)])
                ),
            ]),
        ),
    );
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    claude_session(
        home.home(),
        &cwd,
        "preference-1",
        at(T1),
        &[
            FixtureTurn::User("I prefer tabs over spaces in this repo."),
            FixtureTurn::Assistant("I recommend enabling clippy pedantic."),
        ],
    );

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_summaries(&server, 1);

    let store = server.store();
    let summary = store
        .session_summary(Harness::Claude, "preference-1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.record_ids.len(), 2);
    let mut statuses = Vec::new();
    for id in &summary.record_ids {
        let get = home.ck(&server, &["get", id, "--json"], None);
        assert_eq!(get.status.code(), Some(0));
        statuses.push(json_of(&get)["status"].as_str().unwrap().to_string());
    }
    statuses.sort();
    assert_eq!(statuses, vec!["confirmed", "unverified"]);
}

fn seed_record(
    store: &mut Store,
    title: &str,
    body: &str,
    status: Status,
    added_at: &str,
) -> ck::store::StoredRecord {
    let content = RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: "github.com/acme/widgets".to_string(),
        valid_from: None,
        valid_until: None,
    };
    let state = RecordState {
        content,
        status,
        sources: vec![Source::Owner {
            note: None,
            added_at: at(added_at),
        }],
        links: Vec::new(),
    };

    store
        .create_record(
            state,
            &ck::model::Change {
                action: ck::model::Action::Add,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        )
        .unwrap()
}

#[test]
fn seeded_store_merge_cases() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let mut store = server.store();
    let alpha = seed_record(
        &mut store,
        "Alpha",
        "alpha old value",
        Status::Confirmed,
        T0,
    );
    let beta = seed_record(&mut store, "Beta", "beta old value", Status::Confirmed, T0);
    let gamma = seed_record(
        &mut store,
        "Gamma",
        "gamma confirmed value",
        Status::Confirmed,
        T0,
    );
    let delta = seed_record(
        &mut store,
        "Delta",
        "delta old value",
        Status::Confirmed,
        T2,
    );
    let fixture = claude_session(
        home.home(),
        &cwd,
        "merge-1",
        at(T1),
        &[
            FixtureTurn::User("alpha mention"),
            FixtureTurn::User("beta mention"),
            FixtureTurn::User("gamma mention"),
            FixtureTurn::User("delta mention"),
        ],
    );
    let _ = fixture;

    fake.on_with(ck::extract::prompt::EXTRACT_MARKER, |_| {
        extract_json(
            "Merge cases.",
            json!([
                finding_json(
                    "fact",
                    "Alpha",
                    "alpha old value",
                    json!([quote_json(0, "alpha mention", true)])
                ),
                finding_json(
                    "fact",
                    "Beta",
                    "beta new value",
                    json!([quote_json(1, "beta mention", true)])
                ),
                finding_json(
                    "fact",
                    "Gamma",
                    "gamma other value",
                    json!([quote_json(2, "gamma mention", false)])
                ),
                finding_json(
                    "fact",
                    "Delta",
                    "delta newer value",
                    json!([quote_json(3, "delta mention", true)])
                ),
            ]),
        )
    });
    fake.on_with(ck::extract::prompt::JUDGE_MARKER, |user: &Value| {
        let mut decisions = Vec::new();
        for item in user["findings"].as_array().cloned().unwrap_or_default() {
            let finding = item["finding"].as_i64().unwrap();
            let title = match finding {
                1 => "Beta",
                2 => "Gamma",
                3 => "Delta",
                _ => continue,
            };
            let handle = item["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|candidate| candidate["title"] == title)
                .unwrap_or_else(|| panic!("no candidate titled {title}: {item}"))["record"]
                .as_str()
                .unwrap()
                .to_string();
            decisions.push(json!({"finding": finding, "relation": "changed", "record": handle}));
        }
        judge_json(json!(decisions))
    });

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(
        collect.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&collect.stderr)
    );
    wait_summaries(&server, 1);

    let store = server.store();
    // Evidence: the record keeps its identity and gains a source.
    let alpha_get = home.ck(&server, &["get", &alpha.id, "--json"], None);
    let alpha_view = json_of(&alpha_get);
    assert_eq!(alpha_view["status"], "confirmed");
    assert!(alpha_view["sources"].as_array().unwrap().len() >= 2);
    // Supersede: the old record has a closed window and the new one links back.
    let beta_get = home.ck(&server, &["get", &beta.id, "--json"], None);
    let beta_view = json_of(&beta_get);
    assert_eq!(beta_view["status"], "outdated");
    assert!(beta_view["valid_until"].is_string(), "{beta_view}");
    let related = home.ck(&server, &["related", &beta.id, "--json"], None);
    let related = json_of(&related);
    assert!(
        related["related"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["type"] == "supersedes" && item["direction"] == "in" })
    );
    // Unverified against confirmed: a conflict showing both sides.
    let gamma_get = home.ck(&server, &["get", &gamma.id, "--json"], None);
    let gamma_view = json_of(&gamma_get);
    assert_eq!(gamma_view["status"], "conflict");
    assert_eq!(gamma_view["conflict_with"].as_array().unwrap().len(), 1);
    // An older finding never supersedes.
    let delta_view = json_of(&home.ck(&server, &["get", &delta.id, "--json"], None));
    assert_eq!(delta_view["status"], "conflict");
    assert_ne!(delta_view["status"], "outdated");
    assert_eq!(store.counts().unwrap().total, 7);
}

#[test]
fn appended_turns_update_one_summary_without_duplicate_findings() {
    let fake = FakeProvider::start();
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let repo = home.repo("widgets", "git@github.com:acme/widgets.git");
    let cwd = repo.to_str().unwrap().to_string();
    let session = claude_session(
        home.home(),
        &cwd,
        "append-1",
        at(T1),
        &[
            FixtureTurn::User("the ck server listens on port 7878"),
            FixtureTurn::Assistant("noted"),
        ],
    );
    fake.on_with(ck::extract::prompt::EXTRACT_MARKER, |user: &Value| {
        let second = user["previous_summary"].is_string();
        let repeated = finding_json(
            "decision",
            "Server port",
            "the ck server listens on port 7878",
            json!([quote_json(
                if second { 2 } else { 0 },
                "the ck server listens on port 7878",
                true
            )]),
        );
        if second {
            let fresh = finding_json(
                "fact",
                "Batch",
                "batch nightly",
                json!([quote_json(3, "the batch is nightly", false)]),
            );
            extract_json("v2", json!([repeated, fresh]))
        } else {
            extract_json("v1", json!([repeated]))
        }
    });
    fake.on_judge_all_new();

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_summaries(&server, 1);
    let first = server
        .store()
        .session_summary(Harness::Claude, "append-1")
        .unwrap()
        .unwrap();
    assert_eq!(first.summary, "v1");
    assert_eq!(server.store().counts().unwrap().total, 1);

    let append_from = at(T2);
    append_claude(
        &session,
        &cwd,
        "append-1",
        append_from,
        &[
            FixtureTurn::User("the ck server listens on port 7878"),
            FixtureTurn::User("the batch is nightly"),
        ],
    );
    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_until(40, "the updated summary", || {
        let store = server.store();

        store
            .session_summary(Harness::Claude, "append-1")
            .ok()
            .flatten()
            .is_some_and(|summary| summary.summary == "v2")
    });

    let store = server.store();
    assert_eq!(count(&server, "session_summaries"), 1);
    assert_eq!(store.counts().unwrap().total, 2);
    let summary = store
        .session_summary(Harness::Claude, "append-1")
        .unwrap()
        .unwrap();
    let record = store.get_record(&first.record_ids[0]).unwrap().unwrap();
    assert_eq!(summary.record_ids.len(), 2);
    let quotes: Vec<Quote> = record
        .state
        .sources
        .iter()
        .filter_map(|source| match source {
            Source::Session { quotes, .. } => Some(quotes.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(quotes.len(), 2, "{quotes:?}");
}

#[test]
fn retention_deletes_old_turns_and_keeps_quotes() {
    let mut server = TestServer::start_with_config("[jobs]\nsettle_minutes = 0\npoll_secs = 1\n");
    seed_session(
        &mut server.store(),
        Harness::Claude,
        "retention-1",
        Some("github.com/acme/widgets"),
        &[
            (Author::User, Some(at(T1)), "turn zero"),
            (Author::User, Some(at(T1)), "turn one"),
            (Author::User, Some(at(T1)), "turn two"),
            (Author::User, Some(at(T1)), "turn three"),
        ],
    );
    let now = ck::model::now();
    let old = (now - jiff::SignedDuration::from_secs(31 * 24 * 3600)).to_string();
    let recent = (now - jiff::SignedDuration::from_secs(24 * 3600)).to_string();
    let raw = rusqlite::Connection::open(server.db_path()).unwrap();
    let session_seq: i64 = raw
        .query_row(
            "SELECT seq FROM sessions WHERE harness = 'claude' AND native_id = 'retention-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for (from_turn, to_turn, finished_at) in [(0, 2, &old), (2, 4, &recent)] {
        raw.execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at,
                               step, progress, attempts, failures, stats, created_at,
                               updated_at, finished_at)
             VALUES ('extraction', 'done', ?1, ?2, ?3, ?4, 'extract', '{}', 1, 0, '{}',
                     ?4, ?5, ?5)",
            rusqlite::params![session_seq, from_turn, to_turn, T0, finished_at],
        )
        .unwrap();
    }
    raw.execute("UPDATE sessions SET extracted_turns = 4", [])
        .unwrap();
    drop(raw);
    let mut store = server.store();
    let content = RecordContent {
        kind: "fact".to_string(),
        title: "Old fact".to_string(),
        body: "turn zero said this".to_string(),
        aliases: Vec::new(),
        scope: "github.com/acme/widgets".to_string(),
        valid_from: None,
        valid_until: None,
    };
    let state = RecordState {
        content,
        status: Status::Confirmed,
        sources: vec![Source::Session {
            harness: "claude".to_string(),
            session: "retention-1".to_string(),
            quotes: vec![Quote {
                author: Author::User,
                at: Some(at(T1)),
                text: "turn zero".to_string(),
            }],
            added_at: at(T1),
        }],
        links: Vec::new(),
    };
    let record = store
        .create_record(
            state,
            &ck::model::Change {
                action: ck::model::Action::Extract,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();

    wait_until(20, "the old turns to be purged", || {
        let store = server.store();
        let turns = store
            .session_turns(Harness::Claude, "retention-1", 0)
            .unwrap();

        turns.is_some_and(|turns| turns.len() == 2 && turns[0].seq == 2)
    });

    let kept = server.store().get_record(&record.id).unwrap().unwrap();
    match &kept.state.sources[..] {
        [Source::Session { quotes, .. }] => {
            assert_eq!(
                quotes,
                &vec![Quote {
                    author: Author::User,
                    at: Some(at(T1)),
                    text: "turn zero".to_string(),
                }]
            );
        }
        other => panic!("unexpected sources {other:?}"),
    }
    let get = home_get(&server, &record.id);
    assert!(
        get.contains(&format!("[user {}] turn zero", at(T1))),
        "{get}"
    );
}

fn home_get(server: &TestServer, id: &str) -> String {
    let home = CollectHome::new();
    let output = home.ck(server, &["get", id], None);
    assert_eq!(output.status.code(), Some(0));

    String::from_utf8_lossy(&output.stdout).to_string()
}

fn three_scope_answer() -> String {
    extract_json(
        "Deploys.",
        json!([
            finding_json(
                "decision",
                "Widgets deploys run on Mondays",
                "Widgets deploys run on Mondays.",
                json!([quote_json(0, "widgets deploys run on mondays", true)])
            ),
            finding_json(
                "decision",
                "Billing deploys run on Tuesdays",
                "Billing deploys run on Tuesdays.",
                json!([quote_json(0, "billing deploys run on tuesdays", true)])
            ),
            finding_json(
                "preference",
                "Deploys use the shared tool",
                "Everyone deploys with the shared tool.",
                json!([quote_json(0, "everyone deploys with the shared tool", true)])
            ),
        ]),
    )
}

fn two_repo_session(home: &CollectHome) -> (std::path::PathBuf, std::path::PathBuf) {
    let code = home.work_dir("code");
    let a = home.repo("code/a", "git@github.com:acme/a.git");
    let b = home.repo("code/b", "git@github.com:acme/b.git");
    claude_session(
        home.home(),
        code.to_str().unwrap(),
        "multi-1",
        at(T1),
        &[
            FixtureTurn::User(
                "One: alpha deploys happen on Mondays. Two: beta deploys happen on Tuesdays. Three: we use trunk-based development.",
            ),
            FixtureTurn::ToolCall(
                "Read",
                json!({"file_path": a.join("README.md").display().to_string()}),
            ),
            FixtureTurn::ToolCall("Bash", json!({"command": "cd b && make"})),
        ],
    );

    (a, b)
}

fn reply_with_three_repos() -> String {
    let mut findings = vec![
        finding_json(
            "fact",
            "Alpha deploys on Mondays",
            "Alpha deploys happen on Mondays.",
            json!([quote_json(0, "alpha deploys happen on Mondays", true)]),
        ),
        finding_json(
            "fact",
            "Beta deploys on Tuesdays",
            "Beta deploys happen on Tuesdays.",
            json!([quote_json(0, "beta deploys happen on Tuesdays", true)]),
        ),
        finding_json(
            "fact",
            "Trunk-based deploys",
            "The team uses trunk-based development.",
            json!([quote_json(0, "we use trunk-based development", true)]),
        ),
    ];
    findings[0]["repo"] = json!("github.com/acme/a");
    findings[1]["repo"] = json!("github.com/acme/b");
    findings[2]["repo"] = json!("global");

    extract_json("Three facts.", json!(findings))
}

fn scoped_ids(server: &TestServer) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(server.db_path()).unwrap();
    let mut statement = conn
        .prepare("SELECT id, scope FROM records ORDER BY seq")
        .unwrap();

    statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn multi_repo_session_files_records_under_their_repos() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on_with(ck::extract::prompt::EXTRACT_MARKER, |_| {
        reply_with_three_repos()
    });
    let server = TestServer::start_with_config(&deepseek_config(&fake, ""));
    let home = CollectHome::new();
    let (a, _b) = two_repo_session(&home);

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    wait_summaries(&server, 1);

    let ids = scoped_ids(&server);
    assert_eq!(ids.len(), 3, "{ids:?}");
    let a_id = ids
        .iter()
        .find(|(_, scope)| scope == "github.com/acme/a")
        .map(|(id, _)| id.clone())
        .unwrap();
    let b_id = ids
        .iter()
        .find(|(_, scope)| scope == "github.com/acme/b")
        .map(|(id, _)| id.clone())
        .unwrap();
    let global_id = ids
        .iter()
        .find(|(_, scope)| scope == "global")
        .map(|(id, _)| id.clone())
        .unwrap();

    let offered: Vec<Vec<String>> = fake
        .requests()
        .into_iter()
        .filter(|request| {
            request.body["messages"][0]["content"]
                .as_str()
                .unwrap_or("")
                .contains(ck::extract::prompt::EXTRACT_MARKER)
        })
        .map(|request| {
            let user: Value =
                serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap())
                    .unwrap();
            user["session"]["repos"]
                .as_array()
                .unwrap()
                .iter()
                .map(|repo| repo.as_str().unwrap().to_string())
                .collect()
        })
        .collect();
    assert_eq!(
        offered.first().unwrap(),
        &vec![
            "github.com/acme/a".to_string(),
            "github.com/acme/b".to_string()
        ]
    );

    let found = ck_in(&home, &server, &a, &["search", "deploys"]);
    assert_eq!(found.status.code(), Some(0));
    let text = String::from_utf8_lossy(&found.stdout);
    assert!(text.contains(&a_id), "{text}");
    assert!(text.contains(&global_id), "{text}");
    assert!(!text.contains(&b_id), "{text}");
}

fn assert_backfilled(server: &TestServer) {
    let ids = scoped_ids(server);
    let mut scopes: Vec<&str> = ids.iter().map(|(_, scope)| scope.as_str()).collect();
    scopes.sort();
    assert_eq!(
        scopes,
        vec!["github.com/acme/a", "github.com/acme/b", "global"]
    );
}

#[test]
fn backfilled_repos_reach_a_job_queued_before_the_backfill() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on_with(ck::extract::prompt::EXTRACT_MARKER, |_| {
        reply_with_three_repos()
    });
    let mut server = TestServer::start_with_config("[jobs]\nsettle_minutes = 0\npoll_secs = 1\n");
    let home = CollectHome::new();
    two_repo_session(&home);

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    forget_touched(&home, &server);
    wait_until(40, "a queued extraction job", || {
        count(&server, "jobs") >= 1
    });
    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));

    std::fs::write(
        server.root().join("config/ck/server.toml"),
        deepseek_config(&fake, ""),
    )
    .unwrap();
    server.restart();
    wait_summaries(&server, 1);

    assert_backfilled(&server);
}

#[test]
fn backfilled_repos_reach_the_first_extraction() {
    let fake = FakeProvider::start();
    fake.on_judge_all_new();
    fake.on_with(ck::extract::prompt::EXTRACT_MARKER, |_| {
        reply_with_three_repos()
    });
    let mut server = TestServer::start_with_config("[jobs]\nsettle_minutes = 600\npoll_secs = 1\n");
    let home = CollectHome::new();
    two_repo_session(&home);

    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    forget_touched(&home, &server);
    let collect = home.ck(&server, &["collect", "--history"], None);
    assert_eq!(collect.status.code(), Some(0));
    assert_eq!(count(&server, "jobs"), 0);

    std::fs::write(
        server.root().join("config/ck/server.toml"),
        deepseek_config(&fake, ""),
    )
    .unwrap();
    server.restart();
    wait_summaries(&server, 1);

    assert_backfilled(&server);
}
