use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::params;
use serde_json::json;

use crate::api::ProviderOffer;
use crate::checks::RepoCheckSpec;
use crate::config::{JobSettings, ToolResults};
use crate::model::{Action, Author, Change, Quote, RecordContent, RecordState, Source, Status};
use crate::store::records::load_record;
use crate::store::{Store, StoreError};

const REPO: &str = "github.com/acme/api";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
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

fn offers(max: usize) -> Vec<ProviderOffer> {
    vec![ProviderOffer {
        name: "p".to_string(),
        max_input_chars: max,
    }]
}

fn content(title: &str, body: &str, scope: &str) -> RecordContent {
    RecordContent {
        kind: "fact".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        aliases: Vec::new(),
        scope: scope.to_string(),
        valid_from: None,
        valid_until: None,
    }
}

fn session_source(text: &str, when: &str) -> Source {
    Source::Session {
        harness: "claude".to_string(),
        session: "s1".to_string(),
        quotes: vec![Quote {
            author: Author::User,
            at: Some(at(when)),
            text: text.to_string(),
        }],
        added_at: at(when),
    }
}

fn make_check_record(
    store: &mut Store,
    title: &str,
    body: &str,
    scope: &str,
    sources: Vec<Source>,
) -> crate::store::StoredRecord {
    store
        .create_record(
            RecordState {
                content: content(title, body, scope),
                status: Status::Unverified,
                sources,
                links: Vec::new(),
            },
            &Change {
                action: Action::Add,
                device: Some("seed".to_string()),
                restored_from: None,
            },
        )
        .unwrap()
}

fn run_row(store: &Store, now: Timestamp) -> i64 {
    let now_text = now.to_string();
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at)
             VALUES ('consolidation', 'pending', ?1, 'review', '{}', ?1, ?1)",
            [&now_text],
        )
        .unwrap();
    let run = store.conn.last_insert_rowid();
    store
        .conn
        .execute(
            "INSERT INTO consolidation_runs (job_id, trigger, created_at) VALUES (?1, 'manual', ?2)",
            params![run, now_text],
        )
        .unwrap();

    run
}

fn enqueue(
    store: &mut Store,
    run: i64,
    record: &crate::store::StoredRecord,
    now: Timestamp,
) -> i64 {
    super::enqueue_check(
        &store.conn,
        run,
        record,
        &["7878".to_string()],
        &["config.toml".to_string()],
        "the port is in the config",
        now,
    )
    .unwrap()
    .expect("a new check")
}

fn evidence_json(repo: &str, commit: &str, committed: &str, line: &str) -> String {
    json!({
        "repo": repo,
        "commit": commit,
        "committed_at": committed,
        "files": [{
            "path": "config.toml",
            "kind": "file",
            "lines": [[1, line]],
            "entries": []
        }],
        "matches": [],
        "truncated": false,
    })
    .to_string()
}

fn claim_gather(store: &mut Store, repos: &[&str], now: Timestamp) -> crate::api::ClaimedStep {
    let owned: Vec<String> = repos.iter().map(|repo| repo.to_string()).collect();
    store
        .claim_step_with_repos("worker", &[], &owned, &settings(), now)
        .unwrap()
        .expect("the gather step")
}

fn submit(store: &mut Store, step: &crate::api::ClaimedStep, output: &str, now: Timestamp) {
    store
        .submit_step(step.job, &step.lease, output, &settings(), now)
        .unwrap();
}

fn claim_verify(store: &mut Store, now: Timestamp) -> Option<crate::api::ClaimedStep> {
    store
        .claim_step_with_repos("worker", &offers(32_000), &[], &settings(), now)
        .unwrap()
}

fn gather_and_verify(store: &mut Store, now: Timestamp, evidence: &str) -> crate::api::ClaimedStep {
    let step = claim_gather(store, &[REPO], now);
    submit(store, &step, evidence, now);
    claim_verify(store, now).expect("the verify step")
}

#[test]
fn gather_is_claimed_only_with_the_repo() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);

    assert!(
        store
            .claim_step_with_repos("worker", &[], &[], &settings(), now)
            .unwrap()
            .is_none()
    );
    let other = vec!["github.com/acme/other".to_string()];
    assert!(
        store
            .claim_step_with_repos("worker", &[], &other, &settings(), now)
            .unwrap()
            .is_none()
    );
    let step = claim_gather(&mut store, &[REPO], now);
    assert_eq!(step.provider, "@repo");
    assert_eq!(step.system, "");
    let spec: RepoCheckSpec = serde_json::from_str(&step.prompt).unwrap();
    assert_eq!(spec.repo, REPO);
    assert_eq!(spec.terms, vec!["7878".to_string()]);
}

