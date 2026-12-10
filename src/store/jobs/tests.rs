use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::*;
use crate::api::{ClaimedStep, JobState, ProviderOffer, StepOutcome};
use crate::config::{JobSettings, ToolResults};
use crate::embedding::Semantic;
use crate::extract::prompt::{
    EXTRACT_OMIT_RULES, EXTRACT_SYSTEM, EXTRACT_TRIM_RULES, JUDGE_SYSTEM,
};
use crate::model::{Author, Harness, RecordContent, RecordState, Source, Turn};
use crate::store::Store;
use crate::store::schema;
use crate::store::sessions::SessionMeta;

const T0: &str = "2026-11-01T00:00:00Z";
const T1: &str = "2026-12-01T00:00:00Z";
const T2: &str = "2026-12-02T00:00:00Z";
const T3: &str = "2026-12-03T00:00:00Z";
const T4: &str = "2026-12-04T00:00:00Z";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn user(text: &'static str) -> (Author, Option<&'static str>, &'static str) {
    (Author::User, Some(T1), text)
}

fn assistant(text: &'static str) -> (Author, Option<&'static str>, &'static str) {
    (Author::Assistant, Some(T1), text)
}

fn settings() -> JobSettings {
    JobSettings {
        settle_minutes: 0,
        poll_secs: 1,
        step_timeout_secs: 60,
        routes: BTreeMap::new(),
        workers: 4,
        tool_results: ToolResults::Whole,
        subagents: false,
    }
}

fn offers(items: &[(&str, usize)]) -> Vec<ProviderOffer> {
    items
        .iter()
        .map(|(name, max)| ProviderOffer {
            name: name.to_string(),
            max_input_chars: *max,
        })
        .collect()
}

fn seed_session_at(
    store: &mut Store,
    harness: Harness,
    id: &str,
    repo: Option<&str>,
    turns: &[(Author, Option<&str>, &str)],
    uploaded_at: Timestamp,
) {
    let started_at = turns
        .first()
        .and_then(|turn| turn.1)
        .map(at)
        .unwrap_or(uploaded_at);
    let meta = SessionMeta {
        harness,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: repo.map(str::to_string),
        started_at,
    };
    let turns: Vec<Turn> = turns
        .iter()
        .map(|(author, time, text)| Turn {
            author: *author,
            at: time.map(at),
            text: text.to_string(),
        })
        .collect();
    store
        .append_turns("laptop", &meta, 0, &turns, uploaded_at)
        .unwrap();
}

fn seed_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    repo: Option<&str>,
    turns: &[(Author, Option<&str>, &str)],
) {
    seed_session_at(store, harness, id, repo, turns, at(T0));
}

fn append_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    first_turn: i64,
    turns: &[(Author, Option<&str>, &str)],
) {
    let started_at = at(T0);
    let meta = SessionMeta {
        harness,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: None,
        started_at,
    };
    let turns: Vec<Turn> = turns
        .iter()
        .map(|(author, time, text)| Turn {
            author: *author,
            at: time.map(at),
            text: text.to_string(),
        })
        .collect();
    store
        .append_turns("laptop", &meta, first_turn, &turns, at(T1))
        .unwrap();
}

fn quote_json(turn: i64, text: &str, states_fact: bool) -> Value {
    json!({"turn": turn, "text": text, "states_fact": states_fact})
}

fn finding_json(kind: &str, title: &str, body: &str, quotes: Value) -> Value {
    json!({
        "kind": kind,
        "title": title,
        "body": body,
        "aliases": [],
        "valid_from": null,
        "valid_until": null,
        "links": [],
        "quotes": quotes,
    })
}

fn extract_json(summary: &str, findings: Value) -> String {
    json!({"summary": summary, "findings": findings}).to_string()
}

fn decision_json(finding: usize, relation: &str, record: Option<&str>) -> Value {
    json!({"finding": finding, "relation": relation, "record": record})
}

fn judge_json(decisions: Value) -> String {
    json!({"decisions": decisions}).to_string()
}

fn claim_at(
    store: &mut Store,
    settings: &JobSettings,
    offers: &[ProviderOffer],
    now: Timestamp,
) -> Option<ClaimedStep> {
    store.claim_step("worker-1", offers, settings, now).unwrap()
}

fn submit_at(
    store: &mut Store,
    step: &ClaimedStep,
    output: &str,
    settings: &JobSettings,
    now: Timestamp,
) -> StepOutcome {
    store
        .submit_step(step.job, &step.lease, output, settings, now)
        .unwrap()
}

fn pending_jobs(store: &Store) -> Vec<JobRow> {
    let mut statement = store
        .conn
        .prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs WHERE state = 'pending' ORDER BY id"
        ))
        .unwrap();
    let rows = statement
        .query_map([], job_row)
        .unwrap()
        .collect::<Result<_, _>>();

    rows.unwrap()
}

fn all_jobs(store: &Store) -> Vec<JobRow> {
    let mut statement = store
        .conn
        .prepare(&format!("SELECT {JOB_COLUMNS} FROM jobs ORDER BY id"))
        .unwrap();
    let rows = statement
        .query_map([], job_row)
        .unwrap()
        .collect::<Result<_, _>>();

    rows.unwrap()
}

fn job_row_of(store: &Store, id: i64) -> JobRow {
    load_job(&store.conn, id).unwrap().unwrap()
}

fn progress_at(store: &Store, id: i64) -> Progress {
    progress_of(&job_row_of(store, id)).unwrap()
}

fn edit_progress(store: &Store, job: i64, edit: impl FnOnce(&mut Progress)) {
    let mut progress = progress_at(store, job);
    edit(&mut progress);
    write_progress(&store.conn, job, &progress).unwrap();
}

fn job_stats(store: &Store, job: i64) -> Value {
    let text: String = store
        .conn
        .query_row("SELECT stats FROM jobs WHERE id = ?1", [job], |row| {
            row.get(0)
        })
        .unwrap();

    serde_json::from_str(&text).unwrap()
}

fn extracted_turns(store: &Store, id: &str) -> i64 {
    store
        .conn
        .query_row(
            "SELECT extracted_turns FROM sessions WHERE native_id = ?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
}

fn seed_record(
    store: &mut Store,
    title: &str,
    body: &str,
    scope: &str,
    status: Status,
    added_at: &str,
) -> StoredRecord {
    let content = RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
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
            &Change {
                action: Action::Add,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        )
        .unwrap()
}

fn user_version(store: &Store) -> i64 {
    store
        .conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn count_rows(store: &Store, table: &str) -> i64 {
    store
        .conn
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn version_2_database_upgrades_to_3() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ck.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(schema::MIGRATIONS[0]).unwrap();
        conn.execute_batch(schema::MIGRATIONS[1]).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute(
            "INSERT INTO sessions
             (seq, harness, native_id, parent_native_id, device, cwd, repo, started_at,
              turn_count, created_at, updated_at)
             VALUES (1, 'claude', 's1', NULL, 'laptop', '/work', NULL,
                     '2026-12-01T10:00:00Z', 1, '2026-12-01T10:00:00Z',
                     '2026-12-01T10:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_turns (session_seq, seq, author, at, text, uploaded_at)
             VALUES (1, 0, 'user', '2026-12-01T10:00:01Z', 'hi',
                     '2026-12-01T10:00:02Z')",
            [],
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();

    assert_eq!(user_version(&store), schema::MIGRATIONS.len() as i64);
    assert_eq!(store.list_sessions(true, 10).unwrap().len(), 1);
    assert_eq!(count_rows(&store, "jobs"), 0);
    assert_eq!(count_rows(&store, "session_summaries"), 0);
}

#[test]
fn settled_session_gets_one_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("one"), assistant("two"), user("three")],
    );

    let report = store.job_tick(&settings(), at(T2)).unwrap();

    assert_eq!(report.enqueued, 1);
    let jobs = pending_jobs(&store);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].from_turn, Some(0));
    assert_eq!(jobs[0].to_turn, Some(3));
    assert_eq!(store.job_tick(&settings(), at(T2)).unwrap().enqueued, 0);
}

#[test]
fn unsettled_session_waits() {
    let mut store = Store::open_in_memory().unwrap();
    let uploaded = at("2026-12-01T10:00:00Z");
    seed_session_at(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("one")],
        uploaded,
    );
    let settings = JobSettings {
        settle_minutes: 30,
        ..settings()
    };

    assert_eq!(store.job_tick(&settings, uploaded).unwrap().enqueued, 0);
    let later = uploaded + SignedDuration::from_secs(30 * 60);
    assert_eq!(store.job_tick(&settings, later).unwrap().enqueued, 1);
}

#[test]
fn one_turn_session_gets_a_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);

    store.job_tick(&settings(), at(T2)).unwrap();

    let jobs = pending_jobs(&store);
    assert_eq!(jobs.len(), 1);
    assert_eq!((jobs[0].from_turn, jobs[0].to_turn), (Some(0), Some(1)));
}

#[test]
fn appended_turns_wait_for_the_open_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("one"), user("two"), user("three")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    append_session(
        &mut store,
        Harness::Claude,
        "s1",
        3,
        &[user("four"), user("five")],
    );

    store.job_tick(&settings, at(T2)).unwrap();
    assert_eq!(all_jobs(&store).len(), 1);

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json("summary one", json!([]));
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));
    assert_eq!(outcome.state, JobState::Done);

    store.job_tick(&settings, at(T3)).unwrap();
    let jobs = all_jobs(&store);
    assert_eq!(jobs.len(), 2);
    assert_eq!((jobs[1].from_turn, jobs[1].to_turn), (Some(3), Some(5)));
}

#[test]
fn jobs_are_claimed_in_turn_time_order() {
    let mut store = Store::open_in_memory().unwrap();
    let early = at("2026-11-01T00:00:00Z");
    let late = at("2026-12-01T00:00:00Z");
    seed_session_at(
        &mut store,
        Harness::Claude,
        "early",
        None,
        &[(Author::User, Some(early.to_string().leak() as &str), "one")],
        at(T0),
    );
    seed_session_at(
        &mut store,
        Harness::Claude,
        "late",
        None,
        &[(Author::User, Some(late.to_string().leak() as &str), "two")],
        at(T0),
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let row = job_row_of(&store, step.job);
    assert_eq!(row.session_seq, Some(1));
}

#[test]
fn claim_returns_the_extract_prompt_and_leases_the_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    assert_eq!(step.step, "extract");
    assert_eq!(step.provider, "fake");
    assert_eq!(step.timeout_secs, 60);
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(prompt["task"], "extract");
    let row = job_row_of(&store, step.job);
    assert_eq!(row.state, JobState::Running);
    assert_eq!(row.attempts, 1);
    assert_eq!(row.lease.as_deref(), Some(step.lease.as_str()));
}

#[test]
fn nothing_to_claim_returns_none() {
    let mut store = Store::open_in_memory().unwrap();

    assert!(
        claim_at(
            &mut store,
            &settings(),
            &offers(&[("fake", 150_000)]),
            at(T2)
        )
        .is_none()
    );
    assert!(claim_at(&mut store, &settings(), &[], at(T2)).is_none());
}

#[test]
fn routed_type_is_claimed_only_by_its_provider() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let mut settings = settings();
    settings
        .routes
        .insert("extraction".to_string(), "claude".to_string());
    store.job_tick(&settings, at(T2)).unwrap();

    assert!(
        claim_at(
            &mut store,
            &settings,
            &offers(&[("deepseek", 150_000)]),
            at(T2)
        )
        .is_none()
    );
    let step = claim_at(
        &mut store,
        &settings,
        &offers(&[("claude", 150_000)]),
        at(T2),
    )
    .unwrap();
    assert_eq!(step.provider, "claude");
}

#[test]
fn unrouted_type_uses_the_first_offer_by_name() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(
        &mut store,
        &settings,
        &offers(&[("zeta", 100_000), ("alpha", 100_000)]),
        at(T2),
    )
    .unwrap();

    assert_eq!(step.provider, "alpha");
}

#[test]
fn one_part_job_without_candidates_applies_at_once() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/widgets"),
        &[
            user("ck server listens on port 7878"),
            assistant("ok"),
            user("billing runs nightly"),
        ],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "Summary one",
        json!([
            finding_json(
                "decision",
                "Server port",
                "ck server port is 7878",
                json!([quote_json(0, "ck server listens on port 7878", true)])
            ),
            finding_json(
                "fact",
                "Billing",
                "billing runs nightly",
                json!([quote_json(2, "billing runs nightly", true)])
            ),
        ]),
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 2);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.summary, "Summary one");
    assert_eq!(extracted_turns(&store, "s1"), 3);
    assert!(store.list_sessions(true, 10).unwrap().is_empty());
    for id in &summary.record_ids {
        let record = store.get_record(id).unwrap().unwrap();
        assert!(record.state.sources.iter().any(|source| matches!(
            source,
            Source::Session { harness, session, .. } if harness == "claude" && session == "s1"
        )));
    }
}

#[test]
fn zero_findings_still_writes_the_summary() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("Nothing durable here.", json!([])),
        &settings,
        at(T2),
    );

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 0);
    assert_eq!(
        store
            .session_summary(Harness::Claude, "s1")
            .unwrap()
            .unwrap()
            .summary,
        "Nothing durable here."
    );
}

#[test]
fn fabricated_quote_is_counted_and_the_rest_applied() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("We decided: the ck server listens on port 7878.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([
            finding_json(
                "decision",
                "Server port",
                "The ck server listens on port 7878.",
                json!([quote_json(0, "the ck server listens on port 7878", true)])
            ),
            finding_json(
                "fact",
                "Fabricated",
                "Something else.",
                json!([quote_json(0, "the server listens on port 9999", true)])
            ),
        ]),
    );

    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 1);
    assert_eq!(
        store
            .jobs_status(&settings, at(T2))
            .unwrap()
            .findings
            .rejected,
        1
    );
}

#[test]
fn candidates_send_the_job_to_a_judge_step() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        "The ck server listens on port 7878.",
        scope,
        Status::Confirmed,
        T0,
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("We decided the ck server listens on port 8000.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "ck server port",
            "The ck server listens on port 8000.",
            json!([quote_json(0, "the ck server listens on port 8000", true)])
        )]),
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "judge");

    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(judge.step, "judge");
    let prompt: Value = serde_json::from_str(&judge.prompt).unwrap();
    assert_eq!(prompt["task"], "judge");
    assert_eq!(prompt["findings"][0]["candidates"][0]["record"], "R1");
    assert_eq!(
        prompt["findings"][0]["candidates"][0]["title"],
        "ck server port"
    );

    let answer = judge_json(json!([decision_json(0, "changed", Some("R1"))]));
    let outcome = submit_at(&mut store, &judge, &answer, &settings, at(T2));
    assert_eq!(outcome.state, JobState::Done);
    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
    assert_eq!(old.state.content.valid_until, Some(at(T1)));
}

#[test]
fn judge_route_sends_only_the_judge_step_to_its_provider() {
    let scope = "github.com/acme/widgets";
    for judge_route in [Some("judge"), None] {
        let mut store = Store::open_in_memory().unwrap();
        seed_record(
            &mut store,
            "ck server port",
            "The ck server listens on port 7878.",
            scope,
            Status::Confirmed,
            T0,
        );
        seed_session(
            &mut store,
            Harness::Claude,
            "s1",
            Some(scope),
            &[user("We decided the ck server listens on port 8000.")],
        );
        let mut settings = settings();
        settings
            .routes
            .insert("extraction".to_string(), "fake".to_string());
        if let Some(route) = judge_route {
            settings
                .routes
                .insert(crate::config::JUDGE_ROUTE.to_string(), route.to_string());
        }
        let both = offers(&[("fake", 150_000), ("judge", 150_000)]);
        store.job_tick(&settings, at(T2)).unwrap();
        let step = claim_at(&mut store, &settings, &both, at(T2)).unwrap();
        assert_eq!(
            (step.step.as_str(), step.provider.as_str()),
            ("extract", "fake")
        );
        let output = extract_json(
            "s",
            json!([finding_json(
                "fact",
                "ck server port",
                "The ck server listens on port 8000.",
                json!([quote_json(0, "the ck server listens on port 8000", true)])
            )]),
        );
        let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));
        assert_eq!(outcome.step, "judge");

        // The extraction provider's worker is not offered a routed judge step.
        let extraction_only = offers(&[("fake", 150_000)]);
        let judge_only = offers(&[("judge", 150_000)]);
        let (blocked, allowed, provider) = match judge_route {
            Some(_) => (&extraction_only, &judge_only, "judge"),
            None => (&judge_only, &extraction_only, "fake"),
        };
        assert!(claim_at(&mut store, &settings, blocked, at(T2)).is_none());
        let judge = claim_at(&mut store, &settings, allowed, at(T2)).unwrap();
        assert_eq!(
            (judge.step.as_str(), judge.provider.as_str()),
            ("judge", provider)
        );
    }
}

#[test]
fn exact_title_and_body_match_skips_the_judge() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "Server port",
        "The ck server listens on port 7878.",
        scope,
        Status::Unverified,
        T0,
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("We decided the ck server listens on port 7878.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Server port",
            "The ck server listens on port 7878.",
            json!([quote_json(0, "the ck server listens on port 7878", true)])
        )]),
    );

    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 1);
    let updated = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(updated.state.status, Status::Confirmed);
    assert!(updated.state.sources.len() >= 2);
}

#[test]
fn same_wording_with_another_validity_window_goes_to_the_judge() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "Server port",
        "The ck server listens on port 7878.",
        scope,
        Status::Unverified,
        T0,
    );
    let mut windowed = record.state.clone();
    windowed.content.valid_until = Some(at("2026-11-30T00:00:00Z"));
    store
        .write_version(
            &record.id,
            1,
            windowed,
            &Change {
                action: Action::Edit,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("We decided the ck server listens on port 7878.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let mut item = finding_json(
        "fact",
        "Server port",
        "The ck server listens on port 7878.",
        json!([quote_json(0, "the ck server listens on port 7878", true)]),
    );
    item["valid_until"] = json!("2026-12-31");
    let output = extract_json("s", json!([item]));

    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Pending);
    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&judge.prompt).unwrap();
    assert!(prompt["findings"][0]["valid_until"].is_string());
    assert!(prompt["findings"][0]["candidates"][0]["valid_until"].is_string());
}

#[test]
fn oversized_output_fails_the_step() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = "a".repeat(MAX_STEP_OUTPUT + 1);

    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, step.job);
    assert_eq!(
        row.last_error.as_deref(),
        Some("model output is larger than 1 MiB")
    );
    assert!(row.retry_at.is_some());
    assert_eq!(store.counts().unwrap().total, 0);
}

#[test]
fn expired_lease_returns_the_job_to_pending() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let report = store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(121))
        .unwrap();

    assert_eq!(report.released, 1);
    let row = job_row_of(&store, step.job);
    assert_eq!(row.state, JobState::Pending);
    assert_eq!(row.lease, None);
}

#[test]
fn stale_lease_result_is_refused() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let first = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(121))
        .unwrap();
    let second = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_ne!(first.lease, second.lease);

    let stale = store.submit_step(
        first.job,
        &first.lease,
        &extract_json("s", json!([])),
        &settings,
        at(T2),
    );
    assert!(matches!(stale, Err(StoreError::LeaseLost(_))), "{stale:?}");
    assert_eq!(store.counts().unwrap().total, 0);

    let outcome = submit_at(
        &mut store,
        &second,
        &extract_json("s", json!([])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
}

#[test]
fn invalid_output_fails_the_job_and_writes_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            user("We decided the ck server listens on port 7878."),
            user("We decided the store is Postgres 17."),
        ],
    );
    let settings = JobSettings {
        step_timeout_secs: 60,
        ..settings()
    };
    store.job_tick(&settings, at(T2)).unwrap();
    // One turn per part, so part 1 succeeds and part 2 fails.
    let max = EXTRACT_SYSTEM.chars().count() + 300;
    let step = claim_at(&mut store, &settings, &offers(&[("fake", max)]), at(T2)).unwrap();
    let output = extract_json(
        "s1",
        json!([finding_json(
            "decision",
            "Server port",
            "The ck server listens on port 7878.",
            json!([quote_json(0, "the ck server listens on port 7878", true)])
        )]),
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));
    assert_eq!(outcome.state, JobState::Pending);

    let step = claim_at(&mut store, &settings, &offers(&[("fake", max)]), at(T2)).unwrap();
    let outcome = submit_at(&mut store, &step, "not json", &settings, at(T2));

    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, step.job);
    assert!(row.last_error.unwrap().starts_with("invalid model output"));
    assert_eq!(store.counts().unwrap().total, 0);
    assert_eq!(extracted_turns(&store, "s1"), 0);
    assert!(
        store
            .session_summary(Harness::Claude, "s1")
            .unwrap()
            .is_none()
    );
}

#[test]
fn provider_failure_backs_off_and_auto_retries() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let outcome = store
        .fail_step(
            step.job,
            &step.lease,
            "provider fake: HTTP 503",
            &settings,
            at(T2),
        )
        .unwrap();
    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 1);
    assert_eq!(row.retry_at.as_deref(), Some("2026-12-02T00:01:00Z"));

    store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(59))
        .unwrap();
    assert_eq!(job_row_of(&store, step.job).state, JobState::Failed);
    store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(60))
        .unwrap();
    assert_eq!(job_row_of(&store, step.job).state, JobState::Pending);

    // The fifth failure waits 256 minutes; the sixth leaves no retry.
    let mut now = at(T2);
    for _ in 0..4 {
        now += SignedDuration::from_secs(60 * 60 * 5);
        store.job_tick(&settings, now).unwrap();
        let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), now).unwrap();
        store
            .fail_step(step.job, &step.lease, "provider down", &settings, now)
            .unwrap();
    }
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 5);
    assert_eq!(
        row.retry_at.as_deref(),
        Some(
            (now + SignedDuration::from_secs(256 * 60))
                .to_string()
                .as_str()
        )
    );

    now += SignedDuration::from_secs(256 * 60);
    store.job_tick(&settings, now).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), now).unwrap();
    store
        .fail_step(step.job, &step.lease, "provider down", &settings, now)
        .unwrap();
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 6);
    assert_eq!(row.retry_at, None);
}

#[test]
fn retry_requeues_a_failed_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .fail_step(step.job, &step.lease, "provider down", &settings, at(T2))
        .unwrap();

    let view = store.retry_job(step.job, at(T2)).unwrap();

    assert_eq!(view.state, JobState::Pending);
    assert_eq!(view.failures, 0);
    assert_eq!(view.retry_at, None);
}

#[test]
fn retry_of_a_pending_job_is_invalid() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    store.job_tick(&settings(), at(T2)).unwrap();

    let error = store.retry_job(1, at(T2)).unwrap_err();

    assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
}

#[test]
fn retry_of_an_unknown_job_is_not_found() {
    let mut store = Store::open_in_memory().unwrap();

    let error = store.retry_job(99, at(T2)).unwrap_err();

    assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
}

#[test]
fn release_worker_leases_frees_only_that_worker() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "a", None, &[user("one")]);
    seed_session(&mut store, Harness::Claude, "b", None, &[user("two")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let first = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let freed = store.release_worker_leases("someone-else", at(T2)).unwrap();
    assert_eq!(freed, 0);
    let freed = store.release_worker_leases("worker-1", at(T2)).unwrap();
    assert_eq!(freed, 1);
    assert_eq!(job_row_of(&store, first.job).state, JobState::Pending);
}

#[test]
fn jobs_status_lists_pending_running_failed_and_waiting() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    seed_session(&mut store, Harness::Claude, "s2", None, &[user("two")]);
    seed_session(&mut store, Harness::Claude, "s3", None, &[user("three")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let running = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let pending_before = store.jobs_status(&settings, at(T2)).unwrap();
    assert_eq!(pending_before.counts.running, 1);
    assert_eq!(pending_before.counts.pending, 2);
    assert_eq!(pending_before.waiting_sessions, 0);
    assert_eq!(pending_before.running.len(), 1);

    // Append a turn to the running session's sibling so it waits for settlement.
    append_session(&mut store, Harness::Claude, "s2", 1, &[user("extra")]);
    store
        .fail_step(
            running.job,
            &running.lease,
            "provider down",
            &settings,
            at(T2),
        )
        .unwrap();

    let status = store.jobs_status(&settings, at(T2)).unwrap();
    assert_eq!(status.counts.failed, 1);
    assert_eq!(
        status.failed[0].last_error.as_deref(),
        Some("provider down")
    );
    assert_eq!(status.pending.len(), 2);
}

#[test]
fn long_session_runs_in_ordered_parts_with_one_summary() {
    let mut store = Store::open_in_memory().unwrap();
    let turns: Vec<(Author, Option<&str>, String)> = (0..6)
        .map(|index| {
            (
                Author::User,
                Some(T1),
                format!("turn{index} {}", "a".repeat(1_490)),
            )
        })
        .collect();
    let turns: Vec<(Author, Option<&str>, &str)> = turns
        .iter()
        .map(|(author, time, text)| (*author, *time, text.as_str()))
        .collect();
    seed_session(&mut store, Harness::Claude, "s1", None, &turns);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let max = EXTRACT_SYSTEM.chars().count() + 3_600;
    let offers = offers(&[("fake", max)]);
    let summaries = ["s1", "s2", "s3"];
    let titles = ["Alpha", "Beta", "Gamma"];
    let mut prompts = Vec::new();

    for part in 0..3 {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "extract");
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let turn_numbers: Vec<i64> = prompt["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|turn| turn["turn"].as_i64().unwrap())
            .collect();
        prompts.push(prompt.clone());
        let finding = finding_json(
            "fact",
            titles[part],
            &format!("word{part}"),
            json!([quote_json(
                turn_numbers[0],
                &format!("turn{}", turn_numbers[0]),
                false
            )]),
        );
        let outcome = submit_at(
            &mut store,
            &step,
            &extract_json(summaries[part], json!([finding])),
            &settings,
            at(T2),
        );
        if part < 2 {
            assert_eq!(outcome.state, JobState::Pending);
        }
    }

    let first: Vec<i64> = prompts[0]["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| turn["turn"].as_i64().unwrap())
        .collect();
    assert_eq!(first, vec![0, 1]);
    assert_eq!(prompts[1]["previous_summary"], "s1");
    assert_eq!(prompts[1]["already_extracted"][0], "Alpha");
    assert_eq!(prompts[2]["previous_summary"], "s2");
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.summary, "s3");
    assert_eq!(count_rows(&store, "session_summaries"), 1);
    assert_eq!(store.counts().unwrap().total, 3);
    assert_eq!(extracted_turns(&store, "s1"), 6);
}

#[test]
fn boundary_spanning_user_decision_is_confirmed() {
    let mut store = Store::open_in_memory().unwrap();
    let sentence = "We decided the ck server listens on port 7878.";
    let filler = "z".repeat(60_000);
    let session_prompt = crate::extract::prompt::PromptSession {
        harness: Harness::Claude,
        repo: None,
        repos: None,
        started_at: at(T1),
        tool_results: ToolResults::Whole,
    };
    let base = crate::extract::prompt::extract_prompt(&session_prompt, None, &[], &[], None);
    let budget =
        32_000 - EXTRACT_SYSTEM.chars().count() - crate::extract::prompt::json_chars(&base);
    let probe = PartTurn {
        turn: 0,
        author: Author::User,
        at: Some(at(T1)),
        text: filler.clone(),
        shown: None,
    };
    let first = plan_part(&[probe], 0, budget);
    let boundary = first.chars.unwrap().1;
    let start = boundary - 20;
    let text = format!(
        "{}{sentence}{}",
        "z".repeat(start),
        "z".repeat(60_000 - start - sentence.chars().count())
    );
    let text: &'static str = text.leak();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user(text)]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let offers = offers(&[("fake", 32_000)]);

    let mut found = false;
    loop {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "extract");
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let shows_sentence = prompt["turns"][0]["text"]
            .as_str()
            .unwrap()
            .contains(sentence);
        let finding = if shows_sentence {
            found = true;
            finding_json(
                "decision",
                "Server port",
                "The ck server listens on port 7878.",
                json!([quote_json(0, sentence, true)]),
            )
        } else {
            Value::Null
        };
        let findings = if shows_sentence {
            json!([finding])
        } else {
            json!([])
        };
        let outcome = submit_at(
            &mut store,
            &step,
            &extract_json("s", findings),
            &settings,
            at(T2),
        );
        if outcome.state == JobState::Done {
            break;
        }
    }

    assert!(found);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    let record = store.get_record(&summary.record_ids[0]).unwrap().unwrap();
    assert_eq!(record.state.status, Status::Confirmed);
    assert_eq!(
        record.state.sources[0].clone(),
        record.state.sources[0].clone()
    );
}

#[test]
fn oversized_turn_is_extracted_in_pieces() {
    let mut store = Store::open_in_memory().unwrap();
    let text = "\"".repeat(70_000);
    let text: &'static str = text.leak();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user(text)]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let offers = offers(&[("fake", 32_000)]);

    let mut claims = 0;
    loop {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "extract");
        let total = step.system.chars().count() + step.prompt.chars().count();
        assert!(total <= 32_000, "{total}");
        claims += 1;
        let part = progress_at(&store, step.job).part.unwrap();
        let (_, end) = part.chars.expect("a piece");
        let findings = if end == 70_000 {
            json!([finding_json(
                "fact",
                "Last quote",
                "The turn ends with quotes.",
                json!([quote_json(0, &"\"".repeat(40), false)])
            )])
        } else {
            json!([])
        };
        let outcome = submit_at(
            &mut store,
            &step,
            &extract_json("s", findings),
            &settings,
            at(T2),
        );
        if outcome.state == JobState::Done {
            break;
        }
    }

    assert!(claims >= 3);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    let record = store.get_record(&summary.record_ids[0]).unwrap().unwrap();
    let quotes = match &record.state.sources[0] {
        Source::Session { quotes, .. } => quotes.clone(),
        other => panic!("unexpected source {other:?}"),
    };
    assert_eq!(quotes[0].author, Author::User);
    assert_eq!(quotes[0].at, Some(at(T1)));
}

#[test]
fn judge_runs_in_batches_sized_to_the_provider() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let turns: Vec<(Author, Option<&str>, String)> = (0..12)
        .map(|index| (Author::User, Some(T1), format!("quote{index:02} words")))
        .collect();
    let turns: Vec<(Author, Option<&str>, &str)> = turns
        .iter()
        .map(|(author, time, text)| (*author, *time, text.as_str()))
        .collect();
    seed_session(&mut store, Harness::Claude, "s1", Some(scope), &turns);
    for index in 0..12 {
        seed_record(
            &mut store,
            &format!("Record{index:02}"),
            &format!("unique{index:02} {}", "-".repeat(190)),
            scope,
            Status::Unverified,
            T0,
        );
    }
    let finding_content = RecordContent {
        kind: "fact".to_string(),
        title: "Finding00".to_string(),
        body: format!("unique00 {}", ".".repeat(190)),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    };
    let candidate_content = RecordContent {
        kind: "fact".to_string(),
        title: "Record00".to_string(),
        body: format!("unique00 {}", "-".repeat(190)),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    };
    let item = JudgeItem {
        finding: 0,
        content: &finding_content,
        candidates: vec![(
            "R1".to_string(),
            &candidate_content,
            Some(Status::Unverified),
        )],
    };
    let cost = judge_item_cost(&item);
    let budget = cost * 5 + cost / 2;
    let max = JUDGE_SYSTEM.chars().count() + 40 + budget;

    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let offers = offers(&[("fake", max)]);
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let mut findings = Vec::new();
    for index in 0..12 {
        findings.push(finding_json(
            "fact",
            &format!("Finding{index:02}"),
            &format!("unique{index:02} {}", ".".repeat(190)),
            json!([quote_json(index, &format!("quote{index:02} words"), false)]),
        ));
    }
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("s", json!(findings)),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.step, "judge");

    let mut batches = Vec::new();
    loop {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "judge");
        let batch = progress_at(&store, step.job).batch;
        batches.push(batch.len());
        let decisions: Vec<Value> = batch
            .iter()
            .map(|listed| decision_json(listed.finding, "new", None))
            .collect();
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!(decisions)),
            &settings,
            at(T2),
        );
        if outcome.state == JobState::Done {
            break;
        }
    }

    assert_eq!(batches, vec![5, 5, 2]);
}

#[test]
fn oversized_matching_record_fails_visibly_not_new() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        &"x".repeat(100_000),
        scope,
        Status::Unverified,
        T0,
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("the ck server port is 8000")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "ck server port",
            "the ck server port is 8000",
            json!([quote_json(0, "the ck server port is 8000", false)])
        )]),
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));
    assert_eq!(outcome.step, "judge");

    let refused = claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2));
    assert!(refused.is_none());
    let row = job_row_of(&store, step.job);
    assert_eq!(row.state, JobState::Failed);
    assert!(row.last_error.unwrap().contains("needs"));
    assert_eq!(store.counts().unwrap().total, 1);

    store.retry_job(step.job, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 400_000)]), at(T2)).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "new", None)])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 2);
    assert!(store.get_record(&record.id).unwrap().is_some());
}

#[test]
fn appended_turns_update_the_summary_without_duplicates() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[
            user("the ck server listens on port 7878"),
            user("the cache is redis"),
            user("nothing special"),
        ],
    );
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let finding = finding_json(
        "decision",
        "Server port",
        "the ck server listens on port 7878",
        json!([quote_json(0, "the ck server listens on port 7878", true)]),
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("v1", json!([finding])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    let first_record = summary.record_ids[0].clone();

    append_session(
        &mut store,
        Harness::Claude,
        "s1",
        3,
        &[
            (Author::User, Some(T2), "the ck server listens on port 7878"),
            (Author::User, Some(T2), "the batch is nightly"),
        ],
    );
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(prompt["previous_summary"], "v1");
    assert_eq!(prompt["already_extracted"][0], "Server port");

    let repeated = finding_json(
        "decision",
        "Server port",
        "the ck server listens on port 7878",
        json!([quote_json(3, "the ck server listens on port 7878", true)]),
    );
    let fresh = finding_json(
        "fact",
        "Batch",
        "batch nightly",
        json!([quote_json(4, "the batch is nightly", false)]),
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("v2", json!([repeated, fresh])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);

    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.summary, "v2");
    assert_eq!(count_rows(&store, "session_summaries"), 1);
    assert_eq!(store.counts().unwrap().total, 2);
    let record = store.get_record(&first_record).unwrap().unwrap();
    let quotes = match &record.state.sources[0] {
        Source::Session { quotes, .. } => quotes.clone(),
        other => panic!("unexpected source {other:?}"),
    };
    assert_eq!(quotes.len(), 2);
}

#[test]
fn restated_link_between_existing_records_is_written_once() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[
            user("ck server listens on port 7878"),
            user("gateway forwards billing traffic"),
        ],
    );
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);
    let linked_findings = |port_turn: i64, proxy_turn: i64| {
        let mut port = finding_json(
            "decision",
            "Server port",
            "ck server listens on port 7878",
            json!([quote_json(
                port_turn,
                "ck server listens on port 7878",
                true
            )]),
        );
        port["links"] = json!([{"type": "depends_on", "to": 1}]);
        let proxy = finding_json(
            "fact",
            "Gateway target",
            "gateway forwards billing traffic",
            json!([quote_json(
                proxy_turn,
                "gateway forwards billing traffic",
                true
            )]),
        );

        json!([port, proxy])
    };

    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("v1", linked_findings(0, 1)),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    let port_id = summary.record_ids[0].clone();
    assert_eq!(
        store
            .get_record(&port_id)
            .unwrap()
            .unwrap()
            .state
            .links
            .len(),
        1
    );

    append_session(
        &mut store,
        Harness::Claude,
        "s1",
        2,
        &[
            (Author::User, Some(T2), "ck server listens on port 7878"),
            (Author::User, Some(T2), "gateway forwards billing traffic"),
        ],
    );
    store.job_tick(&settings, at(T3)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("v2", linked_findings(2, 3)),
        &settings,
        at(T3),
    );

    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    assert_eq!(store.counts().unwrap().total, 2);
    let port = store.get_record(&port_id).unwrap().unwrap();
    assert_eq!(port.state.links.len(), 1);
    assert_eq!(port.state.links[0].link_type, "depends_on");
}

fn part_offers() -> Vec<ProviderOffer> {
    offers(&[("fake", EXTRACT_SYSTEM.chars().count() + 900)])
}

fn long_turn(prefix: &str) -> String {
    format!("{prefix} {}", "a".repeat(380))
}

fn judge_case(store: &mut Store) -> (StoredRecord, i64) {
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        store,
        "ck server port",
        "port 7878",
        scope,
        Status::Unverified,
        T0,
    );
    seed_session(
        store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("the ck server port is 8000")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "ck server port",
            "the ck server port is 8000",
            json!([quote_json(0, "the ck server port is 8000", true)])
        )]),
    );
    let outcome = submit_at(store, &step, &output, &settings, at(T2));
    assert_eq!(outcome.step, "judge");

    (record, step.job)
}

fn bump(store: &mut Store, record: &StoredRecord) {
    let head = store.get_record(&record.id).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.body.push('!');
    store
        .write_version(
            &record.id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
}

fn record_handle(prompt: &Value, finding: i64) -> String {
    let item = prompt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["finding"].as_i64() == Some(finding))
        .unwrap_or_else(|| panic!("finding {finding} is not listed: {prompt}"));
    item["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["record"].as_str().unwrap().starts_with('R'))
        .unwrap_or_else(|| panic!("finding {finding} has no record candidate: {item}"))["record"]
        .as_str()
        .unwrap()
        .to_string()
}

fn session_handle(batch: &[Listed], finding: usize, earlier: usize) -> String {
    let listed = batch
        .iter()
        .find(|listed| listed.finding == finding)
        .unwrap_or_else(|| panic!("finding {finding} is not listed: {batch:?}"));
    listed
        .handles
        .iter()
        .find(|(_, target)| *target == Target::Finding(earlier))
        .map(|(handle, _)| handle.clone())
        .unwrap_or_else(|| {
            panic!("finding {finding} has no handle for finding {earlier}: {batch:?}")
        })
}

fn extract_until_judge(
    store: &mut Store,
    settings: &JobSettings,
    part_offers: &[ProviderOffer],
    judge_offers: &[ProviderOffer],
    now: Timestamp,
    outputs: &[String],
) -> ClaimedStep {
    let mut index = 0;
    loop {
        let step = claim_at(store, settings, part_offers, now).unwrap();
        assert_eq!(step.step, "extract");
        let output = outputs
            .get(index)
            .cloned()
            .unwrap_or_else(|| extract_json("s", json!([])));
        let outcome = submit_at(store, &step, &output, settings, now);
        index += 1;
        if outcome.step == "judge" {
            break;
        }
    }

    claim_at(store, settings, judge_offers, now).unwrap()
}

fn hybrid_semantic() -> std::sync::Arc<Semantic> {
    let concepts: Vec<Vec<String>> = vec![
        vec!["deploy", "deploys", "rilis", "produksi"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        vec!["monday", "senin"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        vec!["day", "hari"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    ];

    Semantic::with_embedder(std::sync::Arc::new(
        crate::embedding::test_hash::TestHash::new(&concepts),
    ))
}

fn embed_all(store: &mut Store, semantic: &std::sync::Arc<Semantic>) {
    store.set_semantic(std::sync::Arc::clone(semantic));
    loop {
        match store.embed_pending(semantic, 256).unwrap() {
            crate::store::vectors::EmbedRun::Applied { read: 0, .. } => break,
            crate::store::vectors::EmbedRun::Applied { .. } => continue,
            crate::store::vectors::EmbedRun::NoEmbedder => panic!("no embedder"),
            crate::store::vectors::EmbedRun::Panicked(message) => {
                panic!("embedding panicked: {message}");
            }
        }
    }
}

fn push_finding(progress: &mut Progress, title: &str, body: &str) {
    progress.findings.push(Finding {
        content: RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
        .normalize()
        .unwrap(),
        links: Vec::new(),
        quotes: Vec::new(),
        confirmed: false,
    });
    progress.decided.push(None);
    progress.judged_against.push(None);
}

#[test]
fn reworded_finding_goes_to_judge_with_the_record() {
    let mut store = Store::open_in_memory().unwrap();
    let semantic = hybrid_semantic();
    embed_all(&mut store, &semantic);
    seed_record(
        &mut store,
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
        "global",
        Status::Confirmed,
        T0,
    );
    embed_all(&mut store, &semantic);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("Rilis produksi tiap Senin")],
    );
    let settings = settings();
    let offers = offers(&[("fake", 100_000)]);
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Rilis produksi tiap Senin",
            "Rilis ke produksi dilakukan setiap hari Senin.",
            json!([quote_json(0, "Rilis produksi tiap Senin", true)])
        )]),
    );
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "extract");
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T3));
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let handles: Vec<&str> = prompt["findings"][0]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|candidate| candidate["record"].as_str())
        .collect();
    assert!(handles.contains(&"R1"), "{handles:?}");
    let candidate_title = prompt["findings"][0]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["record"] == "R1")
        .map(|candidate| candidate["title"].as_str().unwrap_or_default());
    assert_eq!(candidate_title, Some("Deploy day is Monday"));
}

#[test]
fn final_check_rejudges_when_earlier_candidates_appear() {
    let mut store = Store::open_in_memory().unwrap();
    let semantic = hybrid_semantic();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("one"), assistant("two")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let row = load_job(&store.conn, 1).unwrap().unwrap();
    let session = load_session(&store.conn, row.session_seq.unwrap())
        .unwrap()
        .unwrap();
    let mut progress = Progress::start(0);
    push_finding(
        &mut progress,
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
    );
    push_finding(
        &mut progress,
        "Rilis produksi tiap Senin",
        "Rilis ke produksi dilakukan setiap hari Senin.",
    );

    decide(&store.conn, None, &mut progress).unwrap();
    assert_eq!(
        progress.decided,
        vec![Some(Decision::New), Some(Decision::New)]
    );
    assert_eq!(progress.judged_earlier.len(), 2);

    let outcome = final_check(
        &store.conn,
        Some(&semantic),
        &row,
        &mut progress,
        &session,
        at(T3),
    )
    .unwrap();

    match outcome {
        CheckOutcome::Pending { step, .. } => assert_eq!(step, "judge"),
        other => panic!(
            "unexpected {:?}",
            matches!(other, CheckOutcome::Done { .. })
        ),
    }
    assert_eq!(progress.decided[0], Some(Decision::New));
    assert_eq!(progress.decided[1], None);

    let undecided = [1];
    let built = JudgeItems::new(&store.conn, Some(&semantic), &progress, &undecided)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let handles: Vec<&str> = built[0]
        .handles
        .iter()
        .map(|(handle, _)| handle.as_str())
        .collect();
    assert!(
        built[0]
            .handles
            .iter()
            .any(|(handle, target)| handle.starts_with('S') && *target == Target::Finding(0)),
        "{handles:?}"
    );
}

/// Job 1 at step `judge` with the given findings, none decided.
fn judge_job_with(store: &mut Store, settings: &JobSettings, findings: &[(&str, &str)]) {
    seed_session(
        store,
        Harness::Claude,
        "s1",
        None,
        &[user("one"), assistant("two")],
    );
    store.job_tick(settings, at(T2)).unwrap();
    let mut progress = Progress::start(0);
    for (title, body) in findings {
        push_finding(&mut progress, title, body);
    }
    progress.align_snapshots();
    store
        .conn
        .execute(
            "UPDATE jobs SET step = 'judge', progress = ?1 WHERE id = 1",
            params![serde_json::to_string(&progress).unwrap()],
        )
        .unwrap();
}

const REWORDED: [(&str, &str); 2] = [
    (
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
    ),
    (
        "Rilis produksi tiap Senin",
        "Rilis ke produksi dilakukan setiap hari Senin.",
    ),
];

fn stored_progress(store: &Store, job: i64) -> Progress {
    progress_of(&load_job(&store.conn, job).unwrap().unwrap()).unwrap()
}

#[test]
fn import_reset_then_hybrid_final_check_rejudges() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(&mut store, &settings, &REWORDED);

    // A replace-import with no matching record: its reset runs Decide
    // without vectors and decides both reworded findings `new`.
    store
        .import_histories(
            std::iter::empty::<Result<crate::store::portable::RecordHistory, String>>(),
            true,
        )
        .unwrap();
    assert_eq!(
        stored_progress(&store, 1).decided,
        vec![Some(Decision::New), Some(Decision::New)]
    );

    store.set_semantic(hybrid_semantic());
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 100_000)]), at(T3)).unwrap();

    assert_eq!(step.step, "judge");
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let item = prompt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["finding"] == 1)
        .expect("finding 1 is judged again");
    let handles: Vec<&str> = item["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|candidate| candidate["record"].as_str())
        .collect();
    let batch = stored_progress(&store, 1).batch;
    let handle = session_handle(&batch, 1, 0);
    assert!(handles.contains(&handle.as_str()), "{handles:?}");
}

#[test]
fn judge_submit_with_changed_earlier_candidates_stays_undecided() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(&mut store, &settings, &REWORDED);
    let offers = offers(&[("fake", 100_000)]);

    // The batch is built without vectors: finding 1 lists no earlier finding.
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = stored_progress(&store, 1).batch;
    assert_eq!(batch.len(), 2);
    assert!(batch[1].earlier.is_empty());

    store.set_semantic(hybrid_semantic());
    let decisions = json!([decision_json(0, "new", None), decision_json(1, "new", None)]);
    let outcome = submit_at(&mut store, &step, &judge_json(decisions), &settings, at(T3));

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let progress = stored_progress(&store, 1);
    assert_eq!(progress.decided[0], Some(Decision::New));
    assert_eq!(progress.decided[1], None);
}

#[test]
fn old_judge_batch_resumes_to_done() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[("first finding", "alpha"), ("second finding", "beta")],
    );
    let offers = offers(&[("fake", 100_000)]);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    assert_eq!(stored_progress(&store, 1).batch[1].earlier, vec![0]);

    // Progress stored before this version: no `judged_earlier`, and listed
    // findings without `earlier`.
    let row = load_job(&store.conn, 1).unwrap().unwrap();
    let mut value: Value = serde_json::from_str(row.progress.as_str()).unwrap();
    value.as_object_mut().unwrap().remove("judged_earlier");
    for listed in value["batch"].as_array_mut().unwrap() {
        listed.as_object_mut().unwrap().remove("earlier");
    }
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = ?1 WHERE id = 1",
            params![value.to_string()],
        )
        .unwrap();

    let mut step = step;
    let mut judge_rounds = 0;
    let outcome = loop {
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let decisions: Vec<Value> = prompt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| decision_json(item["finding"].as_i64().unwrap() as usize, "new", None))
            .collect();
        judge_rounds += 1;
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(Value::Array(decisions)),
            &settings,
            at(T3),
        );
        if outcome.state == JobState::Done || judge_rounds == 3 {
            break outcome;
        }
        assert_eq!(outcome.step, "judge", "{}", outcome.message);
        step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    };

    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    // Only finding 1 has an earlier candidate, so it is judged once more.
    assert_eq!(judge_rounds, 2);
    assert_eq!(all_records(&store).len(), 2);
}

#[test]
fn unoffered_handle_does_not_fail_the_job() {
    let mut store = Store::open_in_memory().unwrap();
    let (_record, job) = judge_case(&mut store);
    let settings = settings();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(step.step, "judge");

    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "same", Some("F0"))])),
        &settings,
        at(T2),
    );

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let row = job_row_of(&store, job);
    assert_eq!(row.failures, 0);
    assert_eq!(row.last_error, None);
    assert_eq!(row.retry_at, None);
    let progress = progress_at(&store, job);
    assert_eq!(progress.decided[0], None);
    assert_eq!(progress.judge_invalid, vec![1]);
    assert_eq!(progress.rejudges, 0);
    assert_eq!(failure_events(&store), 0);

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, job).batch;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].finding, 0);
}

#[test]
fn self_copy_handle_under_another_finding_stays_invalid() {
    let mut store = Store::open_in_memory().unwrap();
    seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        "global",
        Status::Confirmed,
        T0,
    );
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[
            ("ck server port", "the ck server port is 8000"),
            ("ck server port", "the ck server port is 8001"),
        ],
    );
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 100_000)]), at(T3)).unwrap();
    assert_eq!(step.step, "judge");

    // Job 11's shape: finding 0 lists only `R` candidates, and its own
    // copy is `S1` under finding 1 with target `Finding(0)`.
    let batch = progress_at(&store, 1).batch;
    assert!(
        batch[0]
            .handles
            .iter()
            .all(|(_, target)| matches!(target, Target::Record(_))),
        "{:?}",
        batch[0].handles
    );
    let own_copy = session_handle(&batch, 1, 0);
    assert_eq!(own_copy, "S1");

    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "same", Some(&own_copy)),
            decision_json(1, "new", None),
        ])),
        &settings,
        at(T3),
    );

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided[0], None);
    assert_eq!(progress.decided[1], Some(Decision::New));
    assert_eq!(progress.judge_invalid[0], 1);
    assert_eq!(progress.judge_invalid[1], 0);
    assert_eq!(progress.rejudges, 0);
    assert_eq!(failure_events(&store), 0);

    // Finding 0 is asked again with the same candidates.
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 100_000)]), at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].finding, 0);
}

#[test]
fn one_invalid_decision_keeps_the_valid_ones() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[("first finding", "alpha"), ("second finding", "beta")],
    );
    let offers = offers(&[("fake", 100_000)]);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(
        batch
            .iter()
            .map(|listed| listed.finding)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert!(batch[0].handles.is_empty(), "{:?}", batch[0].handles);

    let decisions = judge_json(json!([
        decision_json(0, "same", Some("F0")),
        decision_json(1, "new", None),
    ]));
    let outcome = submit_at(&mut store, &step, &decisions, &settings, at(T3));

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided, vec![None, Some(Decision::New)]);
    assert_eq!(progress.judge_invalid, vec![1, 0]);
    assert_eq!(progress.rejudges, 0);
    assert_eq!(failure_events(&store), 0);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].finding, 0);
}

#[test]
fn invalid_only_round_leaves_rejudges_unchanged() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[("first finding", "alpha"), ("second finding", "beta")],
    );
    let offers = offers(&[("fake", 100_000)]);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");

    let decisions = judge_json(json!([
        decision_json(0, "same", Some("F0")),
        decision_json(1, "same", Some("F0")),
    ]));
    let outcome = submit_at(&mut store, &step, &decisions, &settings, at(T3));

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided, vec![None, None]);
    assert_eq!(progress.judge_invalid, vec![1, 1]);
    assert_eq!(progress.rejudges, 0);
}

#[test]
fn mixed_stale_round_adds_one_rejudge_per_stale_check() {
    let mut store = Store::open_in_memory().unwrap();
    let record = seed_record(
        &mut store,
        "Deploy day",
        "monday",
        "global",
        Status::Confirmed,
        T0,
    );
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[
            ("Deploy day", "we deploy on monday"),
            ("Deploy day", "we deploy on tuesday"),
            ("Kafka retention", "seven weeks"),
        ],
    );
    let offers = offers(&[("fake", 100_000)]);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    // Fixture precondition: the record is a candidate of 0 and 1 only.
    for index in 0..3 {
        let has_record = batch[index]
            .handles
            .iter()
            .any(|(_, target)| *target == Target::Record(record.id.clone()));
        assert_eq!(has_record, index < 2, "finding {index}: {batch:?}");
    }

    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let decisions = judge_json(json!([
        decision_json(0, "same", Some(&record_handle(&prompt, 0))),
        decision_json(1, "same", Some("F0")),
        decision_json(2, "same", Some("R9")),
    ]));
    let outcome = submit_at(&mut store, &step, &decisions, &settings, at(T3));

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    assert_eq!(outcome.step, "judge");
    let progress = progress_at(&store, 1);
    assert!(progress.decided[0].is_some(), "{:?}", progress.decided);
    assert_eq!(progress.judge_invalid, vec![0, 1, 1]);
    assert_eq!(progress.rejudges, 0);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(
        batch
            .iter()
            .map(|listed| listed.finding)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    bump(&mut store, &record);
    let decisions = judge_json(json!([
        decision_json(1, "new", None),
        decision_json(2, "same", Some("R9")),
    ]));
    let outcome = submit_at(&mut store, &step, &decisions, &settings, at(T3));

    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    // The stale batch counts once. The full candidate scan waits until every
    // finding is decided, so finding 0 still holds its old answer.
    assert_eq!(progress.rejudges, 1);
    assert!(progress.decided[0].is_some(), "{:?}", progress.decided);
    assert!(progress.decided[1..].iter().all(Option::is_none));
    assert_eq!(progress.judge_invalid, vec![0, 1, 2]);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let decisions = judge_json(json!([
        decision_json(1, "new", None),
        decision_json(2, "new", None),
    ]));
    let outcome = submit_at(&mut store, &step, &decisions, &settings, at(T3));

    // That scan finds finding 0's answer stale: one more rejudge.
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.rejudges, 2);
    assert_eq!(progress.decided[0], None);
    assert!(progress.decided[1..].iter().all(Option::is_some));
}