#[test]
fn check_waits_without_a_repo_worker() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);

    assert!(claim_verify(&mut store, now).is_none());
    let (state, step): (String, String) = store
        .conn
        .query_row(
            "SELECT state, step FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((state.as_str(), step.as_str()), ("pending", "gather"));
    assert_eq!(
        load_record(&store.conn, &record.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Unverified
    );
    let status = store.consolidation_status(now).unwrap();
    assert_eq!(status.waiting_checks.len(), 1);
    assert_eq!(status.waiting_checks[0].repo, REPO);
}

#[test]
fn supported_check_confirms_with_a_repo_check_source() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = gather_and_verify(
        &mut store,
        now,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
    );
    assert_eq!(step.provider, "p");
    assert!(step.prompt.contains("port = 7878"));
    submit(
        &mut store,
        &step,
        &json!({"result": "supported", "quotes": [
            {"path": "config.toml", "line": 1, "text": "port = 7878"}
        ], "reason": "the config says so"})
        .to_string(),
        now,
    );

    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert_eq!(head.state.status, Status::Confirmed);
    assert_eq!(head.change.action, Action::Check);
    assert!(head.state.sources.iter().any(|source| matches!(source,
        Source::RepoCheck { repo, commit, paths, result, .. }
            if repo == REPO && commit == COMMIT && paths == &vec!["config.toml".to_string()]
                && result == "supported")));
    let report = store.consolidation_report(run).unwrap().unwrap();
    let change = report
        .changes
        .iter()
        .find(|change| change.record == record.id)
        .unwrap();
    assert!(
        change
            .operations
            .iter()
            .any(|operation| operation.op == "repo_check")
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.record == record.id)
            .unwrap()
            .outcome
            .as_deref(),
        Some("supported")
    );
}

#[test]
fn quote_absent_from_the_evidence_does_not_confirm() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = gather_and_verify(
        &mut store,
        now,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
    );
    submit(
        &mut store,
        &step,
        &json!({"result": "supported", "quotes": [
            {"path": "config.toml", "line": 1, "text": "cache = \"redis\""}
        ], "reason": "a lie"})
        .to_string(),
        now,
    );

    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert_eq!(head.state.status, Status::Unverified);
    assert_eq!(head.version, 1);
    let status: String = store
        .conn
        .query_row(
            "SELECT json_extract(stats, '$.outcome') FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "unknown");
}

fn contradicted_case(when: &str) -> (Status, Option<Timestamp>) {
    contradicted_case_with_window(when, None)
}