#[test]
fn stale_invalid_rounds_still_exhaust_rejudges() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    for round in 0..4 {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "judge");
        bump(&mut store, &record);
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([decision_json(0, "same", Some("F0"))])),
            &settings,
            at(T2),
        );
        if round < 3 {
            assert_eq!(outcome.state, JobState::Pending, "round {round}");
        } else {
            assert_eq!(outcome.state, JobState::Failed, "round {round}");
        }
    }

    let row = job_row_of(&store, job);
    assert!(
        row.last_error
            .as_deref()
            .unwrap()
            .contains("candidate records kept changing")
    );
    let progress = progress_at(&store, job);
    assert_eq!(progress.judge_invalid, vec![4]);
    assert!(progress.judge_fallbacks.is_empty());
}

#[test]
fn unparseable_judge_output_fails_the_step_with_retry() {
    for output in [
        "not json",
        r#"{"decisions": null}"#,
        r#"{"decisions": {"finding": 0}}"#,
        r#"{"decisions": 3}"#,
        r#"{"verdict": []}"#,
    ] {
        let mut store = Store::open_in_memory().unwrap();
        let (_record, job) = judge_case(&mut store);
        let settings = settings();
        let offers = offers(&[("fake", 150_000)]);
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "judge");

        let outcome = submit_at(&mut store, &step, output, &settings, at(T2));

        assert_eq!(outcome.state, JobState::Failed, "{output}");
        let row = job_row_of(&store, job);
        assert_eq!(row.failures, 1, "{output}");
        assert_eq!(
            row.retry_at.as_deref(),
            Some(
                (at(T2) + SignedDuration::from_secs(60))
                    .to_string()
                    .as_str()
            ),
            "{output}"
        );
        assert_eq!(failure_events(&store), 1, "{output}");
        assert_eq!(progress_at(&store, job).judge_invalid, vec![0], "{output}");
    }
}

#[test]
fn session_candidates_get_s_handles() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[
            ("first finding", "alpha"),
            ("second finding", "beta"),
            ("third finding", "gamma"),
            ("fourth finding", "delta"),
        ],
    );
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 100_000)]), at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();

    // Fixture precondition: findings 2 and 3 list earlier findings.
    for finding in [2, 3] {
        assert!(
            batch.iter().any(|listed| listed.finding == finding
                && listed
                    .handles
                    .iter()
                    .any(|(_, target)| matches!(target, Target::Finding(_)))),
            "finding {finding} lists no earlier finding: {batch:?}"
        );
    }

    for listed in &batch {
        let offered: BTreeSet<usize> = listed
            .handles
            .iter()
            .filter_map(|(_, target)| match target {
                Target::Finding(earlier) => Some(*earlier),
                Target::Record(_) => None,
            })
            .collect();
        let earlier: BTreeSet<usize> = listed.earlier.iter().copied().collect();
        assert_eq!(offered, earlier, "{listed:?}");
        for (handle, target) in &listed.handles {
            match target {
                Target::Finding(_) => assert!(handle.starts_with('S'), "{handle}"),
                Target::Record(_) => assert!(handle.starts_with('R'), "{handle}"),
            }
        }
    }

    for item in prompt["findings"].as_array().unwrap() {
        let finding = item["finding"].as_i64().unwrap() as usize;
        let listed = batch
            .iter()
            .find(|listed| listed.finding == finding)
            .unwrap();
        let prompt_handles: Vec<&str> = item["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|candidate| candidate["record"].as_str().unwrap())
            .collect();
        let batch_handles: Vec<&str> = listed
            .handles
            .iter()
            .map(|(handle, _)| handle.as_str())
            .collect();
        assert_eq!(prompt_handles, batch_handles);
        let finding_handle = "F".to_string() + &finding.to_string();
        assert!(
            !prompt_handles.contains(&finding_handle.as_str()),
            "{prompt_handles:?}"
        );
    }

    let decisions = judge_json(json!([
        decision_json(0, "new", None),
        decision_json(1, "new", None),
        decision_json(2, "new", None),
        decision_json(3, "same", Some(&session_handle(&batch, 3, 1))),
    ]));
    let parsed = parse_judge(&decisions, &batch).unwrap();
    assert!(
        parsed.contains(&(3, Decision::Same(Target::Finding(1)))),
        "{parsed:?}"
    );

    let session_handles: Vec<&str> = batch
        .iter()
        .flat_map(|listed| listed.handles.iter())
        .filter(|(_, target)| matches!(target, Target::Finding(_)))
        .map(|(handle, _)| handle.as_str())
        .collect();
    let unique: BTreeSet<&str> = session_handles.iter().copied().collect();
    assert_eq!(unique.len(), session_handles.len(), "{session_handles:?}");

    let borrowed = judge_json(json!([decision_json(
        3,
        "same",
        Some(&session_handle(&batch, 2, 1))
    )]));
    let parsed = parse_judge(&borrowed, &batch).unwrap();
    assert!(parsed.is_empty(), "{parsed:?}");
}

#[test]
fn same_engine_state_keeps_decisions() {
    for use_semantic in [false, true] {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = hybrid_semantic();
        seed_session(
            &mut store,
            Harness::Claude,
            "s1",
            None,
            &[user("one"), assistant("two")],
        );
        let settings = settings();
        store.job_tick(&settings, at(T2)).unwrap();
        let row = load_job(&store.conn, 1).unwrap().unwrap();
        let session = load_session(&store.conn, row.session_seq.unwrap())
            .unwrap()
            .unwrap();
        let mut progress = Progress::start(0);
        push_finding(&mut progress, "Kafka retention notes", "seven days");
        push_finding(&mut progress, "Redis session ttl", "two hours");
        let semantic_ref = use_semantic.then_some(semantic.as_ref());

        decide(&store.conn, semantic_ref, &mut progress).unwrap();
        assert_eq!(progress.rejudges, 0);
        let outcome = final_check(
            &store.conn,
            semantic_ref,
            &row,
            &mut progress,
            &session,
            at(T3),
        )
        .unwrap();

        assert!(matches!(outcome, CheckOutcome::Done { .. }));
        assert_eq!(progress.rejudges, 0);
    }
}

#[test]
fn align_snapshots_pads_old_progress() {
    let mut progress = Progress::start(0);
    push_finding(&mut progress, "one", "body");
    push_finding(&mut progress, "two", "body");
    push_finding(&mut progress, "three", "body");
    progress.judged_earlier.clear();

    progress.align_snapshots();

    assert_eq!(progress.judged_earlier, vec![None, None, None]);
    progress.judged_earlier[0] = Some(vec![0]);
    progress.align_snapshots();
    assert_eq!(progress.judged_earlier[0], Some(vec![0]));

    progress.judge_invalid.clear();
    progress.align_snapshots();
    assert_eq!(progress.judge_invalid, vec![0, 0, 0]);
    progress.judge_invalid[0] = 2;
    progress.align_snapshots();
    assert_eq!(progress.judge_invalid[0], 2);
}

#[test]
fn old_progress_loads_with_zero_judge_counts() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let mut progress = Progress::start(0);
    push_finding(&mut progress, "one", "body");
    push_finding(&mut progress, "two", "body");
    push_finding(&mut progress, "three", "body");
    let mut value = serde_json::to_value(&progress).unwrap();
    value.as_object_mut().unwrap().remove("judge_invalid");
    value.as_object_mut().unwrap().remove("judge_fallbacks");
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = ?1 WHERE id = 1",
            params![value.to_string()],
        )
        .unwrap();

    let progress = progress_at(&store, 1);

    assert_eq!(progress.judge_invalid, vec![0, 0, 0]);
    assert!(progress.judge_fallbacks.is_empty());
}

#[test]
fn old_progress_resumes_to_done() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("one"), assistant("two")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let mut progress = Progress::start(0);
    push_finding(&mut progress, "first finding", "alpha");
    push_finding(&mut progress, "second finding", "beta");
    let mut value = serde_json::to_value(&progress).unwrap();
    value.as_object_mut().unwrap().remove("judged_earlier");
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = ?1, step = 'extract' WHERE id = 1",
            params![value.to_string()],
        )
        .unwrap();
    let offers = offers(&[("fake", 100_000)]);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "extract");
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "third finding",
            "gamma",
            json!([quote_json(0, "one", true)])
        )]),
    );
    let mut outcome = submit_at(&mut store, &step, &output, &settings, at(T3));
    for _ in 0..3 {
        if outcome.state == JobState::Done {
            break;
        }
        assert_eq!(outcome.step, "judge", "{:?}", outcome.message);
        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let decisions: Vec<Value> = prompt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| decision_json(item["finding"].as_i64().unwrap() as usize, "new", None))
            .collect();
        outcome = submit_at(
            &mut store,
            &step,
            &judge_json(Value::Array(decisions)),
            &settings,
            at(T3),
        );
    }

    assert_eq!(outcome.state, JobState::Done, "{:?}", outcome.message);
    let records = all_records(&store);
    assert_eq!(records.len(), 3);
}

#[test]
fn legacy_progress_resumes_with_s_handles() {
    for manual in [false, true] {
        let mut store = Store::open_in_memory().unwrap();
        let settings = settings();
        judge_job_with(
            &mut store,
            &settings,
            &[("first finding", "alpha"), ("second finding", "beta")],
        );
        let offers = offers(&[("fake", 100_000)]);
        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let outcome = submit_at(&mut store, &step, "not json", &settings, at(T3));
        assert_eq!(outcome.state, JobState::Failed);

        // Progress stored before this version: no judge counts, and `F`
        // handles in the saved batch.
        let row = job_row_of(&store, 1);
        let mut value: Value = serde_json::from_str(row.progress.as_str()).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("judge_invalid");
        object.remove("judge_fallbacks");
        for listed in object["batch"].as_array_mut().unwrap() {
            for handle in listed["handles"].as_array_mut().unwrap() {
                let pair = handle.as_array_mut().unwrap();
                if let Some(index) = pair[1].get("Finding").and_then(Value::as_u64) {
                    pair[0] = json!("F".to_string() + &index.to_string());
                }
            }
        }
        store
            .conn
            .execute(
                "UPDATE jobs SET progress = ?1 WHERE id = 1",
                params![value.to_string()],
            )
            .unwrap();

        if manual {
            store.retry_job(1, at(T3)).unwrap();
        } else {
            let retry_at = at(row.retry_at.as_deref().unwrap());
            store.job_tick(&settings, retry_at).unwrap();
        }

        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let titles: Vec<&str> = prompt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, vec!["first finding", "second finding"]);
        let batch = progress_at(&store, 1).batch;
        for listed in &batch {
            for (handle, _) in &listed.handles {
                if handle.starts_with('R') {
                    continue;
                }
                assert!(handle.starts_with('S'), "{handle}");
            }
        }
        assert_eq!(progress_at(&store, 1).judge_invalid, vec![0, 0]);

        let mut step = step;
        let mut judge_rounds = 0;
        let outcome = loop {
            let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
            let decisions: Vec<Value> = prompt["findings"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| decision_json(item["finding"].as_i64().unwrap() as usize, "new", None))
                .collect();
            judge_rounds += 1;
            let outcome = submit_at(
                &mut store,
                &step,
                &judge_json(Value::Array(decisions)),
                &settings,
                at(T3),
            );
            if outcome.state == JobState::Done || judge_rounds == 3 {
                break outcome;
            }
            assert_eq!(outcome.step, "judge", "{}", outcome.message);
            step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        };

        assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
        assert_eq!(all_records(&store).len(), 2);
    }
}

#[test]
fn fallback_lines_name_each_new_fallback_once() {
    let empty = BTreeSet::new();
    assert!(fallback_lines(1, &empty, &empty).is_empty());

    let lines = fallback_lines(665, &empty, &BTreeSet::from([0usize]));
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("job 665"), "{lines:?}");
    assert!(lines[0].contains("finding 0"), "{lines:?}");

    assert!(fallback_lines(1, &BTreeSet::from([0usize]), &BTreeSet::from([0usize])).is_empty());

    let lines = fallback_lines(1, &BTreeSet::from([0usize]), &BTreeSet::from([0usize, 2]));
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("finding 2"), "{lines:?}");
}

#[test]
fn invalid_answers_survive_retry_and_restart_then_fall_back() {
    for manual in [false, true] {
        let mut store = Store::open_in_memory().unwrap();
        let settings = settings();
        judge_job_with(
            &mut store,
            &settings,
            &[("first finding", "alpha"), ("second finding", "beta")],
        );
        let offers = offers(&[("fake", 100_000)]);

        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([
                decision_json(0, "same", Some("F0")),
                decision_json(1, "new", None),
            ])),
            &settings,
            at(T3),
        );
        assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
        assert_eq!(progress_at(&store, 1).decided[1], Some(Decision::New));

        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let batch = progress_at(&store, 1).batch;
        assert_eq!(
            batch
                .iter()
                .map(|listed| listed.finding)
                .collect::<Vec<_>>(),
            vec![0]
        );
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([decision_json(0, "same", Some("F0"))])),
            &settings,
            at(T3),
        );
        assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
        assert_eq!(progress_at(&store, 1).judge_invalid, vec![2, 0]);

        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let outcome = store
            .fail_step(
                step.job,
                &step.lease,
                "provider fake: HTTP 503",
                &settings,
                at(T3),
            )
            .unwrap();
        assert_eq!(outcome.state, JobState::Failed);

        if manual {
            store.retry_job(1, at(T3)).unwrap();
        } else {
            let row = job_row_of(&store, 1);
            let retry_at = at(row.retry_at.as_deref().unwrap());
            store.job_tick(&settings, retry_at).unwrap();
        }

        let (_dir, mut store) = store_copy(&store);
        let progress = progress_at(&store, 1);
        assert_eq!(progress.judge_invalid, vec![2, 0]);
        assert_eq!(progress.decided[1], Some(Decision::New));

        let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
        assert_eq!(step.step, "judge");
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([decision_json(0, "same", Some("F0"))])),
            &settings,
            at(T3),
        );

        assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
        let stats = job_stats(&store, 1);
        assert_eq!(stats["judge_fallbacks"], 1);
        assert_eq!(stats["new"], 2);
        assert_eq!(all_records(&store).len(), 2);
    }
}

#[test]
fn stale_third_invalid_answer_defers_the_fallback() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    for round in 0..2 {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.step, "judge");
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([decision_json(0, "same", Some("F0"))])),
            &settings,
            at(T2),
        );
        assert_eq!(
            outcome.state,
            JobState::Pending,
            "round {round}: {}",
            outcome.message
        );
    }
    assert_eq!(progress_at(&store, job).judge_invalid, vec![2]);

    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(step.step, "judge");
    bump(&mut store, &record);
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "same", Some("F0"))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, job);
    assert_eq!(progress.judge_invalid, vec![3]);
    assert_eq!(progress.rejudges, 1);
    assert_eq!(progress.decided[0], None);
    assert!(progress.judge_fallbacks.is_empty());

    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(step.step, "judge");
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "same", Some("F0"))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    assert_eq!(job_stats(&store, job)["judge_fallbacks"], 1);
}

#[test]
fn stale_third_invalid_answer_with_new_earlier_candidates_defers_the_fallback() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job_with(&mut store, &settings, &REWORDED);
    edit_progress(&store, 1, |progress| {
        progress.judge_invalid = vec![0, 2];
    });
    let offers = offers(&[("fake", 100_000)]);

    // The batch is built without vectors: finding 1 lists no earlier finding.
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert!(batch[1].earlier.is_empty());

    store.set_semantic(hybrid_semantic());
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "new", None),
            decision_json(1, "same", Some("F0")),
        ])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided[1], None);
    assert_eq!(progress.judge_invalid, vec![0, 3]);
    assert_eq!(progress.rejudges, 1);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(1, "same", Some("F0"))])),
        &settings,
        at(T3),
    );

    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    assert_eq!(job_stats(&store, 1)["judge_fallbacks"], 1);
}

#[test]
fn fallback_then_changed_candidates_falls_back_again_at_once() {
    let mut store = Store::open_in_memory().unwrap();
    let record = seed_record(
        &mut store,
        "first finding",
        "alpha record",
        "global",
        Status::Confirmed,
        T0,
    );
    let settings = settings();
    judge_job_with(
        &mut store,
        &settings,
        &[("first finding", "alpha"), ("second finding", "beta")],
    );
    edit_progress(&store, 1, |progress| {
        progress.judge_invalid = vec![2, 0];
    });
    let offers = offers(&[("fake", 100_000)]);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert!(
        batch[0]
            .handles
            .iter()
            .any(|(_, target)| *target == Target::Record(record.id.clone())),
        "{:?}",
        batch[0].handles
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "same", Some("F0")),
            decision_json(1, "same", Some("F0")),
        ])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided[0], Some(Decision::New));
    assert_eq!(
        progress.judged_against[0],
        Some(vec![(record.id.clone(), 1)])
    );
    assert_eq!(progress.judged_earlier[0], Some(Vec::new()));
    assert_eq!(progress.judge_fallbacks, BTreeSet::from([0]));
    assert_eq!(progress.rejudges, 0);
    assert_eq!(progress.judge_invalid, vec![3, 1]);

    bump(&mut store, &record);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(
        batch
            .iter()
            .map(|listed| listed.finding)
            .collect::<Vec<_>>(),
        vec![1]
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(1, "new", None)])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided[0], None);
    assert_eq!(progress.rejudges, 1);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert_eq!(
        batch
            .iter()
            .map(|listed| listed.finding)
            .collect::<Vec<_>>(),
        vec![0]
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "same", Some("F0"))])),
        &settings,
        at(T3),
    );

    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    assert_eq!(job_stats(&store, 1)["judge_fallbacks"], 1);
}

#[test]
fn invalid_answer_keeps_retarget_and_fallback_clears_it() {
    let retarget = || crate::extract::Retarget {
        excluded: vec![Target::Finding(0)],
        offer: vec![1],
    };
    let fixture = |store: &mut Store, settings: &JobSettings| {
        judge_job_with(
            store,
            settings,
            &[
                ("first finding", "alpha"),
                ("second finding", "beta"),
                ("third finding", "gamma"),
            ],
        );
        edit_progress(store, 1, |progress| {
            progress.retarget.insert(2, retarget());
        });
    };
    let offers = offers(&[("fake", 100_000)]);

    // Case keep: an invalid decision leaves the retarget in place.
    let mut store = Store::open_in_memory().unwrap();
    let job_settings = settings();
    fixture(&mut store, &job_settings);
    let step = claim_at(&mut store, &job_settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, 1).batch;
    assert!(
        batch[2]
            .handles
            .iter()
            .all(|(_, target)| *target != Target::Finding(0)),
        "{:?}",
        batch[2].handles
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "new", None),
            decision_json(1, "new", None),
            decision_json(2, "same", Some("F0")),
        ])),
        &job_settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.retarget.get(&2), Some(&retarget()));
    assert_eq!(progress.judge_invalid[2], 1);

    // Case accept: a valid decision clears the retarget.
    let mut store = Store::open_in_memory().unwrap();
    let job_settings = settings();
    fixture(&mut store, &job_settings);
    let step = claim_at(&mut store, &job_settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "same", Some("F0")),
            decision_json(1, "new", None),
            decision_json(2, "new", None),
        ])),
        &job_settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.retarget.get(&2), None);

    // Case fallback: a repeated invalid answer decides `new` and clears it.
    let mut store = Store::open_in_memory().unwrap();
    let job_settings = settings();
    fixture(&mut store, &job_settings);
    edit_progress(&store, 1, |progress| {
        progress.judge_invalid[2] = 2;
    });
    let step = claim_at(&mut store, &job_settings, &offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "same", Some("F0")),
            decision_json(1, "new", None),
            decision_json(2, "same", Some("F0")),
        ])),
        &job_settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending, "{}", outcome.message);
    let progress = progress_at(&store, 1);
    assert_eq!(progress.decided[2], Some(Decision::New));
    assert_eq!(progress.judged_earlier[2], Some(vec![0, 1]));
    assert_eq!(progress.judged_against[2], Some(Vec::new()));
    assert_eq!(progress.retarget.get(&2), None);
}

fn counting_semantic() -> (
    std::sync::Arc<Semantic>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    struct Counting {
        inner: crate::embedding::test_hash::TestHash,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl crate::embedding::Embedder for Counting {
        fn model_id(&self) -> &str {
            self.inner.model_id()
        }
        fn dims(&self) -> usize {
            self.inner.dims()
        }
        fn embed(&self, text: &str) -> Option<crate::embedding::Embedding> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

            self.inner.embed(text)
        }
    }
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let semantic = Semantic::with_embedder(std::sync::Arc::new(Counting {
        inner: crate::embedding::test_hash::TestHash::new(&[]),
        calls: std::sync::Arc::clone(&calls),
    }));

    (semantic, calls)
}

fn claim_at_result(
    store: &mut Store,
    settings: &JobSettings,
    offers: &[ProviderOffer],
    now: Timestamp,
) -> Result<Option<ClaimedStep>, StoreError> {
    store.claim_step("worker-1", offers, settings, now)
}

fn failure_events(store: &Store) -> i64 {
    store
        .conn
        .query_row(
            "SELECT count FROM job_failure_events WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn long_finding() -> Value {
    finding_json(
        "fact",
        "judge budget notes",
        "judge budget notes",
        json!([quote_json(0, "one", true)]),
    )
}

#[test]
fn failure_events_survive_retry_and_success() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    let offers = offers(&[("fake", 100_000)]);
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let outcome = submit_at(&mut store, &step, "not json", &settings, at(T3));
    assert_eq!(outcome.state, JobState::Failed);
    assert_eq!(failure_events(&store), 1);

    store
        .job_tick(&settings, at(T3) + SignedDuration::from_hours(1))
        .unwrap();
    let step = claim_at(
        &mut store,
        &settings,
        &offers,
        at(T3) + SignedDuration::from_hours(1),
    )
    .unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("s", json!([])),
        &settings,
        at(T3) + SignedDuration::from_hours(1),
    );
    assert_eq!(outcome.state, JobState::Done, "{:?}", outcome.message);
    assert_eq!(failure_events(&store), 1);
}

#[test]
fn claim_time_failure_counts_an_event() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    seed_record(
        &mut store,
        "judge budget notes",
        &"judge budget notes ".repeat(4_000),
        "global",
        Status::Confirmed,
        T0,
    );
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let extract_offers = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &extract_offers, at(T3)).unwrap();
    let output = extract_json("s", json!([long_finding()]));
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T3));
    assert_eq!(outcome.step, "judge", "{:?}", outcome.message);
    assert_eq!(failure_events(&store), 0);

    let small = offers(&[("fake", 32_000)]);
    let claimed = claim_at(&mut store, &settings, &small, at(T3));

    assert!(claimed.is_none());
    assert_eq!(failure_events(&store), 1);
}

#[test]
fn failure_event_rolls_back_with_its_transaction() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    store.job_tick(&settings, at(T2)).unwrap();
    let transaction = store.conn.unchecked_transaction().unwrap();
    let mut row = load_job(&transaction, 1).unwrap().unwrap();
    set_failed(&transaction, &mut row, "boom", at(T3)).unwrap();
    transaction.rollback().unwrap();

    assert_eq!(failure_events(&store), 0);
}

fn judge_job(store: &mut Store, settings: &JobSettings) -> i64 {
    let record = seed_record(
        store,
        "Deploy day",
        "monday",
        "global",
        Status::Confirmed,
        T0,
    );
    seed_session(
        store,
        Harness::Claude,
        "s1",
        None,
        &[user("we deploy on monday")],
    );
    store.job_tick(settings, at(T2)).unwrap();
    let offers = offers(&[("fake", 100_000)]);
    let step = claim_at(store, settings, &offers, at(T3)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Rilis senin",
            "deploy senin",
            json!([quote_json(0, "we deploy", true)])
        )]),
    );
    let outcome = submit_at(store, &step, &output, settings, at(T3));
    assert_eq!(outcome.step, "judge", "{:?}", outcome.message);
    assert!(!record.id.is_empty());

    1
}

#[test]
fn passage_reads_never_write() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job(&mut store, &settings);
    let before = store.conn.total_changes();

    assert_eq!(
        store
            .job_passages(1, crate::consolidate::MIN_BATCH_ITEMS, at(T3))
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .submit_passages(1, "wrong lease", "{}")
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .submit_passages(1, "wrong lease", "not json")
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .job_passages(999, crate::consolidate::MIN_BATCH_ITEMS, at(T3))
            .unwrap()
            .is_empty()
    );

    assert_eq!(store.conn.total_changes(), before);
}

#[test]
fn submit_passages_are_what_decide_embeds() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    let offers = offers(&[("fake", 100_000)]);
    let (embedder, calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("widgets deploy on monday")],
    );
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Widgets deploy day",
            "widgets deploy on monday",
            json!([quote_json(0, "widgets deploy", true)])
        )]),
    );
    let texts = store.submit_passages(1, &step.lease, &output).unwrap();
    assert!(!texts.is_empty());
    assert_eq!(
        embedder.prepare(1, &texts, None),
        crate::embedding::Preparation::Done
    );
    let counted = calls.load(std::sync::atomic::Ordering::SeqCst);
    let (_dir, mut copy) = store_copy(&store);
    copy.set_semantic(counting_semantic().0);
    let outcome = {
        let _guard = embedder.strict(&[1]);
        store
            .submit_step(1, &step.lease, &output, &settings, at(T3))
            .unwrap()
    };
    let unguarded = copy
        .submit_step(1, &step.lease, &output, &settings, at(T3))
        .unwrap();

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), counted);
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(outcome, unguarded);
    assert_eq!(job_columns(&store, 1), job_columns(&copy, 1));
    assert_eq!(record_titles(&store), record_titles(&copy));
}

#[test]
fn job_passages_are_what_claim_embeds() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job(&mut store, &settings);
    let (embedder, calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    let offers = offers(&[("fake", 100_000)]);
    let texts = store
        .job_passages(1, crate::consolidate::MIN_BATCH_ITEMS, at(T3))
        .unwrap();
    assert_eq!(
        embedder.prepare(1, &texts, None),
        crate::embedding::Preparation::Done
    );
    let counted = calls.load(std::sync::atomic::Ordering::SeqCst);
    let (_dir, mut copy) = store_copy(&store);
    copy.set_semantic(counting_semantic().0);
    let step = {
        let _guard = embedder.strict(&[1]);
        claim_at(&mut store, &settings, &offers, at(T3)).unwrap()
    };
    let unguarded = claim_at(&mut copy, &settings, &offers, at(T3)).unwrap();

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), counted);
    assert_eq!(step.step, "judge");
    assert_eq!(
        (step.job, &step.step, &step.prompt),
        (unguarded.job, &unguarded.step, &unguarded.prompt)
    );
    assert_eq!(job_columns(&store, 1), job_columns(&copy, 1));
}

#[test]
fn job_passages_cover_the_extract_again_path() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    seed_record(
        &mut store,
        "Deploy day",
        "monday",
        "global",
        Status::Confirmed,
        T0,
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("we deploy on monday")],
    );
    store.job_tick(&settings, at(T2)).unwrap();
    // Every turn is extracted, but Decide has not run: the claim finishes
    // the extract step (`Again`) and then hands out the judge step.
    let row = load_job(&store.conn, 1).unwrap().unwrap();
    assert_eq!(row.step, "extract");
    let mut progress = Progress::start(0);
    progress.next_turn = row.to_turn.unwrap();
    push_finding(&mut progress, "Deploy day", "deploys run on monday");
    push_finding(&mut progress, "Release day", "we release on monday");
    progress.align_snapshots();
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = ?1 WHERE id = 1",
            params![serde_json::to_string(&progress).unwrap()],
        )
        .unwrap();
    let (embedder, calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    let offers = offers(&[("fake", 100_000)]);
    let texts = store
        .job_passages(1, crate::consolidate::MIN_BATCH_ITEMS, at(T3))
        .unwrap();
    assert_eq!(texts.len(), 2);
    assert_eq!(
        embedder.prepare(1, &texts, None),
        crate::embedding::Preparation::Done
    );
    let counted = calls.load(std::sync::atomic::Ordering::SeqCst);
    let (_dir, mut copy) = store_copy(&store);
    copy.set_semantic(counting_semantic().0);
    let step = {
        let _guard = embedder.strict(&[1]);
        claim_at(&mut store, &settings, &offers, at(T3)).unwrap()
    };
    let unguarded = claim_at(&mut copy, &settings, &offers, at(T3)).unwrap();

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), counted);
    assert_eq!(step.step, "judge");
    assert_eq!(
        (step.job, &step.step, &step.prompt),
        (unguarded.job, &unguarded.step, &unguarded.prompt)
    );
    assert_eq!(job_columns(&store, 1), job_columns(&copy, 1));
}

/// The database copied into a temp dir and opened as its own store.
fn store_copy(store: &Store) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.db");
    store
        .conn
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let copy = Store::open(&path).unwrap();

    (dir, copy)
}

/// A job's state, step and progress; the lease differs between copies.
fn job_columns(store: &Store, id: i64) -> (JobState, String, String) {
    let row = load_job(&store.conn, id).unwrap().unwrap();

    (row.state, row.step, row.progress)
}

fn record_titles(store: &Store) -> Vec<String> {
    let mut titles: Vec<String> = all_records(store)
        .into_iter()
        .map(|record| record.state.content.title)
        .collect();
    titles.sort();

    titles
}

#[test]
fn a_miss_rolls_back_the_submit() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    let offers = offers(&[("fake", 100_000)]);
    let (embedder, _calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("widgets deploy on monday")],
    );
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Widgets deploy day",
            "widgets deploy on monday",
            json!([quote_json(0, "widgets deploy", true)])
        )]),
    );
    let before = (
        store.counts().unwrap().total,
        count_rows(&store, "record_vectors"),
        count_rows(&store, "embed_queue"),
        count_rows(&store, "job_failure_events"),
    );
    let before_job = load_job(&store.conn, 1).unwrap().unwrap();

    let error = {
        let _guard = embedder.strict(&[]);
        store
            .submit_step(1, &step.lease, &output, &settings, at(T3))
            .unwrap_err()
    };

    assert!(matches!(
        error,
        StoreError::NotPrepared { job: Some(1), .. }
    ));
    let after = (
        store.counts().unwrap().total,
        count_rows(&store, "record_vectors"),
        count_rows(&store, "embed_queue"),
        count_rows(&store, "job_failure_events"),
    );
    assert_eq!(after, before);
    let after_job = load_job(&store.conn, 1).unwrap().unwrap();
    assert_eq!(after_job.state, before_job.state);
    assert_eq!(after_job.step, before_job.step);
    assert_eq!(after_job.lease, before_job.lease);
    assert_eq!(after_job.progress, before_job.progress);
}

#[test]
fn a_miss_rolls_back_the_claim() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job(&mut store, &settings);
    let (embedder, _calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    let offers = offers(&[("fake", 100_000)]);
    let before = load_job(&store.conn, 1).unwrap().unwrap();

    let error = {
        let _guard = embedder.strict(&[]);
        claim_at_result(&mut store, &settings, &offers, at(T3)).unwrap_err()
    };

    assert!(matches!(
        error,
        StoreError::NotPrepared { job: Some(1), .. }
    ));
    let after = load_job(&store.conn, 1).unwrap().unwrap();
    assert_eq!(after.state, JobState::Pending);
    assert_eq!(after.attempts, before.attempts);
    assert!(after.lease.is_none());
}

#[test]
fn a_due_retry_is_named_by_its_miss() {
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    judge_job(&mut store, &settings);
    let (embedder, _calls) = counting_semantic();
    store.set_semantic(std::sync::Arc::clone(&embedder));
    let offers = offers(&[("fake", 100_000)]);
    store
        .conn
        .execute(
            "UPDATE jobs SET state = 'failed', retry_at = ?1 WHERE id = 1",
            params![at(T2).to_string()],
        )
        .unwrap();

    let error = {
        let _guard = embedder.strict(&[]);
        claim_at_result(&mut store, &settings, &offers, at(T3)).unwrap_err()
    };
    assert!(matches!(
        error,
        StoreError::NotPrepared { job: Some(1), .. }
    ));
    let texts = store
        .job_passages(1, crate::consolidate::MIN_BATCH_ITEMS, at(T3))
        .unwrap();
    embedder.prepare(1, &texts, None);
    let step = {
        let _guard = embedder.strict(&[1]);
        claim_at(&mut store, &settings, &offers, at(T3)).unwrap()
    };
    assert_eq!(step.step, "judge");
}

#[test]
fn changes_across_parts_leave_one_current_record() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        scope,
        Status::Confirmed,
        T0,
    );
    let first = long_turn("port8000");
    let second = long_turn("port9000");
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[
            (Author::User, Some(T1), first.as_str()),
            (Author::User, Some(T2), second.as_str()),
        ],
    );
    let settings = settings();
    let offers = part_offers();
    let judge_offers = crate::store::jobs::tests::offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let outputs = vec![
        extract_json(
            "s1",
            json!([finding_json(
                "fact",
                "ck server port",
                "the ck server port is 8000",
                json!([quote_json(0, "port8000", true)])
            )]),
        ),
        extract_json(
            "s2",
            json!([finding_json(
                "fact",
                "ck server port",
                "the ck server port is 9000",
                json!([quote_json(1, "port9000", true)])
            )]),
        ),
    ];

    let step = extract_until_judge(
        &mut store,
        &settings,
        &offers,
        &judge_offers,
        at(T3),
        &outputs,
    );
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let listed: Vec<i64> = prompt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["finding"].as_i64().unwrap())
        .collect();
    assert_eq!(listed, vec![0, 1]);
    let changed = judge_json(json!([
        decision_json(0, "changed", Some(&record_handle(&prompt, 0))),
        decision_json(1, "changed", Some(&record_handle(&prompt, 1))),
    ]));
    let outcome = submit_at(&mut store, &step, &changed, &settings, at(T3));
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &judge_offers, at(T3)).unwrap();
    assert_eq!(step.step, "judge");
    let batch = progress_at(&store, step.job).batch;
    let handle = session_handle(&batch, 1, 0);
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(prompt["findings"].as_array().unwrap().len(), 1);
    let candidates = prompt["findings"][0]["candidates"].as_array().unwrap();
    let handles: Vec<&str> = candidates
        .iter()
        .map(|candidate| candidate["record"].as_str().unwrap())
        .collect();
    assert!(handles.contains(&handle.as_str()), "{handles:?}");
    assert!(
        !handles.iter().any(|handle| handle.starts_with('R')),
        "{handles:?}"
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(1, "changed", Some(&handle))])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Done);

    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
    let records = all_records(&store);
    assert_eq!(records.len(), 3);
    let current: Vec<&StoredRecord> = records
        .iter()
        .filter(|record| {
            record.state.status == Status::Confirmed
                && record.state.content.body == "the ck server port is 9000"
        })
        .collect();
    assert_eq!(current.len(), 1);
}

fn all_records(store: &Store) -> Vec<StoredRecord> {
    let mut statement = store
        .conn
        .prepare("SELECT id FROM records ORDER BY id")
        .unwrap();
    let ids: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    drop(statement);

    ids.iter()
        .map(|id| store.get_record(id).unwrap().unwrap())
        .collect()
}

#[test]
fn restated_value_after_a_change_is_judged_against_the_replacement() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        scope,
        Status::Confirmed,
        T0,
    );
    let first = long_turn("port8000");
    let second = long_turn("port7878");
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[
            (Author::User, Some(T1), first.as_str()),
            (Author::User, Some(T2), second.as_str()),
        ],
    );
    let settings = settings();
    let offers = part_offers();
    store.job_tick(&settings, at(T3)).unwrap();

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json(
            "s1",
            json!([finding_json(
                "fact",
                "ck server port",
                "the ck server port is 8000",
                json!([quote_json(0, "port8000", true)])
            )]),
        ),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let repeated = finding_json(
        "fact",
        "ck server port",
        "port 7878",
        json!([quote_json(1, "port7878", true)]),
    );
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("s2", json!([repeated])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let listed: Vec<i64> = prompt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["finding"].as_i64().unwrap())
        .collect();
    assert_eq!(listed, vec![0]);
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Pending);

    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    let handle = session_handle(&batch, 1, 0);
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let candidates = prompt["findings"][0]["candidates"].as_array().unwrap();
    let handles: Vec<&str> = candidates
        .iter()
        .map(|candidate| candidate["record"].as_str().unwrap())
        .collect();
    assert!(handles.contains(&handle.as_str()), "{handles:?}");
    assert!(!handles.contains(&"R1"), "{handles:?}");
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(1, "changed", Some(&handle))])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Done);

    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
    assert!(
        !old.state
            .sources
            .iter()
            .any(|source| matches!(source, Source::Session { .. }))
    );
    let records = all_records(&store);
    let restated: Vec<&StoredRecord> = records
        .iter()
        .filter(|candidate| {
            candidate.state.content.body == "port 7878" && candidate.id != record.id
        })
        .collect();
    assert_eq!(restated.len(), 1);
    assert_eq!(restated[0].state.status, Status::Confirmed);
}

#[test]
fn three_change_chain_ends_after_two_redo_rounds() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        scope,
        Status::Confirmed,
        T0,
    );
    let turns: Vec<String> = ["port8000", "port9000", "port10000"]
        .iter()
        .map(|prefix| long_turn(prefix))
        .collect();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[
            (Author::User, Some(T1), turns[0].as_str()),
            (Author::User, Some(T2), turns[1].as_str()),
            (Author::User, Some(T3), turns[2].as_str()),
        ],
    );
    let settings = settings();
    let offers = part_offers();
    let judge_offers = crate::store::jobs::tests::offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T4)).unwrap();
    let outputs: Vec<String> = ["8000", "9000", "10000"]
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let body = format!("the ck server port is {value}");
            let quote = format!("port{value}");
            extract_json(
                "s",
                json!([finding_json(
                    "fact",
                    "ck server port",
                    &body,
                    json!([quote_json(index as i64, &quote, true)])
                )]),
            )
        })
        .collect();

    let step = extract_until_judge(
        &mut store,
        &settings,
        &offers,
        &judge_offers,
        at(T4),
        &outputs,
    );
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(0, "changed", Some(&record_handle(&prompt, 0))),
            decision_json(1, "changed", Some(&record_handle(&prompt, 1))),
            decision_json(2, "changed", Some(&record_handle(&prompt, 2))),
        ])),
        &settings,
        at(T4),
    );
    assert_eq!(outcome.state, JobState::Pending);

    let step = claim_at(&mut store, &settings, &judge_offers, at(T4)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([
            decision_json(1, "changed", Some(&session_handle(&batch, 1, 0))),
            decision_json(2, "changed", Some(&session_handle(&batch, 2, 0))),
        ])),
        &settings,
        at(T4),
    );
    assert_eq!(outcome.state, JobState::Pending);

    let step = claim_at(&mut store, &settings, &judge_offers, at(T4)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let listed: Vec<i64> = prompt["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["finding"].as_i64().unwrap())
        .collect();
    assert_eq!(listed, vec![2]);
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(
            2,
            "changed",
            Some(&session_handle(&batch, 2, 1))
        )])),
        &settings,
        at(T4),
    );
    assert_eq!(outcome.state, JobState::Done);

    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
    let records = all_records(&store);
    let current: Vec<&StoredRecord> = records
        .iter()
        .filter(|record| record.state.status == Status::Confirmed)
        .collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].state.content.body, "the ck server port is 10000");
    let chain: Vec<&StoredRecord> = records
        .iter()
        .filter(|record| {
            record
                .state
                .links
                .iter()
                .any(|link| link.link_type == "supersedes")
        })
        .collect();
    assert_eq!(chain.len(), 3);
}

#[test]
fn long_redo_chain_ends_in_evidence_for_a_restatement() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let record = seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        scope,
        Status::Confirmed,
        T0,
    );
    let prefixes = [
        "port8000",
        "port9000",
        "port10000",
        "port7878a",
        "port7878b",
    ];
    let times = [T1, T2, T3, T4, "2026-12-05T00:00:00Z"];
    let turns: Vec<String> = prefixes.iter().map(|prefix| long_turn(prefix)).collect();
    let turn_refs: Vec<(Author, Option<&str>, &str)> = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| (Author::User, Some(times[index]), turn.as_str()))
        .collect();
    seed_session(&mut store, Harness::Claude, "s1", Some(scope), &turn_refs);
    let settings = settings();
    let offers = part_offers();
    let judge_offers = crate::store::jobs::tests::offers(&[("fake", 150_000)]);
    store
        .job_tick(&settings, at("2026-12-06T00:00:00Z"))
        .unwrap();
    let bodies = [
        "the ck server port is 8000",
        "the ck server port is 9000",
        "the ck server port is 10000",
        "the port is 7878 again",
        "the port is still 7878",
    ];
    let outputs: Vec<String> = prefixes
        .iter()
        .enumerate()
        .map(|(index, prefix)| {
            extract_json(
                "s",
                json!([finding_json(
                    "fact",
                    "ck server port",
                    bodies[index],
                    json!([quote_json(index as i64, prefix, true)])
                )]),
            )
        })
        .collect();

    let mut step = extract_until_judge(
        &mut store,
        &settings,
        &offers,
        &judge_offers,
        at(T4),
        &outputs,
    );
    let mut rounds = 0;
    loop {
        assert_eq!(step.step, "judge");
        let batch = progress_at(&store, step.job).batch;
        let listed: Vec<usize> = batch.iter().map(|listed| listed.finding).collect();
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let decisions: Vec<Value> = match listed.as_slice() {
            [0, 1, 2, 3, 4] => (0..5)
                .map(|finding| {
                    decision_json(
                        finding,
                        "changed",
                        Some(&record_handle(&prompt, finding as i64)),
                    )
                })
                .collect(),
            [1, 2, 3, 4] => vec![
                decision_json(1, "changed", Some(&session_handle(&batch, 1, 0))),
                decision_json(2, "changed", Some(&session_handle(&batch, 2, 0))),
                decision_json(3, "changed", Some(&session_handle(&batch, 3, 0))),
                decision_json(4, "same", Some(&session_handle(&batch, 4, 0))),
            ],
            [2, 3, 4] => vec![
                decision_json(2, "changed", Some(&session_handle(&batch, 2, 1))),
                decision_json(3, "changed", Some(&session_handle(&batch, 3, 1))),
                decision_json(4, "same", Some(&session_handle(&batch, 4, 1))),
            ],
            [3, 4] => vec![
                decision_json(3, "changed", Some(&session_handle(&batch, 3, 2))),
                decision_json(4, "same", Some(&session_handle(&batch, 4, 2))),
            ],
            [4] => vec![decision_json(
                4,
                "same",
                Some(&session_handle(&batch, 4, 3)),
            )],
            other => panic!("unexpected judge batch {other:?}"),
        };
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!(decisions)),
            &settings,
            at(T4),
        );
        rounds += 1;
        if outcome.state == JobState::Done {
            break;
        }
        assert_eq!(outcome.state, JobState::Pending);
        step = claim_at(&mut store, &settings, &judge_offers, at(T4)).unwrap();
    }

    assert!(rounds > 3, "rounds: {rounds}");
    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
    let records = all_records(&store);
    assert_eq!(records.len(), 5);
    let current: Vec<&StoredRecord> = records
        .iter()
        .filter(|record| record.state.status == Status::Confirmed)
        .collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].state.content.body, "the port is 7878 again");
    let quotes = match &current[0].state.sources[0] {
        Source::Session { quotes, .. } => quotes.clone(),
        other => panic!("unexpected source {other:?}"),
    };
    assert_eq!(quotes.len(), 2);
    assert_eq!(quotes[1].text, "port7878b");
}

#[test]
fn record_changed_after_the_judge_claim_is_judged_again() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    let judge = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(judge.job, job);
    bump(&mut store, &record);
    let outcome = submit_at(
        &mut store,
        &judge,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(
        store.get_record(&record.id).unwrap().unwrap().state.status,
        Status::Unverified
    );

    let judge = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let batch = progress_at(&store, judge.job).batch;
    assert_eq!(batch[0].set[0].1, 2);
    let outcome = submit_at(
        &mut store,
        &judge,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(
        store.get_record(&record.id).unwrap().unwrap().state.status,
        Status::Outdated
    );
}

#[test]
fn new_similar_record_after_the_judge_claim_is_judged_again() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    let judge = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(judge.job, job);
    seed_record(
        &mut store,
        "ck server port",
        "port 9999",
        "github.com/acme/widgets",
        Status::Unverified,
        T2,
    );
    let outcome = submit_at(
        &mut store,
        &judge,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Pending);

    let judge = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let batch = progress_at(&store, judge.job).batch;
    assert_eq!(batch[0].set.len(), 2);
    // Both records share the title, so their order follows the clock.
    let handle = batch[0]
        .handles
        .iter()
        .find(|(_, target)| *target == Target::Record(record.id.clone()))
        .map(|(handle, _)| handle.clone())
        .unwrap();
    let outcome = submit_at(
        &mut store,
        &judge,
        &judge_json(json!([decision_json(0, "changed", Some(&handle))])),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(
        store.get_record(&record.id).unwrap().unwrap().state.status,
        Status::Outdated
    );
}

#[test]
fn decided_finding_whose_candidates_changed_before_apply_is_judged_again() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let turns: Vec<(Author, Option<&str>, String)> = (0..12)
        .map(|index| (Author::User, Some(T1), format!("quote{index:02} words")))
        .collect();
    let turn_refs: Vec<(Author, Option<&str>, &str)> = turns
        .iter()
        .map(|(author, time, text)| (*author, *time, text.as_str()))
        .collect();
    seed_session(&mut store, Harness::Claude, "s1", Some(scope), &turn_refs);
    let mut records = Vec::new();
    for index in 0..12 {
        records.push(seed_record(
            &mut store,
            &format!("Record{index:02}"),
            &format!("unique{index:02} {}", "-".repeat(190)),
            scope,
            Status::Unverified,
            T0,
        ));
    }
    let settings = settings();
    let max = EXTRACT_SYSTEM.chars().count() + 3_000;
    let offers = offers(&[("fake", max)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let findings: Vec<Value> = (0..12)
        .map(|index| {
            finding_json(
                "fact",
                &format!("Finding{index:02}"),
                &format!("unique{index:02} {}", ".".repeat(190)),
                json!([quote_json(index, &format!("quote{index:02} words"), false)]),
            )
        })
        .collect();
    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("s", json!(findings)),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    let decisions: Vec<Value> = batch
        .iter()
        .map(|listed| decision_json(listed.finding, "new", None))
        .collect();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!(decisions)),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Pending);

    bump(&mut store, &records[0]);
    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    let decisions: Vec<Value> = batch
        .iter()
        .map(|listed| decision_json(listed.finding, "new", None))
        .collect();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!(decisions)),
        &settings,
        at(T2),
    );
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    let batch = progress_at(&store, step.job).batch;
    assert!(batch.iter().any(|listed| listed.finding == 0), "{batch:?}");
}

#[test]
fn rejudge_limit_fails_the_job() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    for round in 0..4 {
        let step = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
        assert_eq!(step.job, job);
        bump(&mut store, &record);
        let outcome = submit_at(
            &mut store,
            &step,
            &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
            &settings,
            at(T2),
        );
        if round < 3 {
            assert_eq!(outcome.state, JobState::Pending, "round {round}");
        } else {
            assert_eq!(outcome.state, JobState::Failed, "round {round}");
        }
    }
    let row = job_row_of(&store, job);
    assert!(
        row.last_error
            .unwrap()
            .contains("candidate records kept changing")
    );
    let progress = progress_at(&store, job);
    assert!(progress.batch.is_empty(), "{:?}", progress.batch);
    assert_eq!(progress.rejudges, MAX_REJUDGES + 1);
}

fn exhaust_rejudges(store: &mut Store, record: &StoredRecord, now: Timestamp) {
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);
    for _ in 0..4 {
        let step = claim_at(store, &settings, &offers, now).unwrap();
        bump(store, record);
        submit_at(
            store,
            &step,
            &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
            &settings,
            now,
        );
    }
}

#[test]
fn rejudge_exhaustion_then_retry_succeeds() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    exhaust_rejudges(&mut store, &record, at(T2));
    assert_eq!(job_row_of(&store, job).state, JobState::Failed);

    store.retry_job(job, at(T3)).unwrap();
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Done);

    // The same through the automatic retry.
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    exhaust_rejudges(&mut store, &record, at(T2));
    let failed = job_row_of(&store, job);
    assert_eq!(failed.state, JobState::Failed);
    let retry_at: Timestamp = failed.retry_at.unwrap().parse().unwrap();
    store.job_tick(&settings, retry_at).unwrap();
    assert_eq!(job_row_of(&store, job).state, JobState::Pending);
    let step = claim_at(&mut store, &settings, &offers, retry_at).unwrap();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!([decision_json(0, "changed", Some("R1"))])),
        &settings,
        retry_at,
    );
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(job_row_of(&store, job).failures, 0);
}

#[test]
fn repeated_rejudge_exhaustion_backs_off() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    exhaust_rejudges(&mut store, &record, at(T2));
    let failed = job_row_of(&store, job);
    assert_eq!(failed.failures, 1);
    let retry_at: Timestamp = failed.retry_at.unwrap().parse().unwrap();
    store.job_tick(&settings(), retry_at).unwrap();

    exhaust_rejudges(&mut store, &record, at(T3));

    let row = job_row_of(&store, job);
    assert_eq!(row.state, JobState::Failed);
    assert_eq!(row.failures, 2);
    assert_eq!(
        row.retry_at.as_deref(),
        Some(
            (at(T3) + SignedDuration::from_secs(4 * 60))
                .to_string()
                .as_str()
        )
    );
}