fn contradicted_case_with_window(
    when: &str,
    valid_until: Option<Timestamp>,
) -> (Status, Option<Timestamp>) {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let mut record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 8080.",
        REPO,
        vec![session_source("port 8080", when)],
    );
    if valid_until.is_some() {
        let mut state = record.state.clone();
        state.content.valid_until = valid_until;
        store
            .write_version(
                &record.id,
                record.version,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("laptop".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        record = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    }
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = gather_and_verify(
        &mut store,
        now,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
    );
    submit(
        &mut store,
        &step,
        &json!({"result": "contradicted", "quotes": [
            {"path": "config.toml", "line": 1, "text": "port = 7878"}
        ], "reason": "the config says 7878"})
        .to_string(),
        now,
    );
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();

    (head.state.status, head.state.content.valid_until)
}

#[test]
fn contradicted_check_outdates_or_conflicts() {
    let (status, until) = contradicted_case("2026-11-01T00:00:00Z");
    assert_eq!(status, Status::Outdated);
    assert_eq!(until, Some(at("2026-12-01T00:00:00Z")));
    let (status, until) = contradicted_case("2026-12-09T00:00:00Z");
    assert_eq!(status, Status::Conflict);
    assert_eq!(until, None);
}

#[test]
fn contradicted_check_keeps_or_only_cuts_the_window() {
    let window = Some(at("2027-06-01T00:00:00Z"));
    let (status, until) = contradicted_case_with_window("2026-12-09T00:00:00Z", window);
    assert_eq!(status, Status::Conflict);
    assert_eq!(until, window, "a conflict keeps its validity window");

    let earlier = Some(at("2026-11-15T00:00:00Z"));
    let (status, until) = contradicted_case_with_window("2026-11-01T00:00:00Z", earlier);
    assert_eq!(status, Status::Outdated);
    assert_eq!(until, earlier, "an outdated claim is never extended");
}

#[test]
fn record_changed_since_queueing_is_not_applied() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = claim_gather(&mut store, &[REPO], now);
    submit(
        &mut store,
        &step,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
        now,
    );
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    let mut changed = head.state.clone();
    changed.content.body = "A different claim entirely.".to_string();
    store
        .write_version(
            &record.id,
            head.version,
            changed,
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    assert!(claim_verify(&mut store, now).is_none());
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert_eq!(head.state.content.body, "A different claim entirely.");
    let outcome: String = store
        .conn
        .query_row(
            "SELECT json_extract(stats, '$.outcome') FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "stale");

    let mut store = Store::open_in_memory().unwrap();
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = claim_gather(&mut store, &[REPO], now);
    submit(
        &mut store,
        &step,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
        now,
    );
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    let mut with_source = head.state.clone();
    with_source.sources.push(Source::Client {
        device: "laptop".to_string(),
        added_at: now,
    });
    store
        .write_version(
            &record.id,
            head.version,
            with_source,
            &Change {
                action: Action::Link,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    let step = claim_verify(&mut store, now).expect("a source-only change still applies");
    submit(
        &mut store,
        &step,
        &json!({"result": "supported", "quotes": [
            {"path": "config.toml", "line": 1, "text": "port = 7878"}
        ], "reason": "same content"})
        .to_string(),
        now,
    );
    assert_eq!(
        load_record(&store.conn, &record.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Confirmed
    );
}

#[test]
fn invalid_evidence_fails_the_gather_step() {
    let cases = [
        evidence_json(
            "github.com/acme/other",
            COMMIT,
            "2026-12-01T00:00:00Z",
            "port = 7878",
        ),
        evidence_json(REPO, "abc", "2026-12-01T00:00:00Z", "port = 7878"),
        evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", &"x".repeat(30_000)),
    ];
    for evidence in cases {
        let mut store = Store::open_in_memory().unwrap();
        let now = at("2026-12-01T00:00:00Z");
        let record = make_check_record(
            &mut store,
            "Port",
            "The API listens on port 7878.",
            REPO,
            Vec::new(),
        );
        let run = run_row(&store, now);
        enqueue(&mut store, run, &record, now);
        let step = claim_gather(&mut store, &[REPO], now);
        submit(&mut store, &step, &evidence, now);
        let (state, retry): (String, Option<String>) = store
            .conn
            .query_row(
                "SELECT state, retry_at FROM jobs WHERE job_type = 'repo_check'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "failed");
        assert!(retry.is_some(), "the default backoff is kept");
    }
}

fn add_run_change(
    store: &mut Store,
    run: i64,
    record: &crate::store::StoredRecord,
    state: RecordState,
    action: Action,
    check_job: Option<i64>,
) -> (i64, crate::store::StoredRecord) {
    let from = store.get_record(&record.id).unwrap().unwrap();
    let from_fingerprint = crate::correct::state_fingerprint(&from.state);
    let to_fingerprint = crate::correct::state_fingerprint(&state);
    store
        .write_version(
            &record.id,
            from.version,
            state,
            &Change {
                action,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    let seq: i64 = store
        .conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM consolidation_changes WHERE run_job = ?1",
            [run],
            |row| row.get(0),
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              check_job, operations, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                run,
                seq,
                record.id,
                from.version,
                from_fingerprint,
                from.version + 1,
                to_fingerprint,
                check_job,
                "[{\"op\":\"repo_check\",\"reason\":\"r\",\"evidence\":[\"e\"]}]",
                "2026-12-01T00:00:00Z"
            ],
        )
        .unwrap();
    let head = store.get_record(&record.id).unwrap().unwrap();

    (seq, head)
}

fn alias_state(state: &RecordState) -> RecordState {
    let mut changed = state.clone();
    changed.content.aliases.push("alias".to_string());

    changed
}

fn check_state(state: &RecordState) -> RecordState {
    let mut changed = state.clone();
    changed.status = Status::Confirmed;
    changed.sources.push(Source::RepoCheck {
        repo: REPO.to_string(),
        commit: COMMIT.to_string(),
        paths: vec!["config.toml".to_string()],
        result: "supported".to_string(),
        added_at: at("2026-12-01T00:00:00Z"),
    });

    changed
}

#[test]
fn check_change_reverts_with_its_run() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    let (first, after_first) = add_run_change(
        &mut store,
        run,
        &record,
        alias_state(&record.state),
        Action::Consolidate,
        None,
    );
    let (second, _) = add_run_change(
        &mut store,
        run,
        &after_first,
        check_state(&after_first.state),
        Action::Check,
        Some(999),
    );

    let error = store
        .revert_consolidation(run, Some(first), "laptop", now)
        .unwrap_err();
    assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
    let blocks = store.consolidation_revert_blocks(run).unwrap();
    assert_eq!(
        blocks.get(&first).map(String::as_str),
        Some(format!("revert change {second} first").as_str())
    );
    assert!(!blocks.contains_key(&second));
    let outcome = store
        .revert_consolidation(run, Some(second), "laptop", now)
        .unwrap();
    assert_eq!(outcome.reverted.len(), 1);
    let head = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(head.state, after_first.state);
    // The head is a new version with the first change's state, so the page
    // offers that change's revert again.
    assert!(store.consolidation_revert_blocks(run).unwrap().is_empty());
    store
        .revert_consolidation(run, Some(first), "laptop", now)
        .unwrap();
    let head = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(head.state, record.state);

    let mut store = Store::open_in_memory().unwrap();
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    let (_, after_first) = add_run_change(
        &mut store,
        run,
        &record,
        alias_state(&record.state),
        Action::Consolidate,
        None,
    );
    let (second, _) = add_run_change(
        &mut store,
        run,
        &after_first,
        check_state(&after_first.state),
        Action::Check,
        Some(999),
    );
    store
        .revert_consolidation(run, Some(second), "laptop", now)
        .unwrap();
    store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();
    assert_eq!(
        store.get_record(&record.id).unwrap().unwrap().state,
        record.state
    );

    let mut store = Store::open_in_memory().unwrap();
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    let run = run_row(&store, now);
    let (_, after_first) = add_run_change(
        &mut store,
        run,
        &record,
        alias_state(&record.state),
        Action::Consolidate,
        None,
    );
    add_run_change(
        &mut store,
        run,
        &after_first,
        check_state(&after_first.state),
        Action::Check,
        Some(999),
    );
    store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();
    let head = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(head.state, record.state);
    assert_eq!(head.change.action, Action::Revert);
}

#[test]
fn whole_run_revert_keeps_an_owner_action_between_changes() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let record = make_check_record(
        &mut store,
        "Port",
        "The API listens on port 7878.",
        REPO,
        vec![session_source("port 7878", "2026-11-01T00:00:00Z")],
    );
    let run = run_row(&store, now);
    let (first, after_first) = add_run_change(
        &mut store,
        run,
        &record,
        alias_state(&record.state),
        Action::Consolidate,
        None,
    );
    let owner_state = after_first.state.owner_confirm(None, now);
    let owned = store
        .write_version(
            &record.id,
            after_first.version,
            owner_state.clone(),
            &Change {
                action: Action::Confirm,
                device: None,
                restored_from: None,
            },
        )
        .unwrap()
        .record;
    let (second, _) = add_run_change(
        &mut store,
        run,
        &owned,
        check_state(&owned.state),
        Action::Check,
        Some(999),
    );

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    assert!(
        outcome
            .refused
            .iter()
            .any(|(seq, _, reason)| *seq == first && reason.contains("was written between change"))
    );
    assert!(outcome.reverted.iter().any(|(seq, _, _)| *seq == second));
    let head = store.get_record(&record.id).unwrap().unwrap();
    assert_eq!(head.state, owner_state);
    assert_eq!(head.state.status, Status::Confirmed);
}

#[test]
fn revert_cancels_the_run_s_open_checks() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let first = make_check_record(&mut store, "First", "The first record.", REPO, Vec::new());
    let second = make_check_record(&mut store, "Second", "The second record.", REPO, Vec::new());
    let run = run_row(&store, now);
    let first_job = enqueue(&mut store, run, &first, now);
    let second_job = enqueue(&mut store, run, &second, now);
    let step = claim_gather(&mut store, &[REPO], now);
    assert_eq!(step.job, first_job);
    submit(
        &mut store,
        &step,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
        now,
    );
    let verify = claim_verify(&mut store, now).expect("a verify step");
    assert_eq!(verify.job, first_job);

    store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    for job in [first_job, second_job] {
        let (state, outcome): (String, String) = store
            .conn
            .query_row(
                "SELECT state, json_extract(stats, '$.outcome') FROM jobs WHERE id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "done");
        assert_eq!(outcome, "cancelled");
    }
    let error = store
        .submit_step(
            first_job,
            &verify.lease,
            &json!({"result": "supported", "quotes": [], "reason": "no"}).to_string(),
            &settings(),
            now,
        )
        .unwrap_err();
    assert!(matches!(error, StoreError::LeaseLost(_)), "{error:?}");
    assert_eq!(
        load_record(&store.conn, &first.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Unverified
    );

    let mut store = Store::open_in_memory().unwrap();
    let first = make_check_record(&mut store, "First", "The first record.", REPO, Vec::new());
    let second = make_check_record(&mut store, "Second", "The second record.", REPO, Vec::new());
    let run = run_row(&store, now);
    let first_job = enqueue(&mut store, run, &first, now);
    let second_job = enqueue(&mut store, run, &second, now);
    let (seq, _) = add_run_change(
        &mut store,
        run,
        &first,
        alias_state(&first.state),
        Action::Consolidate,
        None,
    );
    store
        .revert_consolidation(run, Some(seq), "laptop", now)
        .unwrap();
    let second_state: String = store
        .conn
        .query_row(
            "SELECT state FROM jobs WHERE id = ?1",
            [second_job],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(second_state, "pending");
    let first_state: String = store
        .conn
        .query_row("SELECT state FROM jobs WHERE id = ?1", [first_job], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(first_state, "done");
}

#[test]
fn unavailable_repo_checks_do_not_starve_others() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let run = run_row(&store, now);
    for index in 0..201 {
        let record = make_check_record(
            &mut store,
            &format!("Missing {index}"),
            "A record for a repo no worker has.",
            "github.com/acme/x",
            Vec::new(),
        );
        super::enqueue_check(
            &store.conn,
            run,
            &record,
            &["term".to_string()],
            &[],
            "check",
            now,
        )
        .unwrap();
    }
    let api = make_check_record(
        &mut store,
        "API",
        "The API listens on port 7878.",
        REPO,
        Vec::new(),
    );
    enqueue(&mut store, run, &api, now);
    let other = make_check_record(&mut store, "Other", "Another record.", REPO, Vec::new());
    enqueue(&mut store, run, &other, now);
    let step = claim_gather(&mut store, &[REPO], now);
    assert_eq!(step.job, enqueue_id(&store, &api.id));
    submit(
        &mut store,
        &step,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
        now,
    );
    let verify = claim_verify(&mut store, now).expect("the verify job");
    assert_eq!(verify.step, "verify");
}

fn enqueue_id(store: &Store, record: &str) -> i64 {
    store
        .conn
        .query_row(
            "SELECT id FROM jobs WHERE job_type = 'repo_check' AND record_id = ?1",
            [record],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn verify_prompt_holds_the_whole_claim() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-01T00:00:00Z");
    let body = format!("{}the cache TTL is 90 s", "x".repeat(10_000));
    let record = make_check_record(&mut store, "Cache", &body, REPO, Vec::new());
    let run = run_row(&store, now);
    enqueue(&mut store, run, &record, now);
    let step = claim_gather(&mut store, &[REPO], now);
    submit(
        &mut store,
        &step,
        &evidence_json(REPO, COMMIT, "2026-12-01T00:00:00Z", "port = 7878"),
        now,
    );
    let step = claim_verify(&mut store, now).expect("the verify step");
    assert!(step.prompt.contains("the cache TTL is 90 s"));

    let too_small = store
        .conn
        .query_row(
            "SELECT id FROM jobs WHERE job_type = 'repo_check' AND step = 'verify'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    let lease: String = store
        .conn
        .query_row("SELECT lease FROM jobs WHERE id = ?1", [too_small], |row| {
            row.get(0)
        })
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE jobs SET state = 'pending', step = 'verify', lease = NULL, lease_expires_at = NULL
             WHERE id = ?1",
            [too_small],
        )
        .unwrap();
    let _ = lease;
    assert!(
        store
            .claim_step_with_repos("worker", &offers(100), &[], &settings(), now)
            .unwrap()
            .is_none()
    );
    let (state, retry, error): (String, Option<String>, Option<String>) = store
        .conn
        .query_row(
            "SELECT state, retry_at, last_error FROM jobs WHERE id = ?1",
            [too_small],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, "failed");
    assert!(retry.is_some());
    assert!(error.unwrap_or_default().contains("verify input needs"));
    assert_eq!(
        load_record(&store.conn, &record.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Unverified
    );
}