#[test]
fn seeded_store_merge_outcomes() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    let alpha = seed_record(
        &mut store,
        "Alpha",
        "alpha old value",
        scope,
        Status::Confirmed,
        T0,
    );
    let beta = seed_record(
        &mut store,
        "Beta",
        "beta old value",
        scope,
        Status::Confirmed,
        T0,
    );
    let gamma = seed_record(
        &mut store,
        "Gamma",
        "gamma confirmed value",
        scope,
        Status::Confirmed,
        T0,
    );
    let delta = seed_record(
        &mut store,
        "Delta",
        "delta old value",
        scope,
        Status::Confirmed,
        T2,
    );
    let turn_texts = [
        "alpha mention",
        "beta mention",
        "gamma mention",
        "delta mention",
    ];
    let turns: Vec<(Author, Option<&str>, &str)> = turn_texts
        .iter()
        .map(|text| (Author::User, Some(T1), *text))
        .collect();
    seed_session(&mut store, Harness::Claude, "s1", Some(scope), &turns);
    let settings = settings();
    store.job_tick(&settings, at(T3)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T3)).unwrap();
    let output = extract_json(
        "s",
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
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T3));
    assert_eq!(outcome.step, "judge");

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T3)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let mut decisions = Vec::new();
    for item in prompt["findings"].as_array().unwrap() {
        let finding = item["finding"].as_i64().unwrap() as usize;
        let candidates = item["candidates"].as_array().unwrap();
        let title = match finding {
            1 => "Beta",
            2 => "Gamma",
            3 => "Delta",
            other => panic!("unexpected finding {other}"),
        };
        let handle = candidates
            .iter()
            .find(|candidate| candidate["title"] == title)
            .unwrap_or_else(|| panic!("no candidate titled {title}: {candidates:?}"))["record"]
            .as_str()
            .unwrap();
        decisions.push(decision_json(finding, "changed", Some(handle)));
    }
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!(decisions)),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Done);

    // Evidence: the record keeps its identity and gains a source.
    let alpha = store.get_record(&alpha.id).unwrap().unwrap();
    assert_eq!(alpha.state.status, Status::Confirmed);
    assert!(alpha.state.sources.len() >= 2);

    // Supersede: a closed window on the old record and a supersedes link.
    let beta = store.get_record(&beta.id).unwrap().unwrap();
    assert_eq!(beta.state.status, Status::Outdated);
    assert_eq!(beta.state.content.valid_until, Some(at(T1)));
    let records = all_records(&store);
    let beta_new = records
        .iter()
        .find(|record| record.state.content.body == "beta new value")
        .expect("the superseding record");
    assert_eq!(beta_new.state.status, Status::Confirmed);
    assert!(
        beta_new
            .state
            .links
            .iter()
            .any(|link| link.link_type == "supersedes" && link.target == beta.id)
    );

    // Conflict: both sides linked, neither outdated.
    let gamma = store.record_view(&gamma.id, None).unwrap().unwrap();
    assert_eq!(gamma.status, Status::Conflict);
    assert_eq!(gamma.conflict_with.len(), 1);
    let gamma_new = &records
        .iter()
        .find(|record| record.state.content.body == "gamma other value")
        .expect("the conflicting record");
    assert_eq!(gamma_new.state.status, Status::Conflict);
    assert!(
        gamma_new
            .state
            .links
            .iter()
            .any(|link| link.link_type == "conflicts_with" && link.target == gamma.id)
    );

    // An older session never supersedes.
    let delta = store.get_record(&delta.id).unwrap().unwrap();
    assert_eq!(delta.state.status, Status::Conflict);
    assert_ne!(delta.state.status, Status::Outdated);
    assert_eq!(records.len(), 7);
}

#[test]
fn turns_are_purged_30_days_after_their_extraction() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            user("turn zero"),
            user("turn one"),
            user("turn two"),
            user("turn three"),
        ],
    );
    let now = at("2026-12-08T00:00:00Z");
    let record = seed_record(
        &mut store,
        "Old fact",
        "turn zero",
        "global",
        Status::Confirmed,
        T0,
    );
    // Job 1 [0,2) done 31 days ago; job 2 [2,4) done yesterday.
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at, step,
                               progress, attempts, failures, stats, created_at, updated_at, finished_at)
             VALUES ('extraction', 'done', 1, 0, 2, ?1, 'extract', '{}', 1, 0, '{}', ?1, ?2, ?2)",
            params![T0, (now - SignedDuration::from_secs(31 * 24 * 3600)).to_string()],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at, step,
                               progress, attempts, failures, stats, created_at, updated_at, finished_at)
             VALUES ('extraction', 'done', 1, 2, 4, ?1, 'extract', '{}', 1, 0, '{}', ?1, ?2, ?2)",
            params![T0, (now - SignedDuration::from_secs(24 * 3600)).to_string()],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO session_summaries (session_seq, summary, through_turn, record_ids, job_id, updated_at)
             VALUES (1, 'kept summary', 4, ?1, 2, ?2)",
            params![serde_json::to_string(&vec![record.id.clone()]).unwrap(), T0],
        )
        .unwrap();
    store
        .conn
        .execute("UPDATE sessions SET extracted_turns = 4", [])
        .unwrap();

    let report = store.job_tick(&settings(), now).unwrap();

    assert_eq!(report.purged_turns, 2);
    let turns = store
        .session_turns(Harness::Claude, "s1", 0)
        .unwrap()
        .unwrap();
    assert_eq!(
        turns.iter().map(|turn| turn.seq).collect::<Vec<_>>(),
        vec![2, 3]
    );
    let kept = store.get_record(&record.id).unwrap().unwrap();
    assert!(matches!(&kept.state.sources[0], Source::Owner { .. }));
    assert_eq!(
        store
            .session_summary(Harness::Claude, "s1")
            .unwrap()
            .unwrap()
            .summary,
        "kept summary"
    );
    let purged: Option<String> = store
        .conn
        .query_row("SELECT turns_purged_at FROM jobs WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(purged.is_some());
    let second: Option<String> = store
        .conn
        .query_row("SELECT turns_purged_at FROM jobs WHERE id = 2", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(second.is_none());
}

#[test]
fn purge_keeps_turn_numbering() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            user("turn zero"),
            user("turn one"),
            user("turn two"),
            user("turn three"),
        ],
    );
    let now = at("2026-12-08T00:00:00Z");
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at, step,
                               progress, attempts, failures, stats, created_at, updated_at, finished_at)
             VALUES ('extraction', 'done', 1, 0, 2, ?1, 'extract', '{}', 1, 0, '{}', ?1, ?2, ?2)",
            params![T0, (now - SignedDuration::from_secs(31 * 24 * 3600)).to_string()],
        )
        .unwrap();
    store
        .conn
        .execute("UPDATE sessions SET extracted_turns = 4", [])
        .unwrap();

    store.job_tick(&settings(), now).unwrap();

    let response = store
        .append_turns(
            "laptop",
            &SessionMeta {
                harness: Harness::Claude,
                native_id: "s1".to_string(),
                parent: None,
                cwd: "/work/s1".to_string(),
                repo: None,
                started_at: at(T0),
            },
            4,
            &[Turn {
                author: Author::User,
                at: Some(at(T1)),
                text: "five".to_string(),
            }],
            at(T1),
        )
        .unwrap();
    assert_eq!(response.turn_count, 5);
    assert_eq!(response.accepted, 1);
}
fn seed_touched(store: &mut Store, harness: Harness, id: &str, touched: &[&str]) {
    let turns = store.session_turns(harness, id, 0).unwrap().unwrap().len() as i64;
    let meta = SessionMeta {
        harness,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: None,
        started_at: at(T0),
    };
    let touched: Vec<String> = touched.iter().map(|repo| repo.to_string()).collect();
    store
        .append_upload("laptop", &meta, turns, &[], &touched, at(T1))
        .unwrap();
}

#[test]
fn offered_list_is_session_repo_then_first_accepted() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/own"),
        &[user("hello")],
    );
    let first: Vec<String> = (0..20)
        .map(|index| format!("github.com/acme/f{index:02}"))
        .collect();
    let second: Vec<String> = (0..20)
        .map(|index| format!("github.com/acme/s{index:02}"))
        .collect();
    let first_refs: Vec<&str> = first.iter().map(String::as_str).collect();
    let second_refs: Vec<&str> = second.iter().map(String::as_str).collect();
    seed_touched(&mut store, Harness::Claude, "s1", &first_refs);
    seed_touched(&mut store, Harness::Claude, "s1", &second_refs);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();

    let mut want = vec!["github.com/acme/own".to_string()];
    want.extend(first[..19].iter().cloned());
    assert_eq!(prompt["session"]["repos"], json!(want));
}

#[test]
fn scoped_titles_come_from_earlier_parts_and_completed_jobs() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/own"),
        &[user("hello")],
    );
    let mut progress = Progress::start(0);
    progress.findings.push(Finding {
        content: crate::model::RecordContent {
            kind: "fact".to_string(),
            title: "Deploy day".to_string(),
            body: "body".to_string(),
            aliases: Vec::new(),
            scope: "github.com/acme/a".to_string(),
            valid_from: None,
            valid_until: None,
        },
        links: Vec::new(),
        quotes: Vec::new(),
        confirmed: false,
    });
    let in_b = seed_record(
        &mut store,
        "Deploy day",
        "A body.",
        "github.com/acme/b",
        Status::Confirmed,
        T1,
    );
    let in_global = seed_record(
        &mut store,
        "Deploy day",
        "A body.",
        "global",
        Status::Confirmed,
        T1,
    );
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at, step,
                               progress, attempts, failures, stats, created_at, updated_at, finished_at)
             VALUES ('extraction', 'done', 1, 0, 1, ?1, 'extract', '{}', 1, 0, '{}', ?1, ?1, ?1)",
            params![T1],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO session_summaries (session_seq, summary, through_turn, record_ids, job_id, updated_at)
             VALUES (1, 'earlier', 1, ?1, 1, ?2)",
            params![
                serde_json::to_string(&vec![in_b.id.clone(), in_global.id.clone()]).unwrap(),
                T1
            ],
        )
        .unwrap();

    let titles = claim_titles(&store.conn, 1, &progress).unwrap();

    let scope = |scope: &str| KnownTitle {
        title: "Deploy day".to_string(),
        scope: scope.to_string(),
    };
    assert_eq!(
        titles,
        vec![
            scope("github.com/acme/a"),
            scope("global"),
            scope("github.com/acme/b")
        ]
    );
}

#[test]
fn claim_fits_twenty_ordinary_identities_and_advances() {
    let mut store = Store::open_in_memory().unwrap();
    let big = "a".repeat(20_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/own"),
        &[
            (Author::User, Some(T1), big.as_str()),
            (Author::User, Some(T1), big.as_str()),
        ],
    );
    let repos: Vec<String> = (0..20)
        .map(|index| format!("github.com/acme/{}{index:02}", "a".repeat(285)))
        .collect();
    let refs: Vec<&str> = repos.iter().map(String::as_str).collect();
    seed_touched(&mut store, Harness::Claude, "s1", &refs);
    assert_eq!(
        store.touched_repos(Harness::Claude, "s1").unwrap().len(),
        20
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(step.step, "extract");
    let total = step.system.chars().count() + step.prompt.chars().count();
    assert!(total <= 32_000, "{total}");
    assert_eq!(prompt["session"]["repos"].as_array().unwrap().len(), 20);
    let first = prompt["turns"][0]["turn"].as_i64().unwrap();

    store
        .submit_step(
            step.job,
            &step.lease,
            &extract_json("summary", json!([])),
            &settings,
            at(T3),
        )
        .unwrap();
    let progress_text: String = store
        .conn
        .query_row(
            "SELECT progress FROM jobs WHERE id = ?1",
            [step.job],
            |row| row.get(0),
        )
        .unwrap();
    let progress: Value = serde_json::from_str(&progress_text).unwrap();
    assert!(progress["next_turn"].as_i64().unwrap() > first);
}

#[test]
fn claim_shortens_control_character_identities_and_advances() {
    let mut store = Store::open_in_memory().unwrap();
    let big = "a".repeat(20_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/own"),
        &[
            (Author::User, Some(T1), big.as_str()),
            (Author::User, Some(T1), big.as_str()),
        ],
    );
    let repos: Vec<String> = (0..20)
        .map(|index| format!("github.com/{}-{index:02}", "\u{1}".repeat(280)))
        .collect();
    let refs: Vec<&str> = repos.iter().map(String::as_str).collect();
    seed_touched(&mut store, Harness::Claude, "s1", &refs);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    let offered = prompt["session"]["repos"].as_array().unwrap().len();
    assert!(offered > 0 && offered < 20, "{offered}");
    assert!(step.system.chars().count() + step.prompt.chars().count() <= 32_000);
    let first = prompt["turns"][0]["turn"].as_i64().unwrap();
    store
        .submit_step(
            step.job,
            &step.lease,
            &extract_json("summary", json!([])),
            &settings,
            at(T3),
        )
        .unwrap();
    let progress_text: String = store
        .conn
        .query_row(
            "SELECT progress FROM jobs WHERE id = ?1",
            [step.job],
            |row| row.get(0),
        )
        .unwrap();
    let progress: Value = serde_json::from_str(&progress_text).unwrap();
    assert!(
        progress["next_turn"].as_i64().unwrap() > first
            || progress["next_char"].as_u64().unwrap() > 0
    );
}

#[test]
fn metadata_only_upload_keeps_the_settle() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session_at(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/own"),
        &[user("one")],
        at(T1),
    );
    let meta = SessionMeta {
        harness: Harness::Claude,
        native_id: "s1".to_string(),
        parent: None,
        cwd: "/work/s1".to_string(),
        repo: None,
        started_at: at(T1),
    };
    store
        .append_upload(
            "laptop",
            &meta,
            1,
            &[],
            &["github.com/acme/other".to_string()],
            at("2026-12-01T10:29:00Z"),
        )
        .unwrap();
    let settings = JobSettings {
        settle_minutes: 30,
        ..settings()
    };
    let report = store
        .job_tick(&settings, "2026-12-01T10:30:00Z".parse().unwrap())
        .unwrap();

    assert_eq!(report.enqueued, 1);
}

fn record_scopes(store: &Store) -> Vec<String> {
    let mut statement = store
        .conn
        .prepare("SELECT scope FROM records ORDER BY seq")
        .unwrap();

    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn submission_uses_the_offered_list_of_its_step() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("hello")]);
    seed_touched(&mut store, Harness::Claude, "s1", &["github.com/acme/a"]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(prompt["session"]["repos"], json!(["github.com/acme/a"]));

    seed_touched(&mut store, Harness::Claude, "s1", &["github.com/acme/b"]);
    let finding = finding_json(
        "fact",
        "Deploy day",
        "on Mondays",
        json!([quote_json(0, "hello", true)]),
    );
    let mut finding = finding;
    finding["repo"] = json!("github.com/acme/b");
    store
        .submit_step(
            step.job,
            &step.lease,
            &extract_json("summary", json!([finding])),
            &settings,
            at(T3),
        )
        .unwrap();

    assert_eq!(record_scopes(&store), vec!["github.com/acme/a"]);
}

#[test]
fn disabled_session_honors_explicit_global() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some("github.com/acme/w"),
        &[user("hello")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T2)).unwrap();
    assert_eq!(step.system, EXTRACT_SYSTEM);
    let text: String = store
        .conn
        .query_row(
            "SELECT progress FROM jobs WHERE id = ?1",
            [step.job],
            |row| row.get(0),
        )
        .unwrap();
    let progress: Value = serde_json::from_str(&text).unwrap();
    assert!(progress.get("offered").is_none(), "{progress}");

    let mut explicit = finding_json(
        "fact",
        "Global fact",
        "b1",
        json!([quote_json(0, "hello", true)]),
    );
    explicit["repo"] = json!("global");
    let mut unoffered = finding_json(
        "fact",
        "Other fact",
        "b2",
        json!([quote_json(0, "hello", true)]),
    );
    unoffered["repo"] = json!("github.com/acme/other");
    let missing = finding_json(
        "fact",
        "Session fact",
        "b3",
        json!([quote_json(0, "hello", true)]),
    );
    let outcome = store
        .submit_step(
            step.job,
            &step.lease,
            &extract_json("summary", json!([explicit, unoffered, missing])),
            &settings,
            at(T3),
        )
        .unwrap();
    assert_ne!(outcome.state, JobState::Failed, "{}", outcome.message);
    while let Some(next) = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T4)) {
        if next.step != "judge" {
            break;
        }
        let prompt: Value = serde_json::from_str(&next.prompt).unwrap();
        let decisions: Vec<Value> = prompt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(
                |finding| json!({"finding": finding["finding"], "relation": "new", "record": null}),
            )
            .collect();
        store
            .submit_step(
                next.job,
                &next.lease,
                &json!({"decisions": decisions}).to_string(),
                &settings,
                at(T4),
            )
            .unwrap();
    }

    assert_eq!(
        record_scopes(&store),
        vec![
            "global".to_string(),
            "github.com/acme/w".to_string(),
            "github.com/acme/w".to_string(),
        ]
    );
}

fn scoped_finding(title: &str, body: &str, scope: &str) -> Finding {
    Finding {
        content: crate::model::RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: scope.to_string(),
            valid_from: None,
            valid_until: None,
        },
        links: Vec::new(),
        quotes: Vec::new(),
        confirmed: false,
    }
}

#[test]
fn findings_match_only_records_of_their_scope() {
    let mut store = Store::open_in_memory().unwrap();
    let mut ids = Vec::new();
    for scope in ["github.com/acme/a", "github.com/acme/b", "global"] {
        let record = seed_record(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            scope,
            Status::Confirmed,
            T1,
        );
        ids.push(record.id);
    }
    let mut progress = Progress::start(0);
    for scope in ["github.com/acme/a", "github.com/acme/b", "global"] {
        progress.findings.push(scoped_finding(
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            scope,
        ));
        progress.decided.push(None);
        progress.judged_against.push(None);
        progress.judged_earlier.push(None);
    }

    decide(&store.conn, None, &mut progress).unwrap();

    for (index, id) in ids.iter().enumerate() {
        assert_eq!(
            progress.decided[index],
            Some(Decision::Same(Target::Record(id.clone()))),
            "{index}"
        );
    }
}

#[test]
fn final_check_ignores_new_records_of_other_scopes() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("hello")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let row = load_job(&store.conn, 1).unwrap().unwrap();
    let session = load_session(&store.conn, row.session_seq.unwrap())
        .unwrap()
        .unwrap();
    let mut progress = Progress::start(0);
    progress.findings.push(scoped_finding(
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
        "github.com/acme/a",
    ));
    progress.decided.push(None);
    progress.judged_against.push(None);
    progress.judged_earlier.push(None);
    decide(&store.conn, None, &mut progress).unwrap();
    assert_eq!(progress.decided, vec![Some(Decision::New)]);

    seed_record(
        &mut store,
        "Deploy day is Monday",
        "Production deploys happen on Monday.",
        "global",
        Status::Confirmed,
        T1,
    );
    let outcome = final_check(&store.conn, None, &row, &mut progress, &session, at(T3)).unwrap();

    assert!(matches!(outcome, CheckOutcome::Done { .. }));
    assert_eq!(progress.rejudges, 0);
    assert_eq!(progress.decided, vec![Some(Decision::New)]);
}

#[test]
fn judge_candidates_stay_in_scope() {
    let store = Store::open_in_memory().unwrap();
    let mut progress = Progress::start(0);
    progress.findings.push(scoped_finding(
        "Deploy day is Monday",
        "",
        "github.com/acme/a",
    ));
    progress.findings.push(scoped_finding(
        "Deploy day is Monday",
        "",
        "github.com/acme/b",
    ));
    progress.findings.push(scoped_finding(
        "Deploy day for widgets is Friday",
        "",
        "github.com/acme/a",
    ));
    for _ in 0..3 {
        progress.decided.push(None);
        progress.judged_against.push(None);
        progress.judged_earlier.push(None);
    }
    fill_job_findings(&store.conn, None, &progress.findings).unwrap();
    progress.retarget.insert(
        2,
        crate::extract::Retarget {
            excluded: Vec::new(),
            offer: vec![1],
        },
    );

    let undecided = [1, 2];
    let built = JudgeItems::new(&store.conn, None, &progress, &undecided)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    let second: Vec<&str> = built[0].handles.iter().map(|(h, _)| h.as_str()).collect();
    assert!(second.is_empty(), "{second:?}");
    let third: Vec<&str> = built[1].handles.iter().map(|(h, _)| h.as_str()).collect();
    assert!(
        built[1]
            .handles
            .iter()
            .all(|(_, target)| *target != Target::Finding(1)),
        "{third:?}"
    );
}

#[test]
fn same_title_in_three_scopes_makes_three_records() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("hello")]);
    seed_touched(
        &mut store,
        Harness::Claude,
        "s1",
        &["github.com/acme/a", "github.com/acme/b"],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T2)).unwrap();
    let mut findings = Vec::new();
    for scope in ["github.com/acme/a", "github.com/acme/b", "global"] {
        let mut finding = finding_json(
            "fact",
            "Deploy day",
            "on Mondays",
            json!([quote_json(0, "hello", true)]),
        );
        finding["repo"] = json!(scope);
        findings.push(finding);
    }
    let mut outcome = store
        .submit_step(
            step.job,
            &step.lease,
            &extract_json("s", json!(findings)),
            &settings,
            at(T3),
        )
        .unwrap();
    let mut now = at(T3);
    while outcome.state != JobState::Done {
        now += jiff::SignedDuration::from_secs(1);
        let Some(next) = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), now) else {
            break;
        };
        if next.step != "judge" {
            break;
        }
        let prompt: Value = serde_json::from_str(&next.prompt).unwrap();
        let decisions: Vec<Value> = prompt["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(
                |finding| json!({"finding": finding["finding"], "relation": "new", "record": null}),
            )
            .collect();
        outcome = store
            .submit_step(
                next.job,
                &next.lease,
                &json!({"decisions": decisions}).to_string(),
                &settings,
                now,
            )
            .unwrap();
    }

    let mut scopes = record_scopes(&store);
    scopes.sort();
    assert_eq!(
        scopes,
        vec![
            "github.com/acme/a".to_string(),
            "github.com/acme/b".to_string(),
            "global".to_string(),
        ]
    );
}

fn tokens(input: u64, cached: u64, output: u64) -> Option<crate::api::TokenUsage> {
    Some(crate::api::TokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        output_tokens: output,
    })
}

fn result_of(
    step: &ClaimedStep,
    output: &str,
    usage: Option<crate::api::TokenUsage>,
) -> crate::api::StepResult {
    crate::api::StepResult {
        lease: step.lease.clone(),
        output: output.to_string(),
        usage,
        answered: Some(true),
    }
}

fn failure_of(
    step: &ClaimedStep,
    error: &str,
    usage: Option<crate::api::TokenUsage>,
    kind: Option<crate::api::FailureKind>,
    answered: Option<bool>,
) -> crate::api::StepFailure {
    crate::api::StepFailure {
        lease: step.lease.clone(),
        error: error.to_string(),
        usage,
        kind,
        answered,
    }
}

fn stats_tokens(store: &Store, job: i64) -> (i64, i64, i64) {
    let stats = job_stats(store, job);

    (
        stats["input_tokens"].as_i64().unwrap(),
        stats["cached_input_tokens"].as_i64().unwrap(),
        stats["output_tokens"].as_i64().unwrap(),
    )
}

#[test]
fn usage_from_two_steps_lands_in_done_stats() {
    let mut store = Store::open_in_memory().unwrap();
    let scope = "github.com/acme/widgets";
    seed_record(
        &mut store,
        "ck server port",
        "The ck server listens on port 7878.",
        scope,
        Status::Confirmed,
        T0,
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        Some(scope),
        &[user("We decided the ck server listens on port 8000.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "ck server port",
            "The ck server listens on port 8000.",
            json!([quote_json(0, "the ck server listens on port 8000", true)])
        )]),
    );
    let outcome = store
        .submit_result(
            step.job,
            &result_of(&step, &output, tokens(1000, 600, 200)),
            &settings,
            at(T2),
        )
        .unwrap();
    assert_eq!(outcome.step, "judge");
    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let answer = judge_json(json!([decision_json(0, "changed", Some("R1"))]));

    let outcome = store
        .submit_result(
            judge.job,
            &result_of(&judge, &answer, tokens(1000, 600, 200)),
            &settings,
            at(T2),
        )
        .unwrap();

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(stats_tokens(&store, step.job), (2000, 1200, 400));
}

#[test]
fn report_without_usage_adds_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    let (_, job) = judge_case(&mut store);
    let row = job_row_of(&store, job);
    assert_eq!(row.state, JobState::Pending);
    let progress: Value = serde_json::from_str(&row.progress).unwrap();
    assert!(progress.get("usage").is_none(), "{progress}");

    let settings = settings();
    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let answer = judge_json(json!([decision_json(0, "new", None)]));
    let outcome = store
        .submit_result(
            judge.job,
            &result_of(&judge, &answer, None),
            &settings,
            at(T2),
        )
        .unwrap();

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(stats_tokens(&store, job), (0, 0, 0));
}

#[test]
fn usage_counts_for_rejected_answers() {
    let oversized = "a".repeat(MAX_STEP_OUTPUT + 1);
    let no_summary = json!({"findings": []}).to_string();
    for output in [oversized.as_str(), "not json at all", no_summary.as_str()] {
        let mut store = Store::open_in_memory().unwrap();
        seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
        let settings = settings();
        store.job_tick(&settings, at(T2)).unwrap();
        let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

        let outcome = store
            .submit_result(
                step.job,
                &result_of(&step, output, tokens(1000, 600, 200)),
                &settings,
                at(T2),
            )
            .unwrap();

        assert_eq!(outcome.state, JobState::Failed);
        assert_eq!(
            progress_at(&store, step.job).usage,
            tokens(1000, 600, 200).unwrap()
        );
    }

    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let outcome = store
        .fail_report(
            step.job,
            &failure_of(
                &step,
                "provider fake: output truncated (finish_reason length)",
                tokens(1000, 600, 200),
                Some(crate::api::FailureKind::Truncated),
                Some(true),
            ),
            &settings,
            at(T2),
        )
        .unwrap();
    assert_eq!(outcome.state, JobState::Failed);
    assert_eq!(
        progress_at(&store, step.job).usage,
        tokens(1000, 600, 200).unwrap()
    );
}

#[test]
fn stale_lease_report_adds_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let first = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(121))
        .unwrap();

    let submitted = store.submit_result(
        first.job,
        &result_of(
            &first,
            &extract_json("s", json!([])),
            tokens(1000, 600, 200),
        ),
        &settings,
        at(T2),
    );
    let failed = store.fail_report(
        first.job,
        &failure_of(&first, "boom", tokens(1000, 600, 200), None, Some(true)),
        &settings,
        at(T2),
    );

    assert!(
        matches!(submitted, Err(StoreError::LeaseLost(_))),
        "{submitted:?}"
    );
    assert!(
        matches!(failed, Err(StoreError::LeaseLost(_))),
        "{failed:?}"
    );
    assert!(progress_at(&store, first.job).usage.is_zero());
}

#[test]
fn resent_result_adds_once() {
    let mut store = Store::open_in_memory().unwrap();
    let first = long_turn("first");
    let second = long_turn("second");
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            (Author::User, Some(T1), first.as_str()),
            (Author::User, Some(T1), second.as_str()),
        ],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &part_offers(), at(T2)).unwrap();
    let result = result_of(&step, &extract_json("s", json!([])), tokens(1000, 600, 200));

    let first = store.submit_result(step.job, &result, &settings, at(T2));
    let second = store.submit_result(step.job, &result, &settings, at(T2));

    assert_eq!(first.unwrap().state, JobState::Pending);
    assert!(
        matches!(second, Err(StoreError::LeaseLost(_))),
        "{second:?}"
    );
    assert_eq!(
        progress_at(&store, step.job).usage,
        tokens(1000, 600, 200).unwrap()
    );
}

#[test]
fn failed_and_retried_job_keeps_its_counts() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    let mut now = at(T2);
    store.job_tick(&settings, now).unwrap();
    let mut job = 0;
    for _ in 0..6 {
        let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), now).unwrap();
        job = step.job;
        store
            .fail_report(
                step.job,
                &failure_of(
                    &step,
                    "provider down",
                    tokens(100, 10, 1),
                    None,
                    Some(false),
                ),
                &settings,
                now,
            )
            .unwrap();
        now += SignedDuration::from_secs(60 * 60 * 5);
        store.job_tick(&settings, now).unwrap();
    }
    let row = job_row_of(&store, job);
    assert_eq!(row.state, JobState::Failed);
    assert_eq!(row.retry_at, None);
    store.retry_job(job, now).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), now).unwrap();

    let outcome = store
        .submit_result(
            step.job,
            &result_of(&step, &extract_json("s", json!([])), tokens(100, 10, 1)),
            &settings,
            now,
        )
        .unwrap();

    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(stats_tokens(&store, job), (700, 70, 7));
}

#[test]
fn old_progress_loads_with_zero_usage() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let progress = progress_at(&store, 1);

    assert!(progress.usage.is_zero());
    assert!(!job_row_of(&store, 1).progress.contains("usage"));
}

#[test]
fn jobs_status_sums_tokens_over_done_and_unfinished() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    seed_session(&mut store, Harness::Claude, "s2", None, &[user("two")]);
    seed_session(&mut store, Harness::Claude, "s3", None, &[user("three")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let done = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .submit_result(
            done.job,
            &result_of(&done, &extract_json("s", json!([])), tokens(1000, 600, 200)),
            &settings,
            at(T2),
        )
        .unwrap();
    let failed = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .fail_report(
            failed.job,
            &failure_of(&failed, "boom", tokens(2000, 1200, 400), None, Some(true)),
            &settings,
            at(T2),
        )
        .unwrap();
    // A job done before token counts has no token keys in its stats.
    let old = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    submit_at(
        &mut store,
        &old,
        &extract_json("s", json!([])),
        &settings,
        at(T2),
    );
    store
        .conn
        .execute(
            "UPDATE jobs SET stats = json_remove(stats, '$.input_tokens',
             '$.cached_input_tokens', '$.output_tokens') WHERE id = ?1",
            [old.job],
        )
        .unwrap();

    let status = store.jobs_status(&settings, at(T2)).unwrap();

    assert_eq!(status.tokens, tokens(3000, 1800, 600).unwrap());
}

#[test]
fn huge_reported_token_counts_keep_the_status_working() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    seed_session(&mut store, Harness::Claude, "s2", None, &[user("two")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    for _ in 0..2 {
        let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
        store
            .submit_result(
                step.job,
                &result_of(
                    &step,
                    &extract_json("s", json!([])),
                    tokens(u64::MAX, u64::MAX, 1),
                ),
                &settings,
                at(T2),
            )
            .unwrap();
    }

    let status = store.jobs_status(&settings, at(T2)).unwrap();

    assert!(status.tokens.input_tokens >= i64::MAX as u64);
    assert!(status.tokens.cached_input_tokens >= i64::MAX as u64);
    assert_eq!(status.tokens.output_tokens, 2);
}

fn out_of_credit(step: &ClaimedStep) -> crate::api::StepFailure {
    failure_of(
        step,
        "provider fake: HTTP 402: Insufficient Balance",
        None,
        Some(crate::api::FailureKind::OutOfCredit),
        Some(false),
    )
}

fn minutes_after(time: &str, minutes: i64) -> Timestamp {
    at(time) + SignedDuration::from_mins(minutes)
}

fn assert_out_of_credit_keeps_the_job(store: &mut Store, step: &ClaimedStep) {
    let before = job_row_of(store, step.job);
    let progress_before = progress_at(store, step.job);
    let events = failure_events(store);

    let outcome = store
        .fail_report(step.job, &out_of_credit(step), &settings(), at(T2))
        .unwrap();

    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, before.step);
    assert!(
        outcome
            .message
            .contains("out of credit or at its usage limit"),
        "{}",
        outcome.message
    );
    let row = job_row_of(store, step.job);
    assert_eq!(row.state, JobState::Pending);
    assert_eq!(row.step, before.step);
    assert_eq!(row.failures, before.failures);
    assert_eq!(row.retry_at, before.retry_at);
    assert_eq!(row.last_error, before.last_error);
    assert_eq!(row.lease, None);
    assert_eq!(progress_at(store, step.job), progress_before);
    assert_eq!(failure_events(store), events);
}

#[test]
fn out_of_credit_returns_the_job_to_pending_without_a_failure() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(step.step, "extract");
    assert_out_of_credit_keeps_the_job(&mut store, &step);

    let mut store = Store::open_in_memory().unwrap();
    judge_case(&mut store);
    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(judge.step, "judge");
    assert_out_of_credit_keeps_the_job(&mut store, &judge);
}

fn seed_correction(store: &mut Store) {
    let record = seed_record(
        store,
        "ck server port",
        "port 7878",
        "global",
        Status::Unverified,
        T0,
    );
    let request = crate::store::corrections::CorrectionRequest {
        record: record.id.clone(),
        base_version: record.version,
        base_fingerprint: None,
        marks: crate::correct::MarkRequest::Lines {
            title: false,
            lines: vec![1],
        },
        note: "this line is wrong".to_string(),
        origin: crate::correct::Origin::Owner,
    };
    store.enqueue_correction(&request, at(T2)).unwrap();
}

#[test]
fn paused_provider_is_not_claimed_for_any_job_type() {
    for correction_route in ["spare", "fake"] {
        let mut store = Store::open_in_memory().unwrap();
        seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
        let settings = JobSettings {
            routes: BTreeMap::from([
                ("extraction".to_string(), "fake".to_string()),
                ("correction".to_string(), correction_route.to_string()),
            ]),
            ..settings()
        };
        let both = offers(&[("fake", 150_000), ("spare", 150_000)]);
        store.job_tick(&settings, at(T2)).unwrap();
        let step = claim_at(&mut store, &settings, &both, at(T2)).unwrap();
        store
            .fail_report(step.job, &out_of_credit(&step), &settings, at(T2))
            .unwrap();
        seed_correction(&mut store);

        let during = minutes_after(T2, 4);
        if correction_route == "spare" {
            let correction = claim_at(&mut store, &settings, &both, during).unwrap();
            assert_eq!(correction.job_type, "correction");
            assert_eq!(correction.provider, "spare");
        }
        assert!(claim_at(&mut store, &settings, &both, during).is_none());

        let after = minutes_after(T2, 5);
        let next = claim_at(&mut store, &settings, &both, after).unwrap();
        assert_eq!(next.provider, "fake");
        if correction_route == "spare" {
            assert_eq!(next.job, step.job);
        } else {
            assert_eq!(next.job_type, "correction");
        }
    }
}

#[test]
fn stale_lease_out_of_credit_changes_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    store
        .job_tick(&settings, at(T2) + SignedDuration::from_secs(121))
        .unwrap();
    let before = job_row_of(&store, step.job);

    let result = store.fail_report(step.job, &out_of_credit(&step), &settings, at(T2));

    assert!(
        matches!(result, Err(StoreError::LeaseLost(_))),
        "{result:?}"
    );
    let row = job_row_of(&store, step.job);
    assert_eq!(row.state, before.state);
    assert_eq!(row.progress, before.progress);
    assert_eq!(row.updated_at, before.updated_at);
    let status = store.jobs_status(&settings, at(T2)).unwrap();
    assert!(status.paused_providers.is_empty());
}

fn seed_sessions(store: &mut Store, count: usize) {
    for index in 0..count {
        seed_session(
            store,
            Harness::Claude,
            &format!("s{index}"),
            None,
            &[user("one")],
        );
    }
}

fn next_try(store: &Store) -> Option<Timestamp> {
    let status = store.jobs_status(&settings(), at(T2)).unwrap();

    status
        .paused_providers
        .iter()
        .find(|view| view.provider == "fake")
        .map(|view| view.next_try_at)
}

#[test]
fn pause_timing_follows_r13() {
    let mut store = Store::open_in_memory().unwrap();
    seed_sessions(&mut store, 6);
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let early: Vec<ClaimedStep> = (0..4)
        .map(|_| claim_at(&mut store, &settings, &fake, at(T2)).unwrap())
        .collect();

    // Three 402s from steps claimed before the pause start it once.
    for (index, step) in early[..3].iter().enumerate() {
        let now = minutes_after(T2, 1 + index as i64);
        store
            .fail_report(step.job, &out_of_credit(step), &settings, now)
            .unwrap();
    }
    assert_eq!(next_try(&store), Some(minutes_after(T2, 6)));
    // A late success from a step claimed before the pause keeps it.
    store
        .submit_result(
            early[3].job,
            &result_of(&early[3], &extract_json("s", json!([])), None),
            &settings,
            minutes_after(T2, 4),
        )
        .unwrap();
    assert_eq!(next_try(&store), Some(minutes_after(T2, 6)));
    assert!(claim_at(&mut store, &settings, &fake, minutes_after(T2, 5)).is_none());

    // Each 402 from a step claimed after the wait waits longer.
    let mut now = minutes_after(T2, 6);
    for wait in [10, 20, 40, 60, 60] {
        let step = claim_at(&mut store, &settings, &fake, now).unwrap();
        store
            .fail_report(step.job, &out_of_credit(&step), &settings, now)
            .unwrap();
        assert_eq!(
            next_try(&store),
            Some(now + SignedDuration::from_mins(wait))
        );
        assert!(
            claim_at(
                &mut store,
                &settings,
                &fake,
                now + SignedDuration::from_mins(wait - 1)
            )
            .is_none()
        );
        now += SignedDuration::from_mins(wait);
    }

    // A success after the wait clears the pause; the next 402 waits 5 minutes.
    let step = claim_at(&mut store, &settings, &fake, now).unwrap();
    store
        .submit_result(
            step.job,
            &result_of(&step, &extract_json("s", json!([])), None),
            &settings,
            now,
        )
        .unwrap();
    assert_eq!(next_try(&store), None);
    let step = claim_at(&mut store, &settings, &fake, now).unwrap();
    store
        .fail_report(step.job, &out_of_credit(&step), &settings, now)
        .unwrap();
    assert_eq!(next_try(&store), Some(now + SignedDuration::from_mins(5)));

    // An HTTP 200 with empty content clears it too.
    now += SignedDuration::from_mins(5);
    let step = claim_at(&mut store, &settings, &fake, now).unwrap();
    store
        .fail_report(
            step.job,
            &failure_of(
                &step,
                "provider fake: empty response",
                None,
                None,
                Some(true),
            ),
            &settings,
            now,
        )
        .unwrap();
    assert_eq!(next_try(&store), None);

    // A timeout does not.
    let step = claim_at(&mut store, &settings, &fake, now).unwrap();
    store
        .fail_report(step.job, &out_of_credit(&step), &settings, now)
        .unwrap();
    let paused_until = now + SignedDuration::from_mins(5);
    now = paused_until;
    let step = claim_at(&mut store, &settings, &fake, now).unwrap();
    store
        .fail_report(
            step.job,
            &failure_of(
                &step,
                "provider fake: timed out after 60 s",
                None,
                None,
                Some(false),
            ),
            &settings,
            now,
        )
        .unwrap();
    assert_eq!(next_try(&store), Some(paused_until));
}

#[test]
fn old_worker_402_is_an_ordinary_failure() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let events = failure_events(&store);

    let outcome = store
        .fail_step(
            step.job,
            &step.lease,
            "provider fake: HTTP 402: Insufficient Balance",
            &settings,
            at(T2),
        )
        .unwrap();

    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 1);
    assert_eq!(row.retry_at.as_deref(), Some("2026-12-02T00:01:00Z"));
    assert_eq!(failure_events(&store), events + 1);
    assert_eq!(next_try(&store), None);
}

#[test]
fn jobs_status_lists_a_paused_provider() {
    let mut store = Store::open_in_memory().unwrap();
    seed_sessions(&mut store, 2);
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &fake, at(T2)).unwrap();
    store
        .fail_report(step.job, &out_of_credit(&step), &settings, at(T2))
        .unwrap();

    let status = store.jobs_status(&settings, at(T2)).unwrap();

    assert_eq!(status.paused_providers.len(), 1);
    let view = &status.paused_providers[0];
    assert_eq!(view.provider, "fake");
    assert_eq!(view.reason, "out_of_credit");
    assert_eq!(view.since, at(T2));
    assert_eq!(view.next_try_at, minutes_after(T2, 5));

    let later = minutes_after(T2, 5);
    let step = claim_at(&mut store, &settings, &fake, later).unwrap();
    store
        .submit_result(
            step.job,
            &result_of(&step, &extract_json("s", json!([])), None),
            &settings,
            later,
        )
        .unwrap();
    let status = store.jobs_status(&settings, later).unwrap();
    assert!(status.paused_providers.is_empty());
}

/// Findings a job holds: its done stats, else its progress.
fn findings_of(store: &Store, job: i64) -> i64 {
    let row = job_row_of(store, job);
    if row.state == JobState::Done {
        return job_stats(store, job)["findings"].as_i64().unwrap();
    }

    progress_at(store, job).findings.len() as i64
}

fn word_turn(prefix: &str) -> String {
    (0..30)
        .map(|index| format!("{prefix}word{index}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn word_findings(turn: i64, prefix: &str) -> Vec<Value> {
    (0..30)
        .map(|index| {
            finding_json(
                "fact",
                &format!("{prefix} fact {index}"),
                &format!("The {prefix} fact number {index} holds."),
                json!([quote_json(turn, &format!("{prefix}word{index}"), false)]),
            )
        })
        .collect()
}

#[test]
fn overflowing_multi_turn_part_is_redone_smaller() {
    let mut store = Store::open_in_memory().unwrap();
    let first = word_turn("alpha");
    let second = word_turn("beta");
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            (Author::User, Some(T1), first.as_str()),
            (Author::User, Some(T1), second.as_str()),
        ],
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &fake, at(T2)).unwrap();
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(prompt["turns"].as_array().unwrap().len(), 2);
    let mut all = word_findings(0, "alpha");
    all.extend(word_findings(1, "beta"));
    let events = failure_events(&store);

    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("both", Value::Array(all)),
        &settings,
        at(T2),
    );

    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "extract");
    let progress = progress_at(&store, step.job);
    assert_eq!(progress.next_turn, 0);
    assert!(progress.findings.is_empty());
    assert_eq!(progress.summary, None);
    assert_eq!(progress.parts, 0);
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 0);
    assert_eq!(row.last_error, None);
    assert_eq!(failure_events(&store), events);

    for (turn, prefix) in [(0, "alpha"), (1, "beta")] {
        let step = claim_at(&mut store, &settings, &fake, at(T2)).unwrap();
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        let turns = prompt["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["turn"], turn);
        submit_at(
            &mut store,
            &step,
            &extract_json(prefix, Value::Array(word_findings(turn, prefix))),
            &settings,
            at(T2),
        );
    }
    assert_eq!(findings_of(&store, step.job), 60);
}

#[test]
fn overflowing_single_turn_part_keeps_today() {
    let mut store = Store::open_in_memory().unwrap();
    let only = word_turn("alpha");
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[(Author::User, Some(T1), only.as_str())],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    let mut all = word_findings(0, "alpha");
    all.extend(word_findings(0, "alpha").into_iter().take(30));

    submit_at(
        &mut store,
        &step,
        &extract_json("s", Value::Array(all)),
        &settings,
        at(T2),
    );

    let row = job_row_of(&store, step.job);
    if row.state == JobState::Done {
        assert_eq!(job_stats(&store, step.job)["invalid"], 10);
    } else {
        let progress = progress_at(&store, step.job);
        assert_eq!(progress.next_turn, 1);
        assert_eq!(progress.findings.len(), 50);
        assert_eq!(progress.invalid, 10);
    }
}

fn turns_of(prompt: &str) -> Vec<i64> {
    let prompt: Value = serde_json::from_str(prompt).unwrap();

    prompt["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| turn["turn"].as_i64().unwrap())
        .collect()
}

fn truncated(step: &ClaimedStep) -> crate::api::StepFailure {
    failure_of(
        step,
        "provider fake: output truncated (finish_reason length)",
        tokens(1000, 600, 200),
        Some(crate::api::FailureKind::Truncated),
        Some(true),
    )
}

#[test]
fn truncated_multi_turn_part_is_redone_smaller() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("zero"), user("one"), user("two"), user("three")],
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &fake, at(T2)).unwrap();
    assert_eq!(turns_of(&step.prompt), vec![0, 1, 2, 3]);
    let events = failure_events(&store);

    let outcome = store
        .fail_report(step.job, &truncated(&step), &settings, at(T2))
        .unwrap();

    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "extract");
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 0);
    assert_eq!(row.retry_at, None);
    assert_eq!(failure_events(&store), events);
    let progress = progress_at(&store, step.job);
    assert_eq!(progress.next_turn, 0);
    assert!(progress.findings.is_empty());
    assert_eq!(progress.summary, None);

    let mut covered = Vec::new();
    while let Some(step) = claim_at(&mut store, &settings, &fake, at(T2)) {
        let turns = turns_of(&step.prompt);
        assert!(turns.len() <= 2, "{turns:?}");
        covered.extend(turns);
        submit_at(
            &mut store,
            &step,
            &extract_json("s", json!([])),
            &settings,
            at(T2),
        );
    }
    assert_eq!(covered, vec![0, 1, 2, 3]);
    assert_eq!(job_row_of(&store, step.job).state, JobState::Done);
    assert_eq!(stats_tokens(&store, step.job), (1000, 600, 200));
}

#[test]
fn truncated_single_turn_part_fails_as_today() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("one")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let outcome = store
        .fail_report(step.job, &truncated(&step), &settings, at(T2))
        .unwrap();

    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, step.job);
    assert_eq!(row.failures, 1);
    assert_eq!(row.retry_at.as_deref(), Some("2026-12-02T00:01:00Z"));
}

#[test]
fn truncated_judge_step_fails_as_today() {
    let mut store = Store::open_in_memory().unwrap();
    judge_case(&mut store);
    let settings = settings();
    let judge = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert_eq!(judge.step, "judge");

    let outcome = store
        .fail_report(judge.job, &truncated(&judge), &settings, at(T2))
        .unwrap();

    assert_eq!(outcome.state, JobState::Failed);
    let row = job_row_of(&store, judge.job);
    assert_eq!(row.failures, 1);
    assert_eq!(row.retry_at.as_deref(), Some("2026-12-02T00:01:00Z"));
}

#[test]
fn shrink_ends_after_the_redone_turns() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            user("zero"),
            user("one"),
            user("two"),
            user("three"),
            user("four"),
            user("five"),
        ],
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T2)).unwrap();
    edit_progress(&store, 1, |progress| {
        progress.shrink = Some(crate::extract::Shrink {
            until_turn: 2,
            max_turns: 1,
        });
    });

    let mut parts = Vec::new();
    while let Some(step) = claim_at(&mut store, &settings, &fake, at(T2)) {
        parts.push(turns_of(&step.prompt));
        submit_at(
            &mut store,
            &step,
            &extract_json("s", json!([])),
            &settings,
            at(T2),
        );
    }

    assert_eq!(parts, vec![vec![0], vec![1], vec![2, 3, 4, 5]]);
}

fn seed_at_time(store: &mut Store, id: &str, time: &'static str, text: &'static str) {
    seed_session(
        store,
        Harness::Claude,
        id,
        None,
        &[(Author::User, Some(time), text)],
    );
}

fn seed_child_at_time(store: &mut Store, id: &str, time: &'static str, text: &'static str) {
    seed_child(store, id, &[(Author::User, Some(time), text)]);
}

fn seed_child(store: &mut Store, id: &str, turns: &[(Author, Option<&str>, &str)]) {
    let started_at = turns.first().and_then(|turn| turn.1).map_or(at(T0), at);
    let meta = SessionMeta {
        harness: Harness::Claude,
        native_id: id.to_string(),
        parent: Some("parent".to_string()),
        cwd: format!("/work/{id}"),
        repo: None,
        started_at,
    };
    let turns: Vec<Turn> = turns
        .iter()
        .map(|(author, time, text)| Turn {
            author: *author,
            at: time.map(at),
            text: text.to_string(),
        })
        .collect();
    store
        .append_turns("laptop", &meta, 0, &turns, at(T0))
        .unwrap();
}

/// The latest extraction job of the session `native_id`.
fn job_of(store: &Store, native_id: &str) -> i64 {
    store
        .conn
        .query_row(
            "SELECT j.id FROM jobs j JOIN sessions s ON s.seq = j.session_seq
             WHERE s.native_id = ?1 AND j.job_type = 'extraction'
             ORDER BY j.id DESC LIMIT 1",
            [native_id],
            |row| row.get(0),
        )
        .unwrap()
}

fn subagents_on() -> JobSettings {
    JobSettings {
        subagents: true,
        ..settings()
    }
}

fn empty_answer() -> String {
    extract_json("s", json!([]))
}

fn port_finding(port: &str) -> String {
    extract_json(
        "s",
        json!([finding_json(
            "fact",
            "ck server port",
            &format!("The ck server listens on port {port}."),
            json!([quote_json(
                0,
                &format!("the ck server listens on port {port}"),
                true
            )])
        )]),
    )
}

fn in_progress(store: &Store) -> i64 {
    in_progress_count(&store.conn).unwrap()
}

#[test]
fn later_job_waits_to_finalize_until_the_earlier_is_done() {
    for needs_judge in [false, true] {
        let mut store = Store::open_in_memory().unwrap();
        if needs_judge {
            seed_record(
                &mut store,
                "ck server port",
                "The ck server listens on port 7878.",
                "global",
                Status::Confirmed,
                T0,
            );
        }
        seed_at_time(&mut store, "a", T1, "first session");
        seed_at_time(
            &mut store,
            "b",
            T2,
            "We decided the ck server listens on port 9999.",
        );
        let settings = settings();
        let fake = offers(&[("fake", 150_000)]);
        store.job_tick(&settings, at(T3)).unwrap();
        let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
        let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
        assert!(a.job < b.job);
        let records = store.counts().unwrap().total;

        let outcome = submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));

        assert_eq!(outcome.state, JobState::Pending);
        assert_eq!(outcome.step, "finalize");
        assert!(
            outcome.message.contains("waiting for an earlier session"),
            "{}",
            outcome.message
        );
        assert_eq!(store.counts().unwrap().total, records);
        assert!(claim_at(&mut store, &settings, &fake, at(T3)).is_none());

        let outcome = submit_at(
            &mut store,
            &a,
            &extract_json("s", json!([])),
            &settings,
            at(T3),
        );
        assert_eq!(outcome.state, JobState::Done);
        let next = claim_at(&mut store, &settings, &fake, at(T3));
        if needs_judge {
            let judge = next.unwrap();
            assert_eq!((judge.job, judge.step.as_str()), (b.job, "judge"));
        } else {
            assert!(next.is_none());
            assert_eq!(job_row_of(&store, b.job).state, JobState::Done);
            assert_eq!(store.counts().unwrap().total, records + 1);
        }
    }
}

#[test]
fn later_job_finalizes_when_the_earlier_failed() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(&mut store, "a", T1, "first session");
    seed_at_time(
        &mut store,
        "b",
        T2,
        "We decided the ck server listens on port 9999.",
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    let outcome = submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));
    assert_eq!(outcome.step, "finalize");

    store
        .fail_step(a.job, &a.lease, "provider down", &settings, at(T3))
        .unwrap();
    assert!(job_row_of(&store, a.job).retry_at.is_some());

    assert!(claim_at(&mut store, &settings, &fake, at(T3)).is_none());
    assert_eq!(job_row_of(&store, b.job).state, JobState::Done);
    assert_eq!(store.counts().unwrap().total, 1);
}

#[test]
fn blocked_judge_submit_keeps_its_decisions() {
    let mut store = Store::open_in_memory().unwrap();
    let record = seed_record(
        &mut store,
        "ck server port",
        "The ck server listens on port 7878.",
        "global",
        Status::Confirmed,
        T0,
    );
    seed_at_time(&mut store, "a", T1, "first session");
    seed_at_time(
        &mut store,
        "b",
        T2,
        "We decided the ck server listens on port 9999.",
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    store
        .fail_step(a.job, &a.lease, "provider down", &settings, at(T3))
        .unwrap();
    let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    assert_eq!(b.step, "extract");
    let outcome = submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));
    assert_eq!(outcome.step, "judge");
    let judge = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    assert_eq!((judge.job, judge.step.as_str()), (b.job, "judge"));
    let retry_at = at(T3) + SignedDuration::from_secs(60);
    store.job_tick(&settings, retry_at).unwrap();
    let again = claim_at(&mut store, &settings, &fake, retry_at).unwrap();
    assert_eq!(again.job, a.job);

    let answer = judge_json(json!([decision_json(0, "changed", Some("R1"))]));
    let outcome = submit_at(&mut store, &judge, &answer, &settings, retry_at);

    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(outcome.step, "judge");
    assert!(progress_at(&store, b.job).decided[0].is_some());
    assert_eq!(store.counts().unwrap().total, 1);
    assert!(claim_at(&mut store, &settings, &fake, retry_at).is_none());
    submit_at(
        &mut store,
        &again,
        &extract_json("s", json!([])),
        &settings,
        retry_at,
    );
    assert!(claim_at(&mut store, &settings, &fake, retry_at).is_none());
    assert_eq!(job_row_of(&store, b.job).state, JobState::Done);
    let old = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Outdated);
}

fn record_statuses(store: &Store) -> Vec<(String, Status)> {
    let mut statement = store
        .conn
        .prepare("SELECT id FROM records ORDER BY id")
        .unwrap();
    let ids: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut statuses: Vec<(String, Status)> = ids
        .iter()
        .map(|id| {
            let record = store.get_record(id).unwrap().unwrap();
            (record.state.content.body.clone(), record.state.status)
        })
        .collect();
    statuses.sort_by(|a, b| a.0.cmp(&b.0));

    statuses
}

fn run_port_sessions(reverse: bool) -> Vec<(String, Status)> {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(
        &mut store,
        "a",
        T1,
        "We decided the ck server listens on port 7878.",
    );
    seed_at_time(
        &mut store,
        "b",
        T2,
        "We decided the ck server listens on port 9999.",
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    if reverse {
        let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
        submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));
        submit_at(&mut store, &a, &port_finding("7878"), &settings, at(T3));
    } else {
        submit_at(&mut store, &a, &port_finding("7878"), &settings, at(T3));
        let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
        submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));
    }
    while let Some(step) = claim_at(&mut store, &settings, &fake, at(T3)) {
        assert_eq!(step.step, "judge");
        let answer = judge_json(json!([decision_json(0, "changed", Some("R1"))]));
        submit_at(&mut store, &step, &answer, &settings, at(T3));
    }

    record_statuses(&store)
}

#[test]
fn reverse_completion_matches_sequential_statuses() {
    let sequential = run_port_sessions(false);
    let reverse = run_port_sessions(true);

    assert_eq!(
        sequential,
        vec![
            (
                "The ck server listens on port 7878.".to_string(),
                Status::Outdated
            ),
            (
                "The ck server listens on port 9999.".to_string(),
                Status::Confirmed
            ),
        ]
    );
    assert_eq!(reverse, sequential);
}

#[test]
fn claim_finds_runnable_work_behind_201_blocked_jobs() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(&mut store, "e", T1, "earliest");
    for index in 0..201 {
        seed_session(
            &mut store,
            Harness::Claude,
            &format!("blocked{index}"),
            None,
            &[(Author::User, Some(T2), "blocked")],
        );
    }
    seed_at_time(&mut store, "x", T3, "runnable");
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T4)).unwrap();
    let e = claim_at(&mut store, &settings, &fake, at(T4)).unwrap();
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = json_set(progress, '$.admitted', json('true')),
             step = CASE WHEN id = (SELECT MAX(id) FROM jobs) THEN 'extract' ELSE 'finalize' END
             WHERE state = 'pending'",
            [],
        )
        .unwrap();
    let x: i64 = store
        .conn
        .query_row("SELECT MAX(id) FROM jobs", [], |row| row.get(0))
        .unwrap();

    let step = claim_at(&mut store, &settings, &fake, at(T4)).unwrap();

    assert_eq!((step.job, step.step.as_str()), (x, "extract"));
    store
        .job_tick(&settings, at(T4) + SignedDuration::from_secs(121))
        .unwrap();
    let step = claim_at(
        &mut store,
        &settings,
        &fake,
        at(T4) + SignedDuration::from_secs(121),
    )
    .unwrap();
    assert_eq!(step.job, e.job);
}

#[test]
fn skipped_subagent_job_never_blocks_a_main_job() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "c", T1, "child session");
    seed_at_time(&mut store, "m", T2, "main session");
    let off = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&off, at(T3)).unwrap();

    let step = claim_at(&mut store, &off, &fake, at(T3)).unwrap();

    assert_eq!(step.job, job_of(&store, "m"));
    assert_eq!(in_progress(&store), 1);
    let outcome = submit_at(&mut store, &step, &empty_answer(), &off, at(T3));
    assert_eq!(outcome.state, JobState::Done);
    assert_eq!(
        job_row_of(&store, job_of(&store, "c")).state,
        JobState::Pending
    );
}

#[test]
fn claim_finds_main_work_behind_201_skipped_jobs() {
    let mut store = Store::open_in_memory().unwrap();
    for index in 0..201 {
        seed_child_at_time(&mut store, &format!("c{index}"), T1, "child");
    }
    seed_at_time(&mut store, "m1", T2, "first main");
    seed_at_time(&mut store, "m2", T3, "second main");
    let off = JobSettings {
        workers: 1,
        ..settings()
    };
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&off, at(T4)).unwrap();

    let first = claim_at(&mut store, &off, &fake, at(T4)).unwrap();
    let second = claim_at(&mut store, &off, &fake, at(T4)).unwrap();

    assert_eq!(first.job, job_of(&store, "m1"));
    assert_eq!(second.job, job_of(&store, "m2"));
    assert_eq!(in_progress(&store), 2);
}

#[test]
fn settled_subagent_session_gets_a_job_that_is_never_claimed() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child(&mut store, "c", &[user("one"), assistant("two")]);
    let off = settings();

    let report = store.job_tick(&off, at(T2)).unwrap();

    assert_eq!(report.enqueued, 1);
    let job = job_row_of(&store, job_of(&store, "c"));
    assert_eq!(job.state, JobState::Pending);
    assert_eq!(job.step, "extract");
    assert_eq!((job.from_turn, job.to_turn), (Some(0), Some(2)));
    assert_eq!(store.job_tick(&off, at(T2)).unwrap().enqueued, 0);
    assert!(claim_at(&mut store, &off, &offers(&[("fake", 150_000)]), at(T2)).is_none());
    assert_eq!(job_row_of(&store, job.id).attempts, 0);
}

#[test]
fn admitted_subagent_job_holds_its_place_while_off() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(&mut store, "e", T1, "earliest main");
    seed_child_at_time(&mut store, "c", T2, "child");
    seed_at_time(&mut store, "m", T3, "later main");
    let (off, on) = (settings(), subagents_on());
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&on, at(T4)).unwrap();
    let e = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    let c = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    let m = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    assert_eq!(
        (e.job, c.job, m.job),
        (
            job_of(&store, "e"),
            job_of(&store, "c"),
            job_of(&store, "m")
        )
    );

    for step in [&c, &m] {
        let outcome = submit_at(&mut store, step, &empty_answer(), &off, at(T4));
        assert_eq!(
            (outcome.state, outcome.step.as_str()),
            (JobState::Pending, "finalize")
        );
    }
    assert_eq!(in_progress(&store), 3);
    assert!(claim_at(&mut store, &off, &fake, at(T4)).is_none());

    let outcome = submit_at(&mut store, &e, &empty_answer(), &off, at(T4));
    assert_eq!(outcome.state, JobState::Done);
    assert!(blocked(&store.conn, m.job).unwrap());

    assert!(claim_at(&mut store, &off, &fake, at(T4)).is_none());
    assert_eq!(job_row_of(&store, c.job).state, JobState::Done);
    assert_eq!(job_row_of(&store, m.job).state, JobState::Done);
}

#[test]
fn expired_subagent_lease_is_claimed_again_while_off() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "c", T1, "child");
    let (off, on) = (settings(), subagents_on());
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&on, at(T2)).unwrap();
    let first = claim_at(&mut store, &on, &fake, at(T2)).unwrap();
    let later = at(T2) + SignedDuration::from_secs(2 * off.step_timeout_secs as i64 + 1);

    let report = store.job_tick(&off, later).unwrap();

    assert_eq!(report.released, 1);
    assert!(progress_at(&store, first.job).admitted);
    let again = claim_at(&mut store, &off, &fake, later).unwrap();
    assert_eq!((again.job, again.step.as_str()), (first.job, "extract"));
    let outcome = submit_at(&mut store, &again, &empty_answer(), &off, later);
    assert_eq!(outcome.state, JobState::Done);
}

#[test]
fn failed_subagent_job_is_skipped_after_retry() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "c1", T1, "first child");
    seed_child_at_time(&mut store, "c2", T2, "second child");
    let (off, on) = (settings(), subagents_on());
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&on, at(T3)).unwrap();
    let c1 = claim_at(&mut store, &on, &fake, at(T3)).unwrap();
    let c2 = claim_at(&mut store, &on, &fake, at(T3)).unwrap();
    for step in [&c1, &c2] {
        store
            .fail_step(step.job, &step.lease, "provider down", &off, at(T3))
            .unwrap();
    }
    assert_eq!(in_progress(&store), 0);

    store.retry_job(c2.job, at(T3)).unwrap();
    let later = at(T3) + SignedDuration::from_secs(61);
    let report = store.job_tick(&off, later).unwrap();

    assert_eq!(report.requeued, 1);
    for job in [c1.job, c2.job] {
        assert_eq!(job_row_of(&store, job).state, JobState::Pending);
    }
    assert!(claim_at(&mut store, &off, &fake, later).is_none());
    let step = claim_at(&mut store, &on, &fake, later).unwrap();
    assert_eq!(step.job, c1.job);
}

#[test]
fn reenabled_subagent_jobs_take_free_slots_in_order() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "c1", T1, "first child");
    seed_child_at_time(&mut store, "c2", T1, "second child");
    seed_at_time(&mut store, "m1", T2, "first main");
    seed_at_time(&mut store, "m2", T3, "second main");
    let off = JobSettings {
        workers: 1,
        ..settings()
    };
    let on = JobSettings {
        subagents: true,
        ..off.clone()
    };
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&off, at(T4)).unwrap();
    let m1 = claim_at(&mut store, &off, &fake, at(T4)).unwrap();
    let m2 = claim_at(&mut store, &off, &fake, at(T4)).unwrap();
    assert_eq!(
        (m1.job, m2.job),
        (job_of(&store, "m1"), job_of(&store, "m2"))
    );

    assert!(claim_at(&mut store, &on, &fake, at(T4)).is_none());
    let outcome = submit_at(&mut store, &m1, &empty_answer(), &on, at(T4));
    assert_eq!(outcome.state, JobState::Done);
    let first_child = job_of(&store, "c1").min(job_of(&store, "c2"));
    let other_child = job_of(&store, "c1").max(job_of(&store, "c2"));
    let child = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    assert_eq!(child.job, first_child);
    assert!(claim_at(&mut store, &on, &fake, at(T4)).is_none());
    let outcome = submit_at(&mut store, &child, &empty_answer(), &on, at(T4));
    assert_eq!(outcome.state, JobState::Done);

    seed_at_time(&mut store, "m0", T0, "earliest main");
    store.job_tick(&on, at(T4)).unwrap();
    let m0 = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    assert_eq!(m0.job, job_of(&store, "m0"));
    let outcome = submit_at(&mut store, &m0, &empty_answer(), &on, at(T4));
    assert_eq!(outcome.state, JobState::Done);
    let child = claim_at(&mut store, &on, &fake, at(T4)).unwrap();
    assert_eq!(child.job, other_child);
    for step in [&child, &m2] {
        let outcome = submit_at(&mut store, step, &empty_answer(), &on, at(T4));
        assert_eq!(outcome.state, JobState::Done);
    }
    assert!(claim_at(&mut store, &on, &fake, at(T4)).is_none());
    assert!(pending_jobs(&store).is_empty());
}

#[test]
fn skipped_subagent_turns_are_kept() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "c", T1, "child");
    seed_at_time(&mut store, "m", T1, "main");
    let off = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&off, at(T2)).unwrap();
    let m = claim_at(&mut store, &off, &fake, at(T2)).unwrap();
    submit_at(&mut store, &m, &empty_answer(), &off, at(T2));
    assert_eq!(job_row_of(&store, m.job).state, JobState::Done);
    let turns_of = |store: &Store, native_id: &str| -> i64 {
        store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM session_turns t JOIN sessions s ON s.seq = t.session_seq
                 WHERE s.native_id = ?1",
                [native_id],
                |row| row.get(0),
            )
            .unwrap()
    };

    let report = store
        .job_tick(&off, at(T2) + SignedDuration::from_secs(31 * 24 * 3600))
        .unwrap();

    assert_eq!(report.purged_turns, 1);
    assert_eq!(turns_of(&store, "m"), 0);
    assert_eq!(turns_of(&store, "c"), 1);
    assert_eq!(
        job_row_of(&store, job_of(&store, "c")).state,
        JobState::Pending
    );
}

#[test]
fn jobs_status_leaves_skipped_subagent_jobs_out() {
    let mut store = Store::open_in_memory().unwrap();
    seed_child_at_time(&mut store, "ca", T0, "admitted child");
    for index in 0..21 {
        seed_child_at_time(&mut store, &format!("c{index:02}"), T1, "child");
    }
    seed_at_time(&mut store, "m", T2, "main");
    let (off, on) = (settings(), subagents_on());
    store.job_tick(&on, at(T3)).unwrap();
    let ca = claim_at(&mut store, &on, &offers(&[("fake", 150_000)]), at(T3)).unwrap();
    assert_eq!(ca.job, job_of(&store, "ca"));
    store
        .conn
        .execute(
            "UPDATE jobs SET step = 'finalize' WHERE id = ?1",
            [job_of(&store, "c00")],
        )
        .unwrap();
    seed_child_at_time(&mut store, "cl", T3, "late child");
    seed_at_time(&mut store, "ml", T3, "late main");

    let status = store.jobs_status(&off, at(T3)).unwrap();

    assert_eq!(status.skipped_subagent_jobs, 21);
    assert_eq!(status.counts.pending, 1);
    assert_eq!(status.counts.running, 1);
    let pending: Vec<i64> = status.pending.iter().map(|job| job.id).collect();
    assert_eq!(pending, vec![job_of(&store, "m")]);
    assert_eq!(status.waiting_sessions, 1);
    assert_eq!(status.waiting_for_earlier, 0);

    let status = store.jobs_status(&on, at(T3)).unwrap();

    assert_eq!(status.skipped_subagent_jobs, 0);
    assert_eq!(status.counts.pending, 22);
    assert_eq!(status.counts.running, 1);
    assert_eq!(status.pending.len(), 20);
    assert_eq!(status.waiting_sessions, 2);
    assert_eq!(status.waiting_for_earlier, 1);
}

#[test]
fn earliest_job_is_claimable_after_its_lease_expires() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(&mut store, "a", T1, "first session");
    seed_at_time(
        &mut store,
        "b",
        T2,
        "We decided the ck server listens on port 9999.",
    );
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    submit_at(&mut store, &b, &port_finding("9999"), &settings, at(T3));
    let later = at(T3) + SignedDuration::from_secs(121);

    store.job_tick(&settings, later).unwrap();

    assert_eq!(job_row_of(&store, a.job).state, JobState::Pending);
    assert_eq!(in_progress(&store), 2);
    let again = claim_at(&mut store, &settings, &fake, later).unwrap();
    assert_eq!(again.job, a.job);
    assert_eq!(job_row_of(&store, b.job).step, "finalize");
    assert_eq!(job_row_of(&store, b.job).state, JobState::Pending);
}

fn strip_admitted(store: &Store) {
    store
        .conn
        .execute(
            "UPDATE jobs SET progress = json_remove(progress, '$.admitted')",
            [],
        )
        .unwrap();
}

#[test]
fn legacy_lease_stays_in_progress_after_release() {
    for release in ["expiry", "restart"] {
        let mut store = Store::open_in_memory().unwrap();
        seed_at_time(&mut store, "a", T1, "first session");
        seed_at_time(
            &mut store,
            "b",
            T2,
            "We decided the ck server listens on port 9999.",
        );
        let settings = settings();
        let fake = offers(&[("fake", 150_000)]);
        store.job_tick(&settings, at(T3)).unwrap();
        let a = store
            .claim_step(BUILTIN_WORKER, &fake, &settings, at(T3))
            .unwrap()
            .unwrap();
        let later = at(T3) + SignedDuration::from_secs(100);
        let b = claim_at(&mut store, &settings, &fake, later).unwrap();
        strip_admitted(&store);

        let released = at(T3) + SignedDuration::from_secs(121);
        if release == "expiry" {
            store.job_tick(&settings, released).unwrap();
        } else {
            store
                .release_worker_leases(BUILTIN_WORKER, released)
                .unwrap();
        }
        assert_eq!(job_row_of(&store, a.job).state, JobState::Pending);
        let outcome = submit_at(&mut store, &b, &port_finding("9999"), &settings, released);

        assert_eq!(outcome.step, "finalize", "{release}");
        assert_eq!(job_row_of(&store, b.job).state, JobState::Pending);
    }
}

#[test]
fn legacy_remote_lease_partial_result_stays_in_progress() {
    let mut store = Store::open_in_memory().unwrap();
    let first = long_turn("first");
    let second = long_turn("second");
    seed_session(
        &mut store,
        Harness::Claude,
        "a",
        None,
        &[
            (Author::User, Some(T1), first.as_str()),
            (Author::User, Some(T1), second.as_str()),
        ],
    );
    seed_at_time(&mut store, "b", T2, "short");
    let settings = settings();
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &part_offers(), at(T3)).unwrap();
    let b = claim_at(&mut store, &settings, &part_offers(), at(T3)).unwrap();
    strip_admitted(&store);

    let outcome = submit_at(
        &mut store,
        &a,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );
    assert_eq!(
        (outcome.state, outcome.step.as_str()),
        (JobState::Pending, "extract")
    );
    assert!(progress_at(&store, a.job).admitted);

    let outcome = submit_at(
        &mut store,
        &b,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.step, "finalize");
}

#[test]
fn last_part_findings_are_written_before_finalizing() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .conn
        .execute_batch(
            "CREATE TEMP TABLE capture (job INTEGER, progress TEXT);
             CREATE TEMP TRIGGER capture_progress AFTER UPDATE OF progress ON jobs
             BEGIN INSERT INTO capture VALUES (NEW.id, NEW.progress); END;",
        )
        .unwrap();
    let first = long_turn("alpha");
    let second = long_turn("beta");
    seed_at_time(
        &mut store,
        "one",
        T1,
        "We decided the ck server listens on port 9999.",
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "two",
        None,
        &[
            (Author::User, Some(T2), first.as_str()),
            (Author::User, Some(T2), second.as_str()),
        ],
    );
    let settings = settings();
    store.job_tick(&settings, at(T3)).unwrap();
    let fake = offers(&[("fake", 150_000)]);
    let one = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    submit_at(&mut store, &one, &port_finding("9999"), &settings, at(T3));
    let mut two = 0;
    let quotes = ["alpha", "beta"];
    let facts = [
        (
            "Widgets deploy Mondays",
            "Production deploys happen weekly.",
        ),
        (
            "Store runs Postgres",
            "Database engine chosen: Postgres seventeen.",
        ),
    ];
    let mut part = 0;
    while let Some(step) = claim_at(&mut store, &settings, &part_offers(), at(T3)) {
        assert_eq!(step.step, "extract");
        two = step.job;
        let turn = turns_of(&step.prompt)[0];
        let output = extract_json(
            "s",
            json!([finding_json(
                "fact",
                facts[part].0,
                facts[part].1,
                json!([quote_json(turn, quotes[part], false)])
            )]),
        );
        submit_at(&mut store, &step, &output, &settings, at(T3));
        part += 1;
    }
    assert_eq!(part, 2);

    for (job, expected) in [(one.job, 1), (two, 2)] {
        assert_eq!(job_row_of(&store, job).state, JobState::Done);
        let mut statement = store
            .conn
            .prepare("SELECT progress FROM capture WHERE job = ?1 ORDER BY rowid")
            .unwrap();
        let captured: Vec<String> = statement
            .query_map([job], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(captured.last().map(String::as_str), Some("{}"));
        let last: Progress = serde_json::from_str(&captured[captured.len() - 2]).unwrap();
        assert_eq!(last.findings.len(), expected, "job {job}");
    }
}

#[test]
fn in_progress_jobs_never_exceed_twice_workers() {
    let mut store = Store::open_in_memory().unwrap();
    let first = long_turn("first");
    let second = long_turn("second");
    for index in 0..12 {
        seed_session(
            &mut store,
            Harness::Claude,
            &format!("s{index:02}"),
            None,
            &[
                (Author::User, Some(T1), first.as_str()),
                (Author::User, Some(T1), second.as_str()),
            ],
        );
    }
    let settings = JobSettings {
        workers: 4,
        step_timeout_secs: 3_600,
        ..settings()
    };
    let mut now = at(T2);
    store.job_tick(&settings, now).unwrap();
    let mut failed: Vec<i64> = Vec::new();
    let mut requeued = false;
    // The earliest job's last part stays in flight, so later jobs pile up
    // waiting to finalize until the cap is full.
    let mut held: Option<ClaimedStep> = None;
    for round in 0..100 {
        let mut steps = Vec::new();
        for _ in 0..4 {
            if let Some(step) = claim_at(&mut store, &settings, &part_offers(), now) {
                steps.push(step);
            }
            assert!(in_progress(&store) <= 8, "round {round}");
        }
        if steps.is_empty() {
            let Some(step) = held.take() else {
                break;
            };
            submit_at(
                &mut store,
                &step,
                &extract_json("s", json!([])),
                &settings,
                now,
            );
            continue;
        }
        for (index, step) in steps.into_iter().enumerate() {
            if round == 0 && index < 2 {
                store
                    .fail_step(step.job, &step.lease, "provider down", &settings, now)
                    .unwrap();
                failed.push(step.job);
            } else if round == 1 && index == 0 {
                held = Some(step);
            } else {
                submit_at(
                    &mut store,
                    &step,
                    &extract_json("s", json!([])),
                    &settings,
                    now,
                );
            }
            assert!(in_progress(&store) <= 8, "round {round}");
        }
        if !requeued && in_progress(&store) == 8 {
            store.retry_job(failed[0], now).unwrap();
            now += SignedDuration::from_secs(61);
            store.job_tick(&settings, now).unwrap();
            assert_eq!(job_row_of(&store, failed[1]).state, JobState::Pending);
            assert!(in_progress(&store) <= 8);
            requeued = true;
        }
    }

    assert!(requeued);
    let jobs = all_jobs(&store);
    assert_eq!(jobs.len(), 12);
    assert!(
        jobs.iter().all(|job| job.state == JobState::Done),
        "{jobs:?}"
    );
}

#[test]
fn equal_order_at_orders_by_id() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(
        &mut store,
        "a",
        T1,
        "We decided the ck server listens on port 7878.",
    );
    seed_at_time(&mut store, "b", T1, "We decided the store is Postgres 17.");
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    assert!(a.job < b.job);

    let outcome = submit_at(
        &mut store,
        &b,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.step, "finalize");
    let outcome = submit_at(
        &mut store,
        &a,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );
    assert_eq!(outcome.state, JobState::Done);
    assert!(claim_at(&mut store, &settings, &fake, at(T3)).is_none());
    assert_eq!(job_row_of(&store, b.job).state, JobState::Done);
}

#[test]
fn jobs_status_counts_jobs_waiting_for_an_earlier_session() {
    let mut store = Store::open_in_memory().unwrap();
    seed_at_time(&mut store, "a", T1, "first session");
    seed_at_time(&mut store, "b", T2, "second session");
    let settings = settings();
    let fake = offers(&[("fake", 150_000)]);
    store.job_tick(&settings, at(T3)).unwrap();
    let a = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    let b = claim_at(&mut store, &settings, &fake, at(T3)).unwrap();
    submit_at(
        &mut store,
        &b,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );

    assert_eq!(
        store
            .jobs_status(&settings, at(T3))
            .unwrap()
            .waiting_for_earlier,
        1
    );
    submit_at(
        &mut store,
        &a,
        &extract_json("s", json!([])),
        &settings,
        at(T3),
    );
    claim_at(&mut store, &settings, &fake, at(T3));
    assert_eq!(
        store
            .jobs_status(&settings, at(T3))
            .unwrap()
            .waiting_for_earlier,
        0
    );
}

fn keep_settings(keep: usize) -> JobSettings {
    let tool_results = match keep {
        0 => ToolResults::Whole,
        keep => ToolResults::Cut(keep),
    };

    JobSettings {
        tool_results,
        ..settings()
    }
}

fn tool_at(text: &str) -> (Author, Option<&'static str>, &str) {
    (Author::Tool, Some(T1), text)
}

fn left_out(chars: usize) -> String {
    format!("\n[ck: {chars} chars of tool output left out]\n")
}

fn prompt_turns(step: &ClaimedStep) -> Vec<Value> {
    let prompt: Value = serde_json::from_str(&step.prompt).unwrap();

    prompt["turns"].as_array().unwrap().clone()
}

fn step_chars(step: &ClaimedStep) -> usize {
    step.system.chars().count() + step.prompt.chars().count()
}

/// Answers every extract step with no findings, until the job leaves
/// `extract`; returns the extract steps.
fn extract_steps(
    store: &mut Store,
    settings: &JobSettings,
    offers: &[ProviderOffer],
) -> Vec<ClaimedStep> {
    let mut steps = Vec::new();
    while let Some(step) = claim_at(store, settings, offers, at(T2)) {
        if step.step != "extract" {
            break;
        }
        submit_at(
            store,
            &step,
            &extract_json("s", json!([])),
            settings,
            at(T2),
        );
        steps.push(step);
    }

    steps
}

/// Per turn: the stored length each piece names and the end of the last
/// piece seen.
fn pieces_by_turn(steps: &[ClaimedStep]) -> BTreeMap<i64, (u64, u64)> {
    let mut pieces = BTreeMap::new();
    for step in steps {
        for turn in prompt_turns(step) {
            let piece = &turn["piece"];
            if piece.is_null() {
                continue;
            }
            let entry = pieces
                .entry(turn["turn"].as_i64().unwrap())
                .or_insert((0, 0));
            entry.0 = piece["of_chars"].as_u64().unwrap();
            entry.1 = entry.1.max(piece["to_char"].as_u64().unwrap());
        }
    }

    pieces
}

#[test]
fn tool_results_are_trimmed_in_the_extract_prompt() {
    let mut store = Store::open_in_memory().unwrap();
    let long = format!(
        "{}{}{}",
        "h".repeat(1_000),
        "m".repeat(48_000),
        "t".repeat(1_000)
    );
    let exact = "e".repeat(2_200);
    let over = format!(
        "{}{}{}",
        "a".repeat(1_000),
        "b".repeat(201),
        "c".repeat(1_000)
    );
    let wide = format!(
        "{}{}{}",
        "é".repeat(1_100),
        "ü".repeat(500),
        "日".repeat(1_100)
    );
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            tool_at(&long),
            tool_at(&exact),
            tool_at(&over),
            tool_at(&wide),
        ],
    );
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let turns = prompt_turns(&step);
    assert_eq!(turns.len(), 4);
    assert_eq!(
        turns[0]["text"],
        json!(format!(
            "{}{}{}",
            "h".repeat(1_000),
            left_out(48_000),
            "t".repeat(1_000)
        ))
    );
    assert_eq!(turns[1]["text"], json!(exact));
    assert_eq!(
        turns[2]["text"],
        json!(format!(
            "{}{}{}",
            "a".repeat(1_000),
            left_out(201),
            "c".repeat(1_000)
        ))
    );
    assert_eq!(
        turns[3]["text"],
        json!(format!(
            "{}{}{}",
            "é".repeat(1_000),
            left_out(700),
            "日".repeat(1_000)
        ))
    );
    assert!(step.system.contains("never include the marker"));
}

#[test]
fn long_calls_and_user_turns_render_whole() {
    let mut store = Store::open_in_memory().unwrap();
    let write = format!("Write {{\"content\":\"{}\"}}", "w".repeat(49_980));
    let patch = format!("apply_patch *** Begin Patch\n{}", "p".repeat(49_972));
    let said = "u".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            tool_at(&write),
            tool_at(&patch),
            (Author::User, Some(T1), said.as_str()),
        ],
    );
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();

    let steps = extract_steps(&mut store, &settings, &offers(&[("fake", 32_000)]));

    for step in &steps {
        assert!(step_chars(step) <= 32_000);
        assert!(!step.prompt.contains("chars of tool output left out"));
    }
    let pieces = pieces_by_turn(&steps);
    for (turn, text) in [(0, &write), (1, &patch), (2, &said)] {
        let length = text.chars().count() as u64;
        assert_eq!(pieces.get(&turn), Some(&(length, length)), "turn {turn}");
    }
}

#[test]
fn split_call_chunks_render_whole_across_claims() {
    let mut store = Store::open_in_memory().unwrap();
    let head = format!("Write {{\"content\":\"{}", "a".repeat(65_535 - 18));
    assert_eq!(head.len(), 65_535);
    let chunk = format!("é{}", "b".repeat(5_000));
    let result = "c".repeat(5_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&head), tool_at(&chunk), tool_at(&result)],
    );
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();
    let job = pending_jobs(&store)[0].id;
    edit_progress(&store, job, |progress| progress.next_turn = 1);

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let turns = prompt_turns(&step);
    assert_eq!(turns[0]["turn"], json!(1));
    assert_eq!(turns[0]["text"], json!(chunk));
    assert_eq!(
        turns[1]["text"],
        json!(format!(
            "{}{}{}",
            "c".repeat(1_000),
            left_out(3_000),
            "c".repeat(1_000)
        ))
    );
}

fn left_out_settings() -> JobSettings {
    JobSettings {
        tool_results: ToolResults::LeftOut,
        ..settings()
    }
}

#[test]
fn tool_results_are_left_out_in_the_extract_prompt() {
    let mut store = Store::open_in_memory().unwrap();
    let call = format!("Write {{\"content\":\"{}\"}}", "w".repeat(49_980));
    assert_eq!(call.chars().count(), 50_000);
    let result = "x".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            user("Write the notes file."),
            tool_at(&call),
            tool_at(&result),
            tool_at("ok"),
            assistant("The notes file is written."),
        ],
    );
    let settings = left_out_settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let texts: Vec<Value> = prompt_turns(&step)
        .iter()
        .map(|turn| turn["text"].clone())
        .collect();
    assert_eq!(
        texts,
        vec![
            json!("Write the notes file."),
            json!(call),
            json!("[ck: 50000 chars of tool output left out]"),
            json!("[ck: 2 chars of tool output left out]"),
            json!("The notes file is written."),
        ]
    );
    assert!(step.system.contains(EXTRACT_OMIT_RULES));
    assert!(!step.system.contains(EXTRACT_TRIM_RULES));

    let output = extract_json(
        "s",
        json!([finding_json(
            "fact",
            "Notes are long",
            "The notes file holds many x characters.",
            json!([quote_json(2, "xxxxxxxxxx", false)])
        )]),
    );
    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Done);
    let stats = job_stats(&store, step.job);
    assert_eq!(stats["findings"], json!(1));
    assert_eq!(stats["rejected"], json!(0));
}

#[test]
fn zero_keep_claim_prompt_is_today() {
    let mut store = Store::open_in_memory().unwrap();
    let long = "r".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&long), user("We ship on Mondays.")],
    );
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

    let session = PromptSession {
        harness: Harness::Claude,
        repo: None,
        repos: None,
        started_at: at(T1),
        tool_results: ToolResults::Whole,
    };
    let turns = vec![
        PartTurn {
            turn: 0,
            author: Author::Tool,
            at: Some(at(T1)),
            text: long.clone(),
            shown: None,
        },
        PartTurn {
            turn: 1,
            author: Author::User,
            at: Some(at(T1)),
            text: "We ship on Mondays.".to_string(),
            shown: None,
        },
    ];
    let span = progress_at(&store, step.job).part.unwrap();
    assert_eq!((span.first, span.end), (0, 2));
    assert_eq!(
        step.prompt,
        extract_prompt(&session, None, &[], &turns, Some(&span))
    );
    assert_eq!(step.system, EXTRACT_SYSTEM);
    assert!(!step.prompt.contains("[ck: "));
}

fn parts_for_keep(keep: usize) -> usize {
    let mut store = Store::open_in_memory().unwrap();
    let texts: Vec<String> = (0..100)
        .map(|index| format!("result {index} {}", "r".repeat(19_990)))
        .collect();
    let turns: Vec<(Author, Option<&str>, &str)> = texts.iter().map(|text| tool_at(text)).collect();
    seed_session(&mut store, Harness::Claude, "s1", None, &turns);
    let settings = keep_settings(keep);
    store.job_tick(&settings, at(T2)).unwrap();

    let steps = extract_steps(&mut store, &settings, &offers(&[("fake", 150_000)]));

    for step in &steps {
        assert!(step_chars(step) <= 150_000, "keep {keep}");
    }
    let last = steps.last().unwrap();
    let covered = prompt_turns(last).last().unwrap()["turn"].as_i64().unwrap();
    assert_eq!(covered, 99);

    steps.len()
}

#[test]
fn trimmed_tool_results_need_fewer_parts() {
    let trimmed = parts_for_keep(1_000);
    let whole = parts_for_keep(0);

    assert!(trimmed < whole, "{trimmed} parts trimmed, {whole} whole");
}

#[test]
fn escape_heavy_tool_result_at_minimum_budget_stays_in_budget() {
    let mut store = Store::open_in_memory().unwrap();
    let control = "\u{1}".repeat(20_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[user("we keep notes here"), tool_at(&control)],
    );
    let settings = keep_settings(5_000);
    store.job_tick(&settings, at(T2)).unwrap();
    let offers = offers(&[("fake", 32_000)]);
    let first = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(prompt_turns(&first).len(), 1);
    let findings: Vec<Value> = (0..40)
        .map(|index| {
            finding_json(
                "fact",
                &format!("Known title {index:02} {}", "k".repeat(100)),
                &format!("Fact number {index}."),
                json!([quote_json(0, "we keep notes here", false)]),
            )
        })
        .collect();
    submit_at(
        &mut store,
        &first,
        &extract_json("s", json!(findings)),
        &settings,
        at(T2),
    );
    edit_progress(&store, first.job, |progress| {
        progress.summary = Some("s".repeat(4_000));
    });

    let steps = extract_steps(&mut store, &settings, &offers);

    let prompt: Value = serde_json::from_str(&steps[0].prompt).unwrap();
    assert_eq!(
        prompt["previous_summary"].as_str().unwrap().chars().count(),
        4_000
    );
    for step in &steps {
        assert!(step_chars(step) <= 32_000, "{}", step_chars(step));
        let prompt: Value = serde_json::from_str(&step.prompt).unwrap();
        assert!(!prompt["already_extracted"].as_array().unwrap().is_empty());
        assert!(!step.prompt.contains("chars of tool output left out"));
    }
    assert_eq!(pieces_by_turn(&steps).get(&1), Some(&(20_000, 20_000)));
}

#[test]
fn default_cut_falls_back_to_uncut_pieces() {
    let mut store = Store::open_in_memory().unwrap();
    let opening = format!("we keep notes here {}", "u".repeat(5_981));
    let control = "\u{1}".repeat(20_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            (Author::User, Some(T1), opening.as_str()),
            tool_at(&control),
        ],
    );
    let settings = JobSettings {
        settle_minutes: 0,
        poll_secs: 1,
        step_timeout_secs: 60,
        ..JobSettings::default()
    };
    store.job_tick(&settings, at(T2)).unwrap();
    let offers = offers(&[("fake", 32_000)]);
    let first = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert!(first.system.contains("never include the marker"));
    assert_eq!(prompt_turns(&first).len(), 1);
    let findings: Vec<Value> = (0..40)
        .map(|index| {
            finding_json(
                "fact",
                &format!("Known title {index:02} {}", "k".repeat(100)),
                &format!("Fact number {index}."),
                json!([quote_json(0, "we keep notes here", false)]),
            )
        })
        .collect();
    submit_at(
        &mut store,
        &first,
        &extract_json("s", json!(findings)),
        &settings,
        at(T2),
    );
    edit_progress(&store, first.job, |progress| {
        progress.summary = Some("s".repeat(4_000));
    });

    let steps = extract_steps(&mut store, &settings, &offers);

    assert!(!steps.is_empty());
    for step in &steps {
        assert!(step_chars(step) <= 32_000, "{}", step_chars(step));
        assert!(!step.prompt.contains("chars of tool output left out"));
    }
    assert_eq!(pieces_by_turn(&steps).get(&1), Some(&(20_000, 20_000)));
    assert_ne!(job_row_of(&store, first.job).step, "extract");
}

#[test]
fn piece_in_progress_finishes_untrimmed_then_trims() {
    let mut store = Store::open_in_memory().unwrap();
    let first = "f".repeat(50_000);
    let second = "g".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&first), tool_at(&second)],
    );
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();
    let job = pending_jobs(&store)[0].id;
    edit_progress(&store, job, |progress| progress.next_char = 10_000);

    let steps = extract_steps(&mut store, &settings, &offers(&[("fake", 32_000)]));

    let (pieces, rest): (Vec<_>, Vec<_>) = steps
        .iter()
        .partition(|step| prompt_turns(step)[0]["turn"] == json!(0));
    assert!(pieces.len() > 1);
    for step in &pieces {
        let turn = &prompt_turns(step)[0];
        assert_eq!(turn["piece"]["of_chars"], json!(50_000));
        assert!(!step.prompt.contains("chars of tool output left out"));
    }
    assert_eq!(pieces_by_turn(&steps).get(&0), Some(&(50_000, 50_000)));
    assert_eq!(rest.len(), 1);
    let turn = &prompt_turns(rest[0])[0];
    assert!(turn["piece"].is_null());
    assert_eq!(
        turn["text"],
        json!(format!(
            "{}{}{}",
            "g".repeat(1_000),
            left_out(48_000),
            "g".repeat(1_000)
        ))
    );
}

#[test]
fn left_out_piece_in_progress_moves_past_the_turn() {
    let mut store = Store::open_in_memory().unwrap();
    let result = "f".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&result), user("We ship on Mondays.")],
    );
    let settings = left_out_settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let job = pending_jobs(&store)[0].id;
    edit_progress(&store, job, |progress| progress.next_char = 10_000);

    let step = claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2)).unwrap();

    let turns = prompt_turns(&step);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["turn"], json!(0));
    assert_eq!(
        turns[0]["text"],
        json!("[ck: 50000 chars of tool output left out]")
    );
    assert!(turns[0]["piece"].is_null());
    assert_eq!(turns[1]["turn"], json!(1));
    assert_eq!(turns[1]["text"], json!("We ship on Mondays."));
    assert!(!step.prompt.contains(&"f".repeat(10)));
    let progress = progress_at(&store, step.job);
    let span = progress.part.unwrap();
    assert_eq!((span.first, span.end, span.chars), (0, 2, None));
    assert_eq!(progress.next_char, 10_000);

    let outcome = submit_at(
        &mut store,
        &step,
        &extract_json("s", json!([])),
        &settings,
        at(T2),
    );

    assert_eq!(outcome.state, JobState::Done);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.through_turn, 2);
    assert!(claim_at(&mut store, &settings, &offers(&[("fake", 32_000)]), at(T2)).is_none());
}

#[test]
fn expired_left_out_lease_resumes_the_piece_in_whole_mode() {
    let mut store = Store::open_in_memory().unwrap();
    let result = "f".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&result), user("We ship on Mondays.")],
    );
    let left_out = left_out_settings();
    store.job_tick(&left_out, at(T2)).unwrap();
    let job = pending_jobs(&store)[0].id;
    edit_progress(&store, job, |progress| progress.next_char = 10_000);
    let fake = offers(&[("fake", 32_000)]);
    let marker = claim_at(&mut store, &left_out, &fake, at(T2)).unwrap();
    assert_eq!(marker.job, job);
    let whole = keep_settings(0);
    let later = at(T2) + SignedDuration::from_secs(2 * whole.step_timeout_secs as i64 + 1);
    assert_eq!(store.job_tick(&whole, later).unwrap().released, 1);

    let piece = claim_at(&mut store, &whole, &fake, later).unwrap();

    assert_eq!(piece.job, job);
    let turns = prompt_turns(&piece);
    assert_eq!(turns.len(), 1);
    let from = turns[0]["piece"]["from_char"].as_u64().unwrap();
    let overlap = turns[0]["piece"]["overlap_chars"].as_u64().unwrap();
    assert_eq!(from + overlap, 10_000);
    assert_eq!(turns[0]["piece"]["of_chars"], json!(50_000));
}

#[test]
fn left_out_mode_finishes_a_call_piece_in_progress() {
    let mut store = Store::open_in_memory().unwrap();
    let call = format!("Write {{\"content\":\"{}\"}}", "w".repeat(49_980));
    assert_eq!(call.chars().count(), 50_000);
    let result = "g".repeat(50_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&call), tool_at(&result)],
    );
    let settings = left_out_settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let job = pending_jobs(&store)[0].id;
    edit_progress(&store, job, |progress| progress.next_char = 10_000);

    let steps = extract_steps(&mut store, &settings, &offers(&[("fake", 32_000)]));

    let (pieces, rest): (Vec<_>, Vec<_>) = steps
        .iter()
        .partition(|step| prompt_turns(step)[0]["turn"] == json!(0));
    assert!(pieces.len() > 1);
    for step in &pieces {
        assert_eq!(prompt_turns(step)[0]["piece"]["of_chars"], json!(50_000));
    }
    assert_eq!(pieces_by_turn(&steps).get(&0), Some(&(50_000, 50_000)));
    assert_eq!(rest.len(), 1);
    let turn = &prompt_turns(rest[0])[0];
    assert_eq!(turn["turn"], json!(1));
    assert!(turn["piece"].is_null());
    assert_eq!(
        turn["text"],
        json!("[ck: 50000 chars of tool output left out]")
    );
}

#[test]
fn quotes_from_trimmed_turns_verify_against_stored_text() {
    let mut store = Store::open_in_memory().unwrap();
    let head = format!("alpha head fact {}", "h".repeat(984));
    let middle = format!("middle secret fact {}", "m".repeat(2_981));
    let tail = format!("{} omega tail fact", "t".repeat(984));
    let text = format!("{head}{middle}{tail}");
    assert_eq!(text.chars().count(), 5_000);
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[
            tool_at(&text),
            user("Note: [ck: 5 chars of tool output left out] is literal text here."),
        ],
    );
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();
    let step = claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
    assert!(
        step.prompt
            .contains("[ck: 3000 chars of tool output left out]")
    );
    let across = format!(
        "{}\n[ck: 3000 chars of tool output left out]",
        "h".repeat(20)
    );
    let output = extract_json(
        "s",
        json!([
            finding_json(
                "fact",
                "Deploy windows",
                "Deploy windows open at dawn.",
                json!([quote_json(0, "alpha head fact", false)])
            ),
            finding_json(
                "fact",
                "Backup rotation",
                "Backups rotate every Sunday.",
                json!([quote_json(0, "omega tail fact", false)])
            ),
            finding_json(
                "fact",
                "Across the cut",
                "Quotes across the cut marker.",
                json!([quote_json(0, &across, false)])
            ),
            finding_json(
                "fact",
                "Payroll exports",
                "Payroll exports use CSV files.",
                json!([quote_json(0, "middle secret fact", false)])
            ),
            finding_json(
                "fact",
                "Literal brackets",
                "Literal brackets appear in notes.",
                json!([quote_json(
                    1,
                    "[ck: 5 chars of tool output left out]",
                    false
                )])
            ),
        ]),
    );

    let outcome = submit_at(&mut store, &step, &output, &settings, at(T2));

    assert_eq!(outcome.state, JobState::Done);
    let summary = store
        .session_summary(Harness::Claude, "s1")
        .unwrap()
        .unwrap();
    let mut titles: Vec<String> = summary
        .record_ids
        .iter()
        .map(|id| store.get_record(id).unwrap().unwrap().state.content.title)
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        [
            "Backup rotation",
            "Deploy windows",
            "Literal brackets",
            "Payroll exports"
        ]
    );
    assert_eq!(
        store
            .jobs_status(&settings, at(T2))
            .unwrap()
            .findings
            .rejected,
        1
    );
}

#[test]
fn trimming_never_changes_stored_turns() {
    let mut store = Store::open_in_memory().unwrap();
    let long = format!("{}{}", "q".repeat(30_000), "z".repeat(20_000));
    seed_session(
        &mut store,
        Harness::Claude,
        "s1",
        None,
        &[tool_at(&long), user("We ship on Mondays.")],
    );
    let stored = |store: &Store| -> Vec<(i64, i64, String, Option<String>, String)> {
        let mut statement = store
            .conn
            .prepare(
                "SELECT session_seq, seq, author, at, text FROM session_turns
                 ORDER BY session_seq, seq",
            )
            .unwrap();
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>();

        rows.unwrap()
    };
    let before = stored(&store);
    let settings = keep_settings(1_000);
    store.job_tick(&settings, at(T2)).unwrap();

    let steps = extract_steps(&mut store, &settings, &offers(&[("fake", 150_000)]));

    assert!(steps[0].prompt.contains("chars of tool output left out"));
    assert_eq!(job_row_of(&store, steps[0].job).state, JobState::Done);
    assert_eq!(stored(&store), before);
}

/// A pure reordering of an unchanged candidate set changes nothing the
/// judge saw. A batch saved by an older build lists the set in rank order.
#[test]
fn reordered_candidates_keep_the_judge_answer() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, job) = judge_case(&mut store);
    seed_record(
        &mut store,
        "ck server port",
        "port 9999",
        "github.com/acme/widgets",
        Status::Unverified,
        T2,
    );
    let settings = settings();
    let offers = offers(&[("fake", 150_000)]);

    let judge = claim_at(&mut store, &settings, &offers, at(T2)).unwrap();
    assert_eq!(judge.job, job);
    let batch = progress_at(&store, job).batch;
    assert_eq!(batch[0].set.len(), 2);
    assert!(batch[0].set.windows(2).all(|pair| pair[0].0 < pair[1].0));
    edit_progress(&store, job, |progress| progress.batch[0].set.reverse());
    let handle = batch[0]
        .handles
        .iter()
        .find(|(_, target)| *target == Target::Record(record.id.clone()))
        .map(|(handle, _)| handle.clone())
        .unwrap();
    let outcome = submit_at(
        &mut store,
        &judge,
        &judge_json(json!([decision_json(0, "changed", Some(&handle))])),
        &settings,
        at(T2),
    );

    assert_eq!(outcome.state, JobState::Done, "{}", outcome.message);
    assert_eq!(job_stats(&store, job)["rejudges"], 0);
}

#[test]
fn final_check_ignores_the_order_of_a_saved_candidate_set() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(&mut store, Harness::Claude, "s1", None, &[user("hello")]);
    let settings = settings();
    store.job_tick(&settings, at(T2)).unwrap();
    let row = load_job(&store.conn, 1).unwrap().unwrap();
    let session = load_session(&store.conn, row.session_seq.unwrap())
        .unwrap()
        .unwrap();
    let first = seed_record(
        &mut store,
        "ck server port",
        "port 7878",
        "global",
        Status::Unverified,
        T1,
    );
    seed_record(
        &mut store,
        "ck server port",
        "port 9999",
        "global",
        Status::Unverified,
        T1,
    );
    let mut progress = Progress::start(0);
    progress
        .findings
        .push(scoped_finding("ck server port", "port 8000", "global"));
    progress.decided.push(None);
    progress.judged_against.push(None);
    progress.judged_earlier.push(None);
    let set = candidate_set(&finding_candidates(&store.conn, None, &progress.findings[0]).unwrap());
    assert_eq!(set.len(), 2);
    // Saved in the opposite order, as rank order from an older build can be.
    progress.decided[0] = Some(Decision::Same(Target::Record(first.id.clone())));
    progress.judged_against[0] = Some(set.iter().rev().cloned().collect());
    progress.judged_earlier[0] = Some(Vec::new());

    let outcome = final_check(&store.conn, None, &row, &mut progress, &session, at(T3)).unwrap();

    assert!(matches!(outcome, CheckOutcome::Done { .. }));
    assert_eq!(progress.rejudges, 0);
}

#[test]
fn judge_claim_and_submit_ask_for_candidates_of_the_batch_only() {
    let calls = || crate::store::similar::CANDIDATE_CALLS.with(std::cell::Cell::get);
    let mut store = Store::open_in_memory().unwrap();
    let settings = settings();
    let findings: Vec<(String, String)> = (0..45)
        .map(|index| (format!("Topic {index}"), format!("Body {index}")))
        .collect();
    let findings: Vec<(&str, &str)> = findings
        .iter()
        .map(|(title, body)| (title.as_str(), body.as_str()))
        .collect();
    judge_job_with(&mut store, &settings, &findings);
    let offers = offers(&[("fake", 150_000)]);

    let before = calls();
    let step = claim_at(&mut store, &settings, &offers, at(T3)).unwrap();

    assert_eq!(step.step, "judge");
    assert_eq!(calls() - before, MAX_LISTED);
    let batch = progress_at(&store, step.job).batch;
    assert_eq!(batch.len(), MAX_LISTED);

    let decisions: Vec<Value> = batch
        .iter()
        .map(|listed| decision_json(listed.finding, "new", None))
        .collect();
    let before = calls();
    let outcome = submit_at(
        &mut store,
        &step,
        &judge_json(json!(decisions)),
        &settings,
        at(T3),
    );

    // The listed findings are checked against fresh candidates; the 25
    // findings still waiting are not scanned.
    assert_eq!(outcome.state, JobState::Pending);
    assert_eq!(calls() - before, MAX_LISTED);
}

#[test]
fn judge_waits_only_while_a_running_embedder_has_recent_records_queued() {
    // `true` when the claim finds nothing to take.
    let waits = |running: bool, drained: bool, late_secs: i64| {
        let mut store = Store::open_in_memory().unwrap();
        let semantic = hybrid_semantic();
        store.set_semantic(std::sync::Arc::clone(&semantic));
        let settings = settings();
        judge_job_with(&mut store, &settings, &REWORDED[..1]);
        seed_record(
            &mut store,
            "Deploy day is Monday",
            "Production deploys happen on Monday.",
            "global",
            Status::Confirmed,
            T1,
        );
        let _running = running.then(|| semantic.draining());
        if drained {
            store.embed_pending(&semantic, 32).unwrap();
        }
        let now = crate::model::now() + SignedDuration::from_secs(late_secs);

        claim_at(&mut store, &settings, &offers(&[("fake", 100_000)]), now).is_none()
    };

    assert!(waits(true, false, 0), "queued while the embedder runs");
    assert!(!waits(true, true, 0), "the queue is empty");
    assert!(!waits(false, false, 0), "no embedder will empty the queue");
    assert!(
        !waits(true, false, EMBED_LAG_SECS + 1),
        "an old queue row never holds the judge"
    );
}

fn waiting_claim(state: EngineState, age: Option<std::time::Duration>) -> bool {
    let mut store = Store::open_in_memory().unwrap();
    let semantic = hybrid_semantic();
    store.set_semantic(std::sync::Arc::clone(&semantic));
    let settings = settings();
    judge_job_with(&mut store, &settings, &REWORDED[..1]);
    let offers = offers(&[("fake", 100_000)]);
    let _running = semantic.draining();
    semantic.set_state(state);
    if let Some(age) = age {
        semantic.age_state(age);
    }

    // `true` when nothing was claimable, so the step waits.
    claim_at(&mut store, &settings, &offers, crate::model::now()).is_none()
}

#[test]
fn deciding_waits_while_the_index_is_built() {
    // A finding decided against a half-built index becomes a duplicate.
    assert!(waiting_claim(EngineState::Indexing, None));
    assert!(waiting_claim(EngineState::Loading, None));
    // A build that never finishes must not stall judging: after the grace the
    // step runs against the keyword index, as a broken model always did.
    assert!(!waiting_claim(
        EngineState::Indexing,
        Some(EMBED_BUILD_GRACE + std::time::Duration::from_secs(1))
    ));
    // A model that is off, missing or broken never holds the queue.
    assert!(!waiting_claim(
        EngineState::Failed("broken".to_string()),
        None
    ));
    assert!(!waiting_claim(EngineState::Missing, None));
}
