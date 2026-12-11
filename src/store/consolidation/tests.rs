use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::{ClaimRequest, ClaimedStep, ProviderOffer};
use crate::config::{JobSettings, ToolResults};
use crate::consolidate::{
    BODY_CUT, Base, ConsolidationProgress, ItemInput, MAX_RECOMPUTES, Op, Proposal, StoredReport,
};
use crate::extract::prompt::{EXTRACT_MARKER, JUDGE_MARKER};
use crate::model::{
    Action, Author, Change, Link, Quote, RecordContent, RecordState, Source, Status,
};
use crate::store::records::load_record;
use crate::store::search::SearchParams;
use crate::store::{Store, StoreError, run_migrations, schema};
use crate::worker::JobHost;

const T0: &str = "2026-09-01T00:00:00Z";

fn insert_job(store: &Store, job_type: &str, state: &str, record: Option<&str>) {
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
             VALUES (?1, ?2, '2026-12-01T00:00:00Z', 'gather', '{}',
                     '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', ?3)",
            params![job_type, state, record],
        )
        .unwrap();
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn t_run() -> Timestamp {
    at(T0) + Duration::from_secs(100 * 24 * 60 * 60)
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

fn offers() -> Vec<ProviderOffer> {
    vec![ProviderOffer {
        name: "p".to_string(),
        max_input_chars: 32_000,
    }]
}

fn seed_session(
    store: &mut Store,
    id: &str,
    repo: Option<&str>,
    turns: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns.first().and_then(|turn| turn.1).unwrap_or(at(T0));
    let meta = crate::store::sessions::SessionMeta {
        harness: crate::model::Harness::Claude,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: repo.map(str::to_string),
        started_at,
    };
    let mut cleaned = Vec::new();
    for (author, time, text) in turns {
        cleaned.push(crate::model::Turn {
            author: *author,
            at: *time,
            text: text.to_string(),
        });
    }
    store
        .append_turns("laptop", &meta, 0, &cleaned, at(T0))
        .unwrap();
}

fn finding(kind: &str, title: &str, body: &str, quote: &str) -> Value {
    json!({
        "kind": kind,
        "title": title,
        "body": body,
        "aliases": [],
        "valid_from": null,
        "valid_until": null,
        "links": [],
        "quotes": [{"turn": 0, "text": quote, "states_fact": true}],
    })
}

fn settings_with_routes(routes: &[(&str, &str)]) -> JobSettings {
    let mut settings = settings();
    for (job, provider) in routes {
        settings
            .routes
            .insert(job.to_string(), provider.to_string());
    }

    settings
}

/// Extracts findings through the real queue so records have session sources and
/// session summaries.
fn extract_session(
    store: &mut Store,
    id: &str,
    repo: Option<&str>,
    turns: &[(Author, Option<Timestamp>, &str)],
    findings: &[(&str, &str, &str)],
    now: Timestamp,
) {
    seed_session(store, id, repo, turns);
    let quote = turns.first().map(|turn| turn.2).unwrap_or("fact");
    let settings = settings();
    let offers = offers();
    for _ in 0..50 {
        let Some(step) = store.claim_step("worker", &offers, &settings, now).unwrap() else {
            break;
        };
        let output = if step.system.starts_with(EXTRACT_MARKER) {
            let values: Vec<Value> = findings
                .iter()
                .map(|(kind, title, body)| finding(kind, title, body, quote))
                .collect();
            json!({"summary": format!("summary of {id}"), "findings": values}).to_string()
        } else if step.system.starts_with(JUDGE_MARKER) {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let decisions: Vec<Value> = message["findings"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|item| json!({"finding": item["finding"], "relation": "new", "record": null}))
                .collect();
            json!({"decisions": decisions}).to_string()
        } else {
            panic!("unexpected extraction step {}", step.step);
        };
        store
            .submit_step(step.job, &step.lease, &output, &settings, now)
            .unwrap();
    }
}

fn record_by_title(store: &Store, title: &str) -> crate::store::StoredRecord {
    let id: Option<String> = store
        .conn
        .query_row("SELECT id FROM records WHERE title = ?1", [title], |row| {
            row.get(0)
        })
        .optional()
        .unwrap();
    let Some(id) = id else {
        let mut statement = store
            .conn
            .prepare("SELECT title FROM records ORDER BY seq")
            .unwrap();
        let titles: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        panic!("no record titled {title}; have {titles:?}");
    };
    load_record(&store.conn, &id, None).unwrap().unwrap()
}

fn versions(store: &Store, id: &str) -> Vec<(i64, String)> {
    let mut statement = store
        .conn
        .prepare(
            "SELECT version, action FROM record_versions WHERE record_id = ?1 ORDER BY version",
        )
        .unwrap();
    let rows = statement
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();

    rows.collect::<Result<_, _>>().unwrap()
}

fn change_rows(store: &Store, run: i64) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM consolidation_changes WHERE run_job = ?1",
            [run],
            |row| row.get(0),
        )
        .unwrap()
}

fn run_state(store: &Store, run: i64) -> (String, Option<String>) {
    store
        .conn
        .query_row(
            "SELECT state, last_error FROM jobs WHERE id = ?1",
            [run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

struct ItemView {
    record: String,
    handle: String,
    candidates: Vec<(String, String)>,
}

fn items(prompt: &str) -> Vec<ItemView> {
    let message: Value = serde_json::from_str(prompt).expect("a JSON prompt");
    let mut items = Vec::new();
    for item in message["items"].as_array().cloned().unwrap_or_default() {
        let record = &item["record"];
        let mut candidates = Vec::new();
        for candidate in item["candidates"].as_array().cloned().unwrap_or_default() {
            candidates.push((
                candidate["title"].as_str().unwrap_or("").to_string(),
                candidate["handle"].as_str().unwrap_or("").to_string(),
            ));
        }
        items.push(ItemView {
            record: record["title"].as_str().unwrap_or("").to_string(),
            handle: record["handle"].as_str().unwrap_or("").to_string(),
            candidates,
        });
    }

    items
}

fn candidate_handle(prompt: &str, title: &str) -> Option<String> {
    for item in items(prompt) {
        if item.record == title {
            return Some(item.handle);
        }
    }
    for item in items(prompt) {
        for (candidate, handle) in &item.candidates {
            if candidate == title {
                return Some(handle.clone());
            }
        }
    }

    None
}

fn handle_of(prompt: &str, title: &str) -> Option<String> {
    candidate_handle(prompt, title)
}

/// Two handles only when both records sit in one item, so a merge proposal is valid.
fn pair_in_item(prompt: &str, a: &str, b: &str) -> Option<(String, String)> {
    for item in items(prompt) {
        if item.record == a {
            for (candidate, handle) in &item.candidates {
                if candidate == b {
                    return Some((item.handle.clone(), handle.clone()));
                }
            }
        }
        if item.record == b {
            for (candidate, handle) in &item.candidates {
                if candidate == a {
                    return Some((handle.clone(), item.handle.clone()));
                }
            }
        }
    }

    None
}

/// The AC1 review answer, keyed by the titles the prompt carries.
fn ac1_review(prompt: &str) -> String {
    let mut merges = Vec::new();
    let mut contradictions = Vec::new();
    let mut durable = Vec::new();
    for item in items(prompt) {
        if item.record == "Deploy cadence" {
            for (candidate, handle) in &item.candidates {
                if candidate == "Deploy cadence weekly" {
                    merges.push(json!({
                        "records": [item.handle, handle],
                        "reason": "both say deploys happen weekly",
                    }));
                }
            }
        }
        if item.record == "API port is 8080" {
            for (candidate, handle) in &item.candidates {
                if candidate == "API port is 7878" {
                    contradictions.push(json!({
                        "records": [item.handle, handle],
                        "reason": "the port cannot be both",
                    }));
                }
            }
        }
    }
    if let (Some(a), Some(e)) = (
        handle_of(prompt, "Deploy cadence"),
        handle_of(prompt, "Release notes go to the wiki"),
    ) {
        durable.push(json!({
            "from": [a, e],
            "kind": "fact",
            "title": "Release process",
            "body": "Deploys are weekly and release notes go to the wiki.",
            "aliases": [],
            "valid_from": null,
            "valid_until": null,
            "reason": "both records describe the release process",
        }));
    }

    json!({
        "merges": merges,
        "contradictions": contradictions,
        "durable": durable,
        "trivial": [],
        "checks": [],
    })
    .to_string()
}

fn drive(store: &mut Store, now: Timestamp, answer: &dyn Fn(&ClaimedStep) -> String) -> usize {
    let settings = settings();
    let offers = offers();
    let mut steps = 0;
    while let Some(step) = store.claim_step("worker", &offers, &settings, now).unwrap() {
        let output = answer(&step);
        store
            .submit_step(step.job, &step.lease, &output, &settings, now)
            .unwrap();
        steps += 1;
        assert!(steps < 60, "the run did not converge");
    }

    steps
}

fn ac1_fixture(store: &mut Store) {
    let user = Author::Assistant;
    let turn = Some(at(T0));
    extract_session(
        store,
        "s1",
        None,
        &[(user, turn, "deploy notes")],
        &[
            (
                "fact",
                "Deploy cadence",
                "Production deploys happen weekly.",
            ),
            (
                "fact",
                "Deploy cadence weekly",
                "Deploys happen every week on Thursday.",
            ),
            ("fact", "API port is 8080", "The API listens on port 8080."),
            ("fact", "Q3 freeze", "There is a freeze in Q3."),
            ("fact", "Old build flag", "The old build flag is still set."),
        ],
        at(T0),
    );
    extract_session(
        store,
        "s2",
        None,
        &[(user, turn, "more deploy notes")],
        &[
            (
                "fact",
                "Deploy cadence",
                "Production deploys happen weekly.",
            ),
            ("fact", "API port is 7878", "The API listens on port 7878."),
            (
                "fact",
                "Release notes go to the wiki",
                "Release notes are published on the wiki.",
            ),
        ],
        at(T0),
    );
    let c = record_by_title(store, "Q3 freeze");
    let mut content = c.state.content.clone();
    content.valid_until = Some(at("2026-10-21T00:00:00Z"));
    store
        .write_version(
            &c.id,
            c.version,
            RecordState {
                content,
                ..c.state.clone()
            },
            &Change {
                action: Action::Edit,
                device: Some("owner".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    let used = t_run() - Duration::from_secs(24 * 60 * 60);
    for title in [
        "Deploy cadence",
        "Deploy cadence weekly",
        "API port is 8080",
        "API port is 7878",
        "Q3 freeze",
        "Release notes go to the wiki",
    ] {
        let record = record_by_title(store, title);
        store
            .conn
            .execute(
                "INSERT INTO record_usage (record_id, search_hits, gets, related_hits, first_used_at, last_used_at)
                 VALUES (?1, 1, 0, 0, ?2, ?2)",
                params![record.id, used.to_string()],
            )
            .unwrap();
    }
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
}

#[test]
fn one_run_applies_every_kind_of_change() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let (run, outcome) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    assert_eq!(outcome, super::StartOutcome::Queued);

    let steps = drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => ac1_review(&step.prompt),
        "expand" | "answer" => "{}".to_string(),
        other => panic!("unexpected step {other}"),
    });
    assert!(steps >= 1);
    assert_eq!(run_state(&store, run).0, "done");

    let a = record_by_title(&store, "Deploy cadence");
    let a2 = record_by_title(&store, "Deploy cadence weekly");
    assert_eq!(a.state.status, Status::Unverified);
    assert!(
        a.state
            .content
            .aliases
            .contains(&"Deploy cadence weekly".to_string())
    );
    assert!(
        a.state
            .sources
            .iter()
            .any(|source| matches!(source, Source::Session { session, .. } if session == "s2"))
    );
    assert_eq!(a2.state.status, Status::Archived);
    assert!(
        a2.state
            .links
            .iter()
            .any(|link| link.link_type == super::MERGED_INTO && link.target == a.id)
    );

    let b = record_by_title(&store, "API port is 8080");
    let b2 = record_by_title(&store, "API port is 7878");
    assert_eq!(b.state.status, Status::Conflict);
    assert_eq!(b2.state.status, Status::Conflict);
    assert!(
        b.state
            .links
            .iter()
            .any(|link| link.link_type == crate::model::CONFLICTS_WITH && link.target == b2.id)
            || b2
                .state
                .links
                .iter()
                .any(|link| link.link_type == crate::model::CONFLICTS_WITH && link.target == b.id)
    );

    assert_eq!(
        record_by_title(&store, "Q3 freeze").state.status,
        Status::Outdated
    );
    assert_eq!(
        record_by_title(&store, "Old build flag").state.status,
        Status::Archived
    );

    let durable = record_by_title(&store, "Release process");
    assert_eq!(durable.state.status, Status::Unverified);
    assert!(durable.state.links.iter().any(|link| link.target == a.id));
    assert!(
        durable
            .state
            .links
            .iter()
            .any(|link| link.target == record_by_title(&store, "Release notes go to the wiki").id)
    );
    assert!(
        durable
            .state
            .sources
            .iter()
            .any(|source| matches!(source, Source::Session { .. }))
    );

    for record in [&a, &b, &b2, &durable] {
        let count = versions(&store, &record.id)
            .iter()
            .filter(|(_, action)| action == "consolidate")
            .count();
        assert_eq!(count, 1, "{} has {count} consolidate versions", record.id);
    }
    assert!(change_rows(&store, run) >= 5);

    let report = store.consolidation_report(run).unwrap().expect("a report");
    assert!(report.changes.iter().any(|change| change.record == a.id));
    for change in &report.changes {
        assert!(
            !change.operations.is_empty(),
            "change {} has no operation",
            change.seq
        );
        for operation in &change.operations {
            assert!(!operation.reason.is_empty(), "{operation:?}");
            assert!(!operation.evidence.is_empty(), "{operation:?}");
        }
    }
    assert!(
        report
            .changes
            .iter()
            .any(|change| change.from_version.is_none()),
        "the created record has no change"
    );
}

#[test]
fn zero_result_query_becomes_an_alias_and_unanswered_is_a_gap() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[(
            "fact",
            "Deploy cadence",
            "Production deploys happen every Thursday.",
        )],
        at(T0),
    );
    let record = record_by_title(&store, "Deploy cadence");
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('licence of the font', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let before = store
        .search(&SearchParams {
            query: "shipping frequency".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 10,
        })
        .unwrap();
    assert!(before.is_empty());

    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => "{}".to_string(),
        "expand" => json!({"queries": [
            {"query": "q1", "searches": ["deploy cadence"]},
            {"query": "q2", "searches": ["font licence"]}
        ]})
        .to_string(),
        "answer" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let mut answers = Vec::new();
            for query in message["queries"].as_array().cloned().unwrap_or_default() {
                let handle = &query["handle"];
                let text = query["text"].as_str().unwrap_or("");
                let candidates = query["candidates"].as_array().cloned().unwrap_or_default();
                if text == "shipping frequency" {
                    assert!(
                        !candidates.is_empty(),
                        "no candidates for the answered query"
                    );
                    answers.push(json!({"query": handle, "record": candidates[0]["handle"], "reason": "same topic"}));
                } else {
                    assert!(candidates.is_empty());
                }
            }
            json!({"answers": answers}).to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let after = store
        .search(&SearchParams {
            query: "shipping frequency".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 10,
        })
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, record.id);
    assert_eq!(after[0].match_kind, crate::api::MatchKind::Alias);
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(
        report
            .gaps
            .iter()
            .any(|gap| gap.query == "licence of the font")
    );

    let (next, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" | "expand" | "answer" => "{}".to_string(),
        other => panic!("unexpected step {other}"),
    });
    let report = store.consolidation_report(next).unwrap().unwrap();
    assert_eq!(
        report.inputs.queries, 0,
        "the watermark let queries in again"
    );
}

#[test]
fn a_recomputed_answer_batch_keeps_one_decision_per_query() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy and font notes")],
        &[
            (
                "fact",
                "Deploy cadence",
                "Production deploys happen every Thursday.",
            ),
            (
                "fact",
                "Font licence",
                "The heading font is licensed under the OFL.",
            ),
        ],
        at(T0),
    );
    for query in ["shipping frequency", "typeface terms"] {
        store
            .conn
            .execute(
                "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
                 VALUES (?1, NULL, 0, 0, 'laptop', ?2)",
                params![query, T0],
            )
            .unwrap();
    }
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let deploy = record_by_title(&store, "Deploy cadence");
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let expand = |prompt: &str| {
        let message: Value = serde_json::from_str(prompt).unwrap();
        let queries: Vec<Value> = message["queries"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|query| {
                json!({"query": query["handle"], "searches": ["deploy cadence", "font licence"]})
            })
            .collect();
        json!({"queries": queries}).to_string()
    };
    let answer = |prompt: &str, typeface: Option<&str>| {
        let message: Value = serde_json::from_str(prompt).unwrap();
        let mut answers = Vec::new();
        for query in message["queries"].as_array().cloned().unwrap_or_default() {
            let wanted = if query["text"] == "shipping frequency" {
                Some("Deploy cadence")
            } else {
                typeface
            };
            let candidates = query["candidates"].as_array().cloned().unwrap_or_default();
            let record = wanted
                .and_then(|title| {
                    candidates
                        .iter()
                        .find(|candidate| candidate["title"] == title)
                })
                .map(|candidate| candidate["handle"].clone())
                .unwrap_or(Value::Null);
            answers.push(json!({"query": query["handle"], "record": record, "reason": "checked"}));
        }
        json!({"answers": answers}).to_string()
    };
    let edit_deploy = |store: &mut Store| {
        let head = load_record(&store.conn, &deploy.id, None).unwrap().unwrap();
        let mut edited = head.state.clone();
        edited.content.body = "Production deploys happen every Tuesday.".to_string();
        store
            .write_version(
                &deploy.id,
                head.version,
                edited,
                &Change {
                    action: Action::Edit,
                    device: Some("laptop".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
    };
    loop {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .expect("the run reaches its answers");
        let output = match step.step.as_str() {
            "review" => "{}".to_string(),
            "expand" => expand(&step.prompt),
            "answer" => answer(&step.prompt, Some("Font licence")),
            other => panic!("unexpected step {other}"),
        };
        if step.step == "answer" {
            // The answered record changes before the answers are applied.
            edit_deploy(&mut store);
        }
        store
            .submit_step(step.job, &step.lease, &output, &settings, now)
            .unwrap();
        if step.step == "answer" {
            break;
        }
    }

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "answer", "the stale answer was not asked again");
    store
        .submit_step(
            step.job,
            &step.lease,
            &answer(&step.prompt, None),
            &settings,
            now,
        )
        .unwrap();
    drive(&mut store, now, &|_| "{}".to_string());

    let font = record_by_title(&store, "Font licence");
    let aliased = font
        .state
        .content
        .aliases
        .iter()
        .any(|alias| alias == "typeface terms");
    let report = store.consolidation_report(run).unwrap().unwrap();
    let gap = report.gaps.iter().any(|gap| gap.query == "typeface terms");
    assert!(gap, "the last answer left the query unanswered");
    assert!(
        !aliased,
        "an answer replaced on recompute was still applied"
    );
    assert!(
        record_by_title(&store, "Deploy cadence")
            .state
            .content
            .aliases
            .iter()
            .any(|alias| alias == "shipping frequency")
    );
}

#[test]
fn alias_follows_a_merge() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[
            ("fact", "Deploy cadence", "Deploys happen weekly."),
            ("fact", "Deploy cadence again", "Deploys happen every week."),
        ],
        at(T0),
    );
    extract_session(
        &mut store,
        "s2",
        None,
        &[(Author::Assistant, Some(at(T0)), "more deploy cadence notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    let a = record_by_title(&store, "Deploy cadence");
    let b = record_by_title(&store, "Deploy cadence again");
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => match pair_in_item(&step.prompt, "Deploy cadence", "Deploy cadence again") {
            Some((a, b)) => json!({"merges": [
                {"records": [a, b], "reason": "the same cadence"}
            ]})
            .to_string(),
            None => "{}".to_string(),
        },
        "expand" => {
            json!({"queries": [{"query": "q1", "searches": ["deploy cadence"]}]}).to_string()
        }
        "answer" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let query = &message["queries"][0];
            let candidates = query["candidates"].as_array().cloned().unwrap_or_default();
            let b_handle = candidates
                .iter()
                .find(|candidate| candidate["title"] == "Deploy cadence again")
                .map(|candidate| candidate["handle"].clone());
            json!({"answers": [{"query": query["handle"], "record": b_handle, "reason": "same cadence"}]})
                .to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let a = load_record(&store.conn, &a.id, None).unwrap().unwrap();
    assert!(
        a.state
            .content
            .aliases
            .contains(&"shipping frequency".to_string())
    );
    let after = store
        .search(&SearchParams {
            query: "shipping frequency".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 10,
        })
        .unwrap();
    assert_eq!(after[0].id, a.id);
    assert_eq!(after[0].match_kind, crate::api::MatchKind::Alias);
    let b = load_record(&store.conn, &b.id, None).unwrap().unwrap();
    assert_eq!(b.state.status, Status::Archived);
}

#[test]
fn assistant_only_claim_stays_unverified() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(
            Author::Assistant,
            Some(at(T0)),
            "assistant says the port is 9999",
        )],
        &[("fact", "Assistant claim", "The port is 9999.")],
        at(T0),
    );
    let claim = record_by_title(&store, "Assistant claim");
    let confirmed = make_record(
        &mut store,
        "Confirmed claim",
        "The port is 9998.",
        "global",
        Status::Confirmed,
        Vec::new(),
        at(T0),
        Some(at("2027-03-20T00:00:00Z")),
    );
    let now = t_run();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| {
        if step.step != "review" {
            return "{}".to_string();
        }
        let handle = handle_of(&step.prompt, "Assistant claim");
        let Some(handle) = handle else {
            return "{}".to_string();
        };
        json!({
            "durable": [{
                "from": [handle], "kind": "fact", "title": "Derived claim",
                "body": "The port is 9999.", "status": "confirmed", "reason": "derived"
            }],
            "merges": [{
                "records": [handle, handle_of(&step.prompt, "Confirmed claim").unwrap()],
                "reason": "try to borrow trust"
            }]
        })
        .to_string()
    });

    assert_eq!(
        record_by_title(&store, "Assistant claim").state.status,
        Status::Unverified
    );
    assert_eq!(
        record_by_title(&store, "Derived claim").state.status,
        Status::Unverified
    );
    assert_eq!(
        record_by_title(&store, "Confirmed claim").state.status,
        Status::Confirmed
    );
    assert_eq!(
        record_by_title(&store, "Confirmed claim")
            .state
            .content
            .valid_until,
        Some(at("2027-03-20T00:00:00Z"))
    );
    assert_eq!(claim.state.status, Status::Unverified);
    assert_eq!(confirmed.state.status, Status::Confirmed);
}

#[allow(clippy::too_many_arguments)]
fn make_record(
    store: &mut Store,
    title: &str,
    body: &str,
    scope: &str,
    status: Status,
    sources: Vec<Source>,
    _now: Timestamp,
    valid_until: Option<Timestamp>,
) -> crate::store::StoredRecord {
    let state = RecordState {
        content: RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: scope.to_string(),
            valid_from: None,
            valid_until,
        },
        status,
        sources,
        links: Vec::new(),
    };
    store
        .create_record(
            state,
            &Change {
                action: Action::Add,
                device: Some("test".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    record_by_title(store, title)
}

fn session_source(text: &str, at_text: &str) -> Source {
    Source::Session {
        harness: "claude".to_string(),
        session: "seed".to_string(),
        quotes: vec![Quote {
            author: Author::User,
            at: Some(at(at_text)),
            text: text.to_string(),
        }],
        added_at: at(at_text),
    }
}

#[test]
fn conflict_group_settles_when_evidence_decides() {
    let mut store = Store::open_in_memory().unwrap();
    let a = make_record(
        &mut store,
        "Older",
        "Older claim.",
        "global",
        Status::Conflict,
        vec![session_source("older", "2026-09-01T00:00:00Z")],
        at(T0),
        None,
    );
    let b = make_record(
        &mut store,
        "Newer",
        "Newer claim.",
        "global",
        Status::Conflict,
        vec![session_source("newer", "2026-09-02T00:00:00Z")],
        at(T0),
        None,
    );
    let link = Link {
        link_type: crate::model::CONFLICTS_WITH.to_string(),
        target: b.id.clone(),
    };
    let mut a_state = a.state.clone();
    a_state.links.push(link.clone());
    store
        .write_version(
            &a.id,
            a.version,
            a_state,
            &Change {
                action: Action::Link,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    let now = t_run();
    let owner = crate::model::Source::Owner {
        note: None,
        added_at: now,
    };
    let a = record_by_title(&store, "Older");
    let mut confirmed = a.state.clone();
    confirmed.status = Status::Confirmed;
    confirmed.sources.push(owner);
    store
        .write_version(
            &a.id,
            a.version,
            confirmed,
            &Change {
                action: Action::Confirm,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|_| "{}".to_string());

    let a = load_record(&store.conn, &a.id, None).unwrap().unwrap();
    let b = load_record(&store.conn, &b.id, None).unwrap().unwrap();
    assert_eq!(a.state.status, Status::Confirmed);
    assert_eq!(b.state.status, Status::Outdated);
    assert!(
        a.state
            .links
            .iter()
            .any(|link| link.link_type == crate::model::SUPERSEDES && link.target == b.id)
    );
}

#[test]
fn record_changed_during_the_run_is_reviewed_again() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[
            ("fact", "Deploy cadence", "Deploys happen weekly."),
            ("fact", "Deploy cadence again", "Deploys happen every week."),
        ],
        at(T0),
    );
    extract_session(
        &mut store,
        "s2",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence confirmed")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    let target = record_by_title(&store, "Deploy cadence again");
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('unknown topic', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    let merge = |prompt: &str| match pair_in_item(prompt, "Deploy cadence", "Deploy cadence again")
    {
        Some((a, b)) => {
            json!({"merges": [{"records": [a, b], "reason": "same cadence"}]}).to_string()
        }
        None => "{}".to_string(),
    };
    store
        .submit_step(step.job, &step.lease, &merge(&step.prompt), &settings, now)
        .unwrap();

    let mut target_head = load_record(&store.conn, &target.id, None).unwrap().unwrap();
    let mut content = target_head.state.content.clone();
    content.body = "Deploys happen every week, edited.".to_string();
    store
        .write_version(
            &target.id,
            target_head.version,
            RecordState {
                content,
                ..target_head.state.clone()
            },
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(
        step.step, "expand",
        "submit applied before the change could land"
    );
    store
        .submit_step(
            step.job,
            &step.lease,
            &json!({"queries": [{"query": "q1", "searches": ["zzz nothing"]}]}).to_string(),
            &settings,
            now,
        )
        .unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    assert!(
        step.prompt.contains("Deploy cadence again"),
        "the stale record was not reviewed again"
    );
    store
        .submit_step(step.job, &step.lease, &merge(&step.prompt), &settings, now)
        .unwrap();
    let mut steps = 0;
    while let Some(step) = store.claim_step("worker", &offers, &settings, now).unwrap() {
        store
            .submit_step(step.job, &step.lease, "{}", &settings, now)
            .unwrap();
        steps += 1;
        assert!(steps < 20);
    }

    target_head = load_record(&store.conn, &target.id, None).unwrap().unwrap();
    assert_eq!(target_head.state.status, Status::Archived);
}

#[test]
fn a_replayed_batch_is_checked_against_the_smaller_provider() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let step = store
        .claim_step("worker", &offers(), &settings, now)
        .unwrap()
        .expect("the first review");
    assert_eq!(step.step, "review");

    let later = now + Duration::from_secs(2 * settings.step_timeout_secs + 1);
    store.job_tick(&settings, later).unwrap();
    let small = vec![ProviderOffer {
        name: "p".to_string(),
        max_input_chars: 1_000,
    }];

    let replayed = store
        .claim_step("worker", &small, &settings, later)
        .unwrap();

    if let Some(step) = &replayed {
        let system = match step.step.as_str() {
            "review" => ck_review_system(),
            "expand" => ck_expand_system(),
            _ => ck_answer_system(),
        };
        assert!(
            step.prompt.chars().count() + system.chars().count() + 40 <= 1_000,
            "a replayed prompt is over the provider's limit"
        );
    }
    assert!(
        replayed.is_none(),
        "the oversized replayed batch was claimed again"
    );
}

fn ck_review_system() -> &'static str {
    crate::consolidate::prompt::REVIEW_SYSTEM
}

fn ck_expand_system() -> &'static str {
    crate::consolidate::prompt::EXPAND_SYSTEM
}

fn ck_answer_system() -> &'static str {
    crate::consolidate::prompt::ANSWER_SYSTEM
}

#[test]
fn a_dropped_connection_retries_the_run_but_a_bad_answer_waits_for_the_schedule() {
    // A transport failure resumes the run on its own; a run that failed for
    // another reason waits for the next schedule slot.
    for (error, retries) in [
        ("provider deepseek: io: Peer disconnected", true),
        ("provider deepseek: timeout: global", true),
        ("provider deepseek: HTTP 503: Service is too busy.", true),
        ("provider deepseek: empty response", true),
        (
            "provider deepseek: model output is not a JSON object",
            false,
        ),
    ] {
        let mut store = Store::open_in_memory().unwrap();
        extract_session(
            &mut store,
            "s1",
            None,
            &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
            &[("fact", "Deploy cadence", "Deploys happen weekly.")],
            at(T0),
        );
        let now = t_run();
        let settings = settings();
        let offers = offers();
        let (run, _) = store
            .start_consolidation(super::Trigger::Manual, 90, now)
            .unwrap();
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap();
        let before: i64 = store
            .conn
            .query_row(
                "SELECT json_extract(progress, '$.next_record') FROM jobs WHERE id = ?1",
                [run],
                |row| row.get(0),
            )
            .unwrap();
        store
            .fail_step(step.job, &step.lease, error, &settings, now)
            .unwrap();
        assert_eq!(run_state(&store, run).0, "failed");
        let retry_at: Option<String> = store
            .conn
            .query_row("SELECT retry_at FROM jobs WHERE id = ?1", [run], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            retry_at.is_some(),
            retries,
            "retry_at for {error}: {retry_at:?}"
        );

        store
            .job_tick(&settings, now + Duration::from_secs(3600))
            .unwrap();
        let (state, _) = run_state(&store, run);
        assert_eq!(state == "pending", retries, "{error}");
        if retries {
            let after: i64 = store
                .conn
                .query_row(
                    "SELECT json_extract(progress, '$.next_record') FROM jobs WHERE id = ?1",
                    [run],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(after, before, "a retried run keeps its progress");
        }
    }
}

#[test]
fn provider_failure_applies_nothing() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[
            ("fact", "Deploy cadence", "Deploys happen weekly."),
            ("fact", "Deploy cadence again", "Deploys happen every week."),
        ],
        at(T0),
    );
    extract_session(
        &mut store,
        "s2",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence confirmed")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    let (a, b) = pair_in_item(&step.prompt, "Deploy cadence", "Deploy cadence again")
        .expect("both records in one review item");
    store
        .submit_step(
            step.job,
            &step.lease,
            &json!({"merges": [{"records": [a, b], "reason": "same cadence"}]}).to_string(),
            &settings,
            now,
        )
        .unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "expand");
    store
        .fail_step(step.job, &step.lease, "provider down", &settings, now)
        .unwrap();

    let (state, _) = run_state(&store, run);
    assert_eq!(state, "failed");
    let retry: Option<String> = store
        .conn
        .query_row("SELECT retry_at FROM jobs WHERE id = ?1", [run], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(retry, None);
    assert_eq!(change_rows(&store, run), 0);
    let target = record_by_title(&store, "Deploy cadence again");
    assert_eq!(target.state.status, Status::Unverified);

    store
        .job_tick(&settings, now + Duration::from_secs(24 * 60 * 60))
        .unwrap();
    assert_eq!(run_state(&store, run).0, "failed");

    let (same, outcome) = store
        .start_consolidation(
            super::Trigger::Manual,
            90,
            now + Duration::from_secs(24 * 60 * 60),
        )
        .unwrap();
    assert_eq!(same, run);
    assert_eq!(outcome, super::StartOutcome::Retried);
    drive(
        &mut store,
        now + Duration::from_secs(24 * 60 * 60),
        &|step| match step.step.as_str() {
            "review" => "{}".to_string(),
            "expand" => {
                json!({"queries": [{"query": "q1", "searches": ["deploy cadence"]}]}).to_string()
            }
            "answer" => "{}".to_string(),
            other => panic!("unexpected step {other}"),
        },
    );
    assert_eq!(
        record_by_title(&store, "Deploy cadence again").state.status,
        Status::Archived
    );
}

#[test]
fn malformed_review_answer_is_redone_then_fails() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    for _ in 0..3 {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap();
        assert_eq!(step.step, "review");
        store
            .submit_step(step.job, &step.lease, "not json", &settings, now)
            .unwrap();
    }

    assert_eq!(run_state(&store, run).0, "failed");
}

#[test]
fn a_retried_run_gets_a_fresh_redo_budget() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    for _ in 0..3 {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap();
        store
            .submit_step(step.job, &step.lease, "not json", &settings, now)
            .unwrap();
    }
    assert_eq!(run_state(&store, run).0, "failed");

    let later = now + Duration::from_secs(24 * 60 * 60);
    let (retried, outcome) = store
        .start_consolidation(super::Trigger::Manual, 90, later)
        .unwrap();
    assert_eq!(retried, run);
    assert_eq!(outcome, super::StartOutcome::Retried);

    let step = store
        .claim_step("worker", &offers, &settings, later)
        .unwrap()
        .unwrap();
    store
        .submit_step(step.job, &step.lease, "not json", &settings, later)
        .unwrap();
    assert_eq!(
        run_state(&store, run).0,
        "pending",
        "the retry spent its whole redo budget on the first bad answer"
    );
}

#[test]
fn a_run_retried_as_a_job_gets_a_fresh_redo_budget() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    for _ in 0..3 {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap();
        store
            .submit_step(step.job, &step.lease, "not json", &settings, now)
            .unwrap();
    }
    assert_eq!(run_state(&store, run).0, "failed");

    let later = now + Duration::from_secs(24 * 60 * 60);
    store.retry_job(run, later).unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, later)
        .unwrap()
        .unwrap();
    store
        .submit_step(step.job, &step.lease, "not json", &settings, later)
        .unwrap();
    assert_eq!(
        run_state(&store, run).0,
        "pending",
        "`ck jobs retry` left the run one parse attempt"
    );
}

#[test]
fn unused_waits_for_a_full_usage_window() {
    let mut store = Store::open_in_memory().unwrap();
    let record = make_record(
        &mut store,
        "Old unused",
        "Something unused.",
        "global",
        Status::Unverified,
        Vec::new(),
        at(T0),
        None,
    );
    let now = t_run();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [(now - Duration::from_secs(10 * 24 * 60 * 60)).to_string()],
        )
        .unwrap();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|_| "{}".to_string());
    assert_eq!(
        load_record(&store.conn, &record.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Unverified
    );

    store
        .conn
        .execute(
            "UPDATE usage_state SET generation = generation + 1 WHERE id = 1",
            [],
        )
        .unwrap();
    let later = now + Duration::from_secs(24 * 60 * 60);
    store
        .start_consolidation(super::Trigger::Manual, 90, later)
        .unwrap();
    drive(&mut store, later, &|_| "{}".to_string());
    assert_eq!(
        load_record(&store.conn, &record.id, None)
            .unwrap()
            .unwrap()
            .state
            .status,
        Status::Unverified
    );
    let since: String = store
        .conn
        .query_row(
            "SELECT usage_since FROM consolidation_state WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(since, later.to_string());
}

#[test]
fn superseded_records_are_archived_on_the_next_run() {
    let mut store = Store::open_in_memory().unwrap();
    let old = make_record(
        &mut store,
        "Old rule",
        "The old rule.",
        "global",
        Status::Outdated,
        Vec::new(),
        at(T0),
        None,
    );
    let current = make_record(
        &mut store,
        "New rule",
        "The new rule.",
        "global",
        Status::Unverified,
        Vec::new(),
        at(T0),
        None,
    );
    let mut state = current.state.clone();
    state.links.push(Link {
        link_type: crate::model::SUPERSEDES.to_string(),
        target: old.id.clone(),
    });
    store
        .write_version(
            &current.id,
            current.version,
            state,
            &Change {
                action: Action::Link,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    let now = t_run();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|_| "{}".to_string());

    let old = load_record(&store.conn, &old.id, None).unwrap().unwrap();
    assert_eq!(old.state.status, Status::Archived);
    assert!(old.state.links.is_empty());
    let run_id: i64 = store
        .conn
        .query_row("SELECT MAX(job_id) FROM consolidation_runs", [], |row| {
            row.get(0)
        })
        .unwrap();
    let changes = super::change_views(&store.conn, run_id).unwrap();
    assert!(changes.iter().any(|change| {
        change.record == old.id
            && change
                .operations
                .iter()
                .any(|operation| operation.op == "superseded")
    }));
}

fn raw_record(
    store: &Store,
    id: &str,
    title: &str,
    status: Status,
    valid_until: Option<Timestamp>,
    created_at: Timestamp,
    sources: &[Source],
) {
    let created = created_at.to_string();
    let sources = serde_json::to_string(sources).unwrap();
    let links = "[]";
    let until = valid_until.map(|until| until.to_string());
    store
        .conn
        .execute(
            "INSERT INTO records (id, version, kind, title, title_norm, scope, status,
                                  valid_from, valid_until, created_at, updated_at)
             VALUES (?1, 1, 'fact', ?2, ?3, 'global', ?4, NULL, ?5, ?6, ?6)",
            params![
                id,
                title,
                crate::model::normalize_key(title),
                status.as_str(),
                until,
                created
            ],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO record_versions (record_id, version, kind, title, body, aliases, scope,
                                          status, valid_from, valid_until, sources, links,
                                          created_at, device, action, restored_from)
             VALUES (?1, 1, 'fact', ?2, ?3, '[]', 'global', ?4, NULL, ?5, ?6, ?7, ?8, NULL, 'add', NULL)",
            params![id, title, format!("body of {title}"), status.as_str(), until, sources, links, created],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO records_fts (rowid, title, aliases, body)
             SELECT seq, title, '', ?2 FROM records WHERE id = ?1",
            params![id, format!("body of {title}")],
        )
        .unwrap();
}

fn raw_link(store: &Store, from: &str, link_type: &str, to: &str) {
    store
        .conn
        .execute(
            "INSERT INTO links (from_id, link_type, to_id) VALUES (?1, ?2, ?3)",
            params![from, link_type, to],
        )
        .unwrap();
}

fn report_of(store: &Store, run: i64) -> StoredReport {
    let text: Option<String> = store
        .conn
        .query_row(
            "SELECT report FROM consolidation_runs WHERE job_id = ?1",
            [run],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&text.unwrap_or_else(|| "{}".to_string())).unwrap()
}

fn cursors(store: &Store) -> (String, String, String, String) {
    store
        .conn
        .query_row(
            "SELECT expire_after, settle_after, unused_after, superseded_after
             FROM consolidation_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
}

fn apply_now(store: &Store, now: Timestamp, budget: usize) -> i64 {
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
    let row = crate::store::jobs::load_job(&store.conn, run)
        .unwrap()
        .unwrap();
    let mut progress = ConsolidationProgress::start(90);
    progress.bound = true;
    let transaction = store.conn.unchecked_transaction().unwrap();
    super::apply_run(&transaction, &row, &mut progress, now, budget).unwrap();
    transaction.commit().unwrap();

    run
}

fn status_of(store: &Store, id: &str) -> Status {
    load_record(&store.conn, id, None)
        .unwrap()
        .unwrap()
        .state
        .status
}

#[test]
fn sweeps_progress_with_a_small_budget() {
    let store = Store::open_in_memory().unwrap();
    let sources_a = session_source("a", "2026-09-01T00:00:00Z");
    let sources_b = session_source("b", "2026-09-02T00:00:00Z");
    let sources_c = session_source("c", "2026-09-01T00:00:00Z");
    let sources_d = session_source("d", "2026-09-03T00:00:00Z");
    for (id, title, status) in [
        ("aaaaaaaaaa", "Unresolved A", Status::Conflict),
        ("bbbbbbbbbb", "Unresolved B", Status::Conflict),
        ("cccccccccc", "Settled C", Status::Conflict),
        ("dddddddddd", "Settled D", Status::Conflict),
    ] {
        let sources: &[Source] = match id {
            "aaaaaaaaaa" => &[],
            "bbbbbbbbbb" => &[],
            "cccccccccc" => std::slice::from_ref(&sources_c),
            _ => std::slice::from_ref(&sources_d),
        };
        raw_record(&store, id, title, status, None, at(T0), sources);
    }
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    raw_link(
        &store,
        "cccccccccc",
        crate::model::CONFLICTS_WITH,
        "dddddddddd",
    );
    let _ = (&sources_a, &sources_b);
    let used = t_run() - Duration::from_secs(24 * 60 * 60);
    for id in ["aaaaaaaaaa", "bbbbbbbbbb", "cccccccccc", "dddddddddd"] {
        store
            .conn
            .execute(
                "INSERT INTO record_usage (record_id, search_hits, gets, related_hits, first_used_at, last_used_at)
                 VALUES (?1, 1, 0, 0, ?2, ?2)",
                params![id, used.to_string()],
            )
            .unwrap();
    }
    for (id, title) in [
        ("eeeeeeeeee", "Expired E"),
        ("ffffffffff", "Expired F"),
        ("gggggggggg", "Expired G"),
    ] {
        raw_record(
            &store,
            id,
            title,
            Status::Unverified,
            Some(at("2026-09-10T00:00:00Z")),
            at(T0),
            &[],
        );
    }
    for (id, title) in [
        ("hhhhhhhhhh", "Unused H"),
        ("iiiiiiiiii", "Unused I"),
        ("jjjjjjjjjj", "Unused J"),
    ] {
        raw_record(&store, id, title, Status::Unverified, None, at(T0), &[]);
    }
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let run = apply_now(&store, now, 8);

    let report = report_of(&store, run);
    assert_eq!(
        report.sweeps_unfinished,
        vec![
            "expire".to_string(),
            "settle".to_string(),
            "unused".to_string()
        ]
    );
    assert_eq!(status_of(&store, "eeeeeeeeee"), Status::Outdated);
    assert_eq!(status_of(&store, "ffffffffff"), Status::Outdated);
    assert_eq!(status_of(&store, "gggggggggg"), Status::Unverified);
    assert_eq!(status_of(&store, "hhhhhhhhhh"), Status::Archived);
    assert_eq!(status_of(&store, "iiiiiiiiii"), Status::Archived);
    assert_eq!(status_of(&store, "jjjjjjjjjj"), Status::Unverified);
    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Conflict);
    assert_eq!(status_of(&store, "bbbbbbbbbb"), Status::Conflict);
    assert_eq!(status_of(&store, "cccccccccc"), Status::Conflict);
    let (_, settle_cursor, _, _) = cursors(&store);
    assert!(
        settle_cursor.as_str() < "cccccccccc",
        "the deferred group's representative is behind the cursor"
    );

    apply_now(&store, now, 8);
    assert_eq!(status_of(&store, "gggggggggg"), Status::Outdated);
    assert_eq!(status_of(&store, "jjjjjjjjjj"), Status::Archived);
    assert_eq!(status_of(&store, "cccccccccc"), Status::Outdated);
    assert_eq!(status_of(&store, "dddddddddd"), Status::Unverified);

    apply_now(&store, now, 8);
    let (expire, settle, unused, superseded) = cursors(&store);
    assert_eq!(
        (
            expire.as_str(),
            settle.as_str(),
            unused.as_str(),
            superseded.as_str()
        ),
        ("", "", "", "")
    );
}

#[test]
fn a_conflict_group_larger_than_the_share_is_taken_whole() {
    let store = Store::open_in_memory().unwrap();
    let ids = ["aaaaaaaaaa", "bbbbbbbbbb", "cccccccccc"];
    for (index, id) in ids.iter().enumerate() {
        let source = session_source(
            &format!("claim {index}"),
            &format!("2026-09-0{}T00:00:00Z", index + 1),
        );
        raw_record(
            &store,
            id,
            &format!("Group {index}"),
            Status::Conflict,
            None,
            at(T0),
            std::slice::from_ref(&source),
        );
    }
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    raw_link(
        &store,
        "bbbbbbbbbb",
        crate::model::CONFLICTS_WITH,
        "cccccccccc",
    );
    let used = t_run() - Duration::from_secs(24 * 60 * 60);
    for id in ids {
        store
            .conn
            .execute(
                "INSERT INTO record_usage (record_id, search_hits, gets, related_hits, first_used_at, last_used_at)
                 VALUES (?1, 1, 0, 0, ?2, ?2)",
                params![id, used.to_string()],
            )
            .unwrap();
    }
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    apply_now(&store, now, 8);

    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Outdated);
    assert_eq!(status_of(&store, "bbbbbbbbbb"), Status::Outdated);
    assert_eq!(status_of(&store, "cccccccccc"), Status::Unverified);
}

#[test]
fn settle_group_is_examined_at_its_lowest_conflict_member() {
    let store = Store::open_in_memory().unwrap();
    raw_record(
        &store,
        "aaaaaaaaaa",
        "Confirmed side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("a", "2026-09-01T00:00:00Z")],
    );
    raw_record(
        &store,
        "bbbbbbbbbb",
        "Conflict side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("b", "2026-09-02T00:00:00Z")],
    );
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    let now = t_run();
    let transaction = store.conn.unchecked_transaction().unwrap();
    transaction
        .execute(
            "UPDATE records SET status = 'confirmed' WHERE id = 'aaaaaaaaaa'",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "UPDATE record_versions SET status = 'confirmed' WHERE record_id = 'aaaaaaaaaa'",
            [],
        )
        .unwrap();
    transaction
        .execute("UPDATE records SET version = 2 WHERE id = 'aaaaaaaaaa'", [])
        .unwrap();
    let owner_source = serde_json::to_string(&vec![Source::Owner {
        note: None,
        added_at: now,
    }])
    .unwrap();
    transaction
        .execute(
            "INSERT INTO record_versions (record_id, version, kind, title, body, aliases, scope,
                                          status, valid_from, valid_until, sources, links,
                                          created_at, device, action, restored_from)
             SELECT record_id, 2, kind, title, body, aliases, scope, 'confirmed', valid_from,
                    valid_until, ?2, links, ?1, NULL, 'confirm', NULL
             FROM record_versions WHERE record_id = 'aaaaaaaaaa' AND version = 1",
            params![now.to_string(), owner_source],
        )
        .unwrap();
    transaction.commit().unwrap();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();
    apply_now(&store, now, 8);

    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Confirmed);
    assert_eq!(status_of(&store, "bbbbbbbbbb"), Status::Outdated);
}

#[test]
fn cut_record_is_never_archived_as_trivial() {
    let mut store = Store::open_in_memory().unwrap();
    let long_body = format!("{}the important end", "x".repeat(BODY_CUT + 10));
    let record = make_record(
        &mut store,
        "Long record",
        &long_body,
        "global",
        Status::Unverified,
        Vec::new(),
        at(T0),
        None,
    );
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let row = crate::store::jobs::load_job(&store.conn, run)
        .unwrap()
        .unwrap();
    let mut progress = ConsolidationProgress::start(90);
    progress.bound = true;
    progress.proposals.push(Proposal {
        input: ItemInput::Record(record.id.clone()),
        op: Op::Trivial {
            record: record.id.clone(),
        },
        bases: vec![Base {
            id: record.id.clone(),
            key: crate::consolidate::claim_key(&record.state),
            cut: false,
        }],
        reason: "not important".to_string(),
    });
    let transaction = store.conn.unchecked_transaction().unwrap();
    super::apply_run(&transaction, &row, &mut progress, now, 1000).unwrap();
    transaction.commit().unwrap();

    assert_eq!(status_of(&store, &record.id), Status::Unverified);
    let report = report_of(&store, run);
    assert!(
        report.notes.iter().any(|note| note.contains("part of it")),
        "{:?}",
        report.notes
    );
}

fn seed_input(store: &mut Store, id: &str, record_ids: &[String]) {
    seed_session(
        store,
        id,
        None,
        &[(Author::Assistant, Some(at(T0)), "seed turn")],
    );
    let seq: i64 = store
        .conn
        .query_row(
            "SELECT seq FROM sessions WHERE native_id = ?1",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at, step,
                               progress, created_at, updated_at, finished_at)
             VALUES ('extraction', 'done', ?1, 0, 1, ?2, 'extract', '{}', ?2, ?2, ?2)",
            params![seq, T0],
        )
        .unwrap();
    let job = store.conn.last_insert_rowid();
    store
        .conn
        .execute(
            "INSERT INTO session_summaries (session_seq, summary, through_turn, record_ids, job_id, updated_at)
             VALUES (?1, 'summary', 1, ?2, ?3, ?4)",
            params![seq, serde_json::to_string(record_ids).unwrap(), job, T0],
        )
        .unwrap();
}

#[test]
fn inputs_are_consumed_once_and_capped() {
    let mut store = Store::open_in_memory().unwrap();
    let mut records = Vec::new();
    for index in 0..5 {
        records.push(
            make_record(
                &mut store,
                &format!("Input record {index}"),
                &format!("body {index}"),
                "global",
                Status::Unverified,
                Vec::new(),
                at(T0),
                None,
            )
            .id,
        );
    }
    for (index, id) in records.iter().enumerate() {
        seed_input(&mut store, &format!("s{index}"), std::slice::from_ref(id));
    }
    let now = t_run();
    let mut progress = ConsolidationProgress::start(90);
    super::bind(&store.conn, &mut progress, now, 3, 4).unwrap();
    assert_eq!(progress.inputs.len(), 3);
    assert_eq!(progress.left.jobs, 2);
    for input in &progress.inputs {
        store
            .conn
            .execute(
                "INSERT INTO consolidation_inputs (extraction_job, run_job) VALUES (?1, 1)",
                [input],
            )
            .unwrap();
    }
    let mut second = ConsolidationProgress::start(90);
    super::bind(&store.conn, &mut second, now, 3, 4).unwrap();
    assert_eq!(second.inputs.len(), 2);

    let mut store = Store::open_in_memory().unwrap();
    let mut sizes = Vec::new();
    for (index, count) in [3usize, 2, 1].into_iter().enumerate() {
        let mut ids = Vec::new();
        for item in 0..count {
            ids.push(
                make_record(
                    &mut store,
                    &format!("Aggregate {index} {item}"),
                    "body",
                    "global",
                    Status::Unverified,
                    Vec::new(),
                    at(T0),
                    None,
                )
                .id,
            );
        }
        seed_input(&mut store, &format!("agg{index}"), &ids);
        sizes.push(ids);
    }
    let mut first = ConsolidationProgress::start(90);
    super::bind(&store.conn, &mut first, t_run(), 10, 4).unwrap();
    assert_eq!(first.inputs.len(), 1);
    assert_eq!(first.records.len(), 3);

    let mut store = Store::open_in_memory().unwrap();
    let mut ids = Vec::new();
    for item in 0..6 {
        ids.push(
            make_record(
                &mut store,
                &format!("Large {item}"),
                "body",
                "global",
                Status::Unverified,
                Vec::new(),
                at(T0),
                None,
            )
            .id,
        );
    }
    seed_input(&mut store, "large", &ids);
    let mut progress = ConsolidationProgress::start(90);
    super::bind(&store.conn, &mut progress, t_run(), 10, 4).unwrap();
    assert_eq!(progress.records.len(), 6, "the first job is never cut");
    let _ = sizes;
}

#[test]
fn a_run_that_leaves_inputs_queues_the_next_one_at_once() {
    // Two inputs of 201 records each: one run takes at most 400 records, so the
    // backlog needs two runs and the second must not wait for the schedule.
    let mut store = Store::open_in_memory().unwrap();
    for input in 0..2 {
        let mut ids = Vec::new();
        for index in 0..201 {
            ids.push(
                make_record(
                    &mut store,
                    &format!("Backlog record {input}-{index}"),
                    &format!("body {input} {index}"),
                    "global",
                    Status::Unverified,
                    Vec::new(),
                    at(T0),
                    None,
                )
                .id,
            );
        }
        seed_input(&mut store, &format!("backlog{input}"), &ids);
    }
    let now = t_run();
    store
        .start_consolidation(super::Trigger::Schedule, 90, now)
        .unwrap();

    drive(&mut store, now, &|_| "{}".to_string());

    let runs: Vec<(i64, String, String)> = store
        .conn
        .prepare(
            "SELECT j.id, j.state, r.trigger FROM jobs j
             JOIN consolidation_runs r ON r.job_id = j.id ORDER BY j.id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs.iter()
            .all(|(_, state, trigger)| state == "done" && trigger == "schedule")
    );
    let reviewed: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM consolidation_inputs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        reviewed, 2,
        "every input is reviewed and no third run starts"
    );
}

#[test]
fn apply_error_fails_the_run_and_frees_the_queue() {
    let mut store = Store::open_in_memory().unwrap();
    make_record(
        &mut store,
        "Expired record",
        "body",
        "global",
        Status::Unverified,
        Vec::new(),
        at(T0),
        Some(at("2026-09-10T00:00:00Z")),
    );
    seed_session(
        &mut store,
        "pending",
        None,
        &[(Author::Assistant, Some(at(T0)), "new turn")],
    );
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER boom BEFORE INSERT ON record_versions
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();

    let step = store
        .claim_step("worker", &offers(), &settings(), now)
        .unwrap()
        .expect("the extraction step is still claimable");
    assert_eq!(step.step, "extract");

    let (state, error) = run_state(&store, run);
    assert_eq!(state, "failed");
    let error = error.unwrap_or_default();
    assert!(error.contains("apply failed:"), "{error}");
    assert!(error.contains("boom"), "{error}");
    let version: i64 = store
        .conn
        .query_row("SELECT version FROM records LIMIT 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}

#[test]
fn apply_error_at_the_last_submit_fails_only_the_run() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let settings = settings();
    let step = store
        .claim_step("worker", &offers(), &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    // "Release process" is the durable record a successful run creates.
    let titles: Vec<&str> = all_titles()
        .into_iter()
        .filter(|title| *title != "Release process")
        .collect();
    let before: Vec<(String, i64)> = titles
        .iter()
        .map(|title| (title.to_string(), record_by_title(&store, title).version))
        .collect();
    store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER boom BEFORE INSERT ON record_versions
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();

    let outcome = store
        .submit_step(
            step.job,
            &step.lease,
            &ac1_review(&step.prompt),
            &settings,
            now,
        )
        .unwrap();

    assert_eq!(outcome.state, crate::api::JobState::Failed);
    let (state, error) = run_state(&store, run);
    assert_eq!(state, "failed");
    let error = error.unwrap_or_default();
    assert!(error.contains("apply failed:"), "{error}");
    assert!(error.contains("boom"), "{error}");
    assert_eq!(change_rows(&store, run), 0);
    let after: Vec<(String, i64)> = titles
        .iter()
        .map(|title| (title.to_string(), record_by_title(&store, title).version))
        .collect();
    assert_eq!(after, before);
}

#[test]
fn replace_import_leaves_run_progress_alone() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    let record = record_by_title(&store, "Deploy cadence");
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");

    let history = store.record_history(&record.id).unwrap().unwrap();
    let counts = store.import_histories(vec![Ok(history)], true).unwrap();
    assert_eq!(counts.records, 1);

    let error = store
        .submit_step(step.job, &step.lease, "{}", &settings, now)
        .unwrap_err();
    assert!(matches!(error, StoreError::LeaseLost(_)), "{error:?}");
    let progress_text: String = store
        .conn
        .query_row("SELECT progress FROM jobs WHERE id = ?1", [run], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(serde_json::from_str::<ConsolidationProgress>(&progress_text).is_ok());

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    store
        .submit_step(step.job, &step.lease, "{}", &settings, now)
        .unwrap();
}

#[test]
fn claim_priority_runs_consolidation_before_extraction() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy notes")],
        &[("fact", "Deploy cadence", "Deploys happen weekly.")],
        at(T0),
    );
    seed_session(
        &mut store,
        "pending",
        None,
        &[(Author::Assistant, Some(at(T0)), "another turn")],
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();
    let now = t_run();
    store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();

    let step = store
        .claim_step("worker", &offers(), &settings(), now)
        .unwrap()
        .unwrap();

    assert_eq!(step.job_type, "consolidation");
    assert_eq!(step.step, "review");
}

#[test]
fn unroutable_run_leaves_extraction_claims_unchanged() {
    let mut store = Store::open_in_memory().unwrap();
    seed_session(
        &mut store,
        "pending",
        None,
        &[(Author::Assistant, Some(at(T0)), "a turn")],
    );
    let now = t_run();
    let settings = settings_with_routes(&[("consolidation", "big")]);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let small = vec![ProviderOffer {
        name: "small".to_string(),
        max_input_chars: 32_000,
    }];

    let step = store
        .claim_step("worker", &small, &settings, now)
        .unwrap()
        .unwrap();

    assert_eq!(step.job_type, "extraction");
    assert_eq!(step.step, "extract");
    assert_eq!(run_state(&store, run).0, "pending");
}

#[test]
fn check_proposals_queue_one_open_check_per_record() {
    let mut store = Store::open_in_memory().unwrap();
    let record = make_record(
        &mut store,
        "API port",
        "The API listens on port 7878.",
        "github.com/acme/api",
        Status::Unverified,
        Vec::new(),
        at(T0),
        None,
    );
    seed_input(
        &mut store,
        "check-input-1",
        std::slice::from_ref(&record.id),
    );
    let now = t_run();
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();
    let answer = |step: &ClaimedStep| {
        if step.step != "review" {
            return "{}".to_string();
        }
        let message: Value = serde_json::from_str(&step.prompt).unwrap();
        let handle = message["items"][0]["record"]["handle"].clone();
        json!({"checks": [{"record": handle, "terms": ["7878"], "paths": ["config.toml"],
                            "reason": "the port is in the config"}]})
        .to_string()
    };
    let (first, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &answer);
    let jobs: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 1);
    let job_record: Option<String> = store
        .conn
        .query_row(
            "SELECT record_id FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(job_record, Some(record.id.clone()));

    seed_input(
        &mut store,
        "check-input-2",
        std::slice::from_ref(&record.id),
    );
    let (second, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &answer);
    let jobs: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_type = 'repo_check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 1, "a second open check was queued");
    let report = report_of(&store, second);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("already open")),
        "{:?}",
        report.notes
    );
    let _ = first;
}

#[test]
fn previous_schema_upgrades_with_consolidation_tables() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ck.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        run_migrations(&conn, &schema::MIGRATIONS[..5]).unwrap();
        conn.execute(
            "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at)
             VALUES ('extraction', 'done', '2026-12-01T00:00:00Z', 'extract',
                     '{\"next_turn\":1}', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute("UPDATE usage_state SET generation = 3 WHERE id = 1", [])
            .unwrap();
    }

    let store = Store::open(&path).unwrap();

    let version: i64 = store
        .conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, schema::MIGRATIONS.len() as i64);
    for table in [
        "consolidation_runs",
        "consolidation_inputs",
        "consolidation_changes",
        "consolidation_state",
        "schedules",
    ] {
        let count: i64 = store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(count <= 1, "{table} has rows");
    }
    let (generation, since): (i64, String) = store
        .conn
        .query_row(
            "SELECT usage_generation, usage_since FROM consolidation_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(generation, 3);
    let since: Timestamp = since.parse().unwrap();
    let now = Timestamp::now();
    assert!(since >= now - Duration::from_secs(5) && since <= now + Duration::from_secs(5));
    assert_eq!(
        cursors(&store),
        ("".into(), "".into(), "".into(), "".into())
    );
}

#[test]
fn open_consolidation_and_repo_checks_are_unique() {
    let store = Store::open_in_memory().unwrap();

    insert_job(&store, "consolidation", "pending", None);
    let second = store.conn.execute(
        "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at)
         VALUES ('consolidation', 'running', '2026-12-01T00:00:00Z', 'review', '{}',
                 '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        [],
    );
    assert!(second.is_err());
    insert_job(&store, "consolidation", "done", None);

    insert_job(&store, "repo_check", "pending", Some("0123456789"));
    let second = store.conn.execute(
        "INSERT INTO jobs (job_type, state, order_at, step, progress, created_at, updated_at, record_id)
         VALUES ('repo_check', 'pending', '2026-12-01T00:00:00Z', 'gather', '{}',
                 '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', '0123456789')",
        [],
    );
    assert!(second.is_err());
    insert_job(&store, "repo_check", "done", Some("0123456789"));
}

fn run_ac1(store: &mut Store, now: Timestamp) -> i64 {
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(store, now, &|step| match step.step.as_str() {
        "review" => ac1_review(&step.prompt),
        "expand" | "answer" => "{}".to_string(),
        other => panic!("unexpected step {other}"),
    });

    run
}

fn all_titles() -> Vec<&'static str> {
    vec![
        "Deploy cadence",
        "Deploy cadence weekly",
        "API port is 8080",
        "API port is 7878",
        "Q3 freeze",
        "Old build flag",
        "Release notes go to the wiki",
        "Release process",
    ]
}

#[test]
fn revert_run_restores_every_prior_version() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let before: BTreeMap<String, (RecordState, i64)> = all_titles()
        .into_iter()
        .filter_map(|title| {
            store
                .conn
                .query_row("SELECT id FROM records WHERE title = ?1", [title], |row| {
                    row.get::<_, String>(0)
                })
                .optional()
                .unwrap()
                .and_then(|id| load_record(&store.conn, &id, None).unwrap())
                .map(|record| (record.id.clone(), (record.state.clone(), record.version)))
        })
        .collect();
    let run = run_ac1(&mut store, now);
    let created = record_by_title(&store, "Release process");
    assert!(!before.contains_key(&created.id));

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();
    assert_eq!(outcome.refused, Vec::new());

    let changed: Vec<String> = store
        .consolidation_report(run)
        .unwrap()
        .unwrap()
        .changes
        .into_iter()
        .map(|change| change.record)
        .collect();
    for (id, (state, _version)) in &before {
        let head = load_record(&store.conn, id, None).unwrap().unwrap();
        assert_eq!(&head.state, state, "record {id} was not restored");
        if changed.contains(id) {
            let history = versions(&store, id);
            assert_eq!(history.last().unwrap().1, "revert");
        }
    }
    let created = load_record(&store.conn, &created.id, None)
        .unwrap()
        .unwrap();
    assert_eq!(created.state.status, Status::Archived);
    assert_eq!(created.change.action, Action::Revert);
    assert_eq!(created.change.device.as_deref(), Some("laptop"));

    for change in store.consolidation_report(run).unwrap().unwrap().changes {
        assert!(
            change.reverted.is_some(),
            "change {} is not reverted",
            change.seq
        );
    }
}

#[test]
fn revert_one_change() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let run = run_ac1(&mut store, now);
    let report = store.consolidation_report(run).unwrap().unwrap();
    let freeze = record_by_title(&store, "Q3 freeze");
    let change = report
        .changes
        .iter()
        .find(|change| change.record == freeze.id)
        .expect("a change for the expired record");
    let port = record_by_title(&store, "API port is 8080");
    let port_before = port.state.clone();

    let outcome = store
        .revert_consolidation(run, Some(change.seq), "laptop", now)
        .unwrap();

    assert_eq!(outcome.reverted.len(), 1);
    let freeze = load_record(&store.conn, &freeze.id, None).unwrap().unwrap();
    assert_eq!(freeze.state.status, Status::Unverified);
    let port = load_record(&store.conn, &port.id, None).unwrap().unwrap();
    assert_eq!(port.state, port_before);
}

#[test]
fn revert_refuses_a_record_changed_since_the_run() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let run = run_ac1(&mut store, now);
    let a = record_by_title(&store, "Deploy cadence");
    let mut content = a.state.content.clone();
    content.body = "changed after the run".to_string();
    store
        .write_version(
            &a.id,
            a.version,
            RecordState {
                content,
                ..a.state.clone()
            },
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    assert!(outcome.refused.iter().any(|(_, record, reason)| {
        *record == a.id && reason.contains("changed since the run")
    }));
    assert!(
        !outcome.reverted.is_empty(),
        "the other records are still reverted"
    );
    let a = load_record(&store.conn, &a.id, None).unwrap().unwrap();
    assert_eq!(a.state.content.body, "changed after the run");
    let b = record_by_title(&store, "API port is 8080");
    assert_eq!(
        b.state.status,
        Status::Unverified,
        "an untouched change was reverted"
    );
}

#[test]
fn refused_revert_leaves_repo_checks_open() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let record = make_record(
        &mut store,
        "Checkable",
        "The API listens on port 7878.",
        "github.com/acme/api",
        Status::Unverified,
        Vec::new(),
        at(T0),
        None,
    );
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    let mut changed = head.state.clone();
    changed.content.aliases.push("check alias".to_string());
    let from_fingerprint = crate::correct::state_fingerprint(&head.state);
    let to_fingerprint = crate::correct::state_fingerprint(&changed);
    store
        .write_version(
            &record.id,
            head.version,
            changed.clone(),
            &Change {
                action: Action::Consolidate,
                device: None,
                restored_from: None,
            },
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO consolidation_changes
             (run_job, seq, record_id, from_version, from_fingerprint, to_version, to_fingerprint,
              operations, created_at)
             VALUES (?1, 1, ?2, 1, ?3, 2, ?4, ?5, ?6)",
            params![
                run,
                record.id,
                from_fingerprint,
                to_fingerprint,
                "[{\"op\":\"alias\",\"reason\":\"r\",\"evidence\":[\"e\"]}]",
                now.to_string()
            ],
        )
        .unwrap();
    let check = crate::store::repo_checks::enqueue_check(
        &store.conn,
        run,
        &record,
        &["7878".to_string()],
        &["config.toml".to_string()],
        "the port is in the config",
        now,
    )
    .unwrap()
    .expect("a new check");
    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    let mut edited = head.state.clone();
    edited.content.body = "edited after the run".to_string();
    store
        .write_version(
            &record.id,
            head.version,
            edited,
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();

    let outcome = store
        .revert_consolidation(run, Some(1), "laptop", now)
        .unwrap();

    assert!(!outcome.refused.is_empty());
    let state: String = store
        .conn
        .query_row("SELECT state FROM jobs WHERE id = ?1", [check], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        state, "pending",
        "a refused revert cancelled the open check"
    );
}

#[test]
fn revert_after_a_replace_import_is_refused() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let run = run_ac1(&mut store, now);
    let a = record_by_title(&store, "Deploy cadence");
    let mut history = store.record_history(&a.id).unwrap().unwrap();
    let last = history.versions.last_mut().unwrap();
    let mut content = last.state.content.clone();
    content.body = "imported replacement".to_string();
    last.state.content = content;
    store.import_histories(vec![Ok(history)], true).unwrap();
    let head = load_record(&store.conn, &a.id, None).unwrap().unwrap();

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    assert!(
        outcome
            .refused
            .iter()
            .any(|(_, record, reason)| *record == a.id
                && (reason.contains("was replaced") || reason.contains("changed since the run")))
    );
    let after = load_record(&store.conn, &a.id, None).unwrap().unwrap();
    assert_eq!(after.state, head.state, "a refused revert wrote");
}

#[test]
fn revert_twice_is_refused() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let run = run_ac1(&mut store, now);
    let report = store.consolidation_report(run).unwrap().unwrap();
    let seq = report.changes[0].seq;
    store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    let error = store
        .revert_consolidation(run, Some(seq), "laptop", now)
        .unwrap_err();
    assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();
    assert!(
        !outcome.refused.is_empty(),
        "a second whole-run revert was accepted"
    );
}

#[test]
fn archived_by_a_run_stays_in_history_search() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    run_ac1(&mut store, now);
    let d = record_by_title(&store, "Old build flag");
    assert_eq!(d.state.status, Status::Archived);
    let current = store
        .search(&SearchParams {
            query: "Old build flag".to_string(),
            repo: None,
            all_repos: false,
            history: false,
            limit: 10,
        })
        .unwrap();
    assert!(current.iter().all(|hit| hit.id != d.id));
    let history = store
        .search(&SearchParams {
            query: "Old build flag".to_string(),
            repo: None,
            all_repos: false,
            history: true,
            limit: 10,
        })
        .unwrap();
    assert!(history.iter().any(|hit| hit.id == d.id));
    assert!(versions(&store, &d.id).len() >= 2);
}

#[test]
fn a_record_reverted_recently_is_left_alone() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    let now = t_run();
    let run = run_ac1(&mut store, now);
    let d = record_by_title(&store, "Old build flag");
    let report = store.consolidation_report(run).unwrap().unwrap();
    let change = report
        .changes
        .iter()
        .find(|change| change.record == d.id)
        .unwrap()
        .seq;
    store
        .revert_consolidation(run, Some(change), "laptop", now)
        .unwrap();
    assert_eq!(
        record_by_title(&store, "Old build flag").state.status,
        Status::Unverified
    );

    seed_input(&mut store, "again", std::slice::from_ref(&d.id));
    let sooner = now + Duration::from_secs(24 * 60 * 60);
    let (second, _) = store
        .start_consolidation(super::Trigger::Manual, 90, sooner)
        .unwrap();
    drive(&mut store, sooner, &|_| "{}".to_string());
    assert_eq!(
        record_by_title(&store, "Old build flag").state.status,
        Status::Unverified
    );
    let report = report_of(&store, second);
    assert!(
        report
            .notes
            .iter()
            .any(|note| note.contains("reverted recently")),
        "{:?}",
        report.notes
    );

    let later = now + Duration::from_secs(91 * 24 * 60 * 60);
    store
        .start_consolidation(super::Trigger::Manual, 90, later)
        .unwrap();
    drive(&mut store, later, &|_| "{}".to_string());
    assert_eq!(
        record_by_title(&store, "Old build flag").state.status,
        Status::Archived
    );
}

#[test]
fn missed_slot_is_due_once_after_prepare() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-08T10:00:00Z");
    let past = (now - Duration::from_secs(3_600)).to_string();
    let later = (now + Duration::from_secs(48 * 3_600)).to_string();
    store
        .conn
        .execute(
            "INSERT INTO schedules (name, next_at) VALUES ('consolidation', ?1), ('export', ?2)",
            params![past, later],
        )
        .unwrap();
    let settings = crate::config::ScheduleSettings {
        export_dir: Some(std::path::PathBuf::from("/srv/export")),
        ..Default::default()
    };

    store.prepare_schedules(&settings, now).unwrap();

    let consolidation: String = store
        .conn
        .query_row(
            "SELECT next_at FROM schedules WHERE name = 'consolidation'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(consolidation, past);
    let export: String = store
        .conn
        .query_row(
            "SELECT next_at FROM schedules WHERE name = 'export'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(export, (now + Duration::from_secs(24 * 3_600)).to_string());

    assert_eq!(
        store.due_schedules(now).unwrap(),
        vec!["consolidation".to_string()]
    );
    store
        .schedule_ran(
            "consolidation",
            now,
            settings.consolidation.as_ref(),
            Some(1),
            "queued run 1",
        )
        .unwrap();
    assert!(store.due_schedules(now).unwrap().is_empty());
}

#[test]
fn schedule_turned_on_after_a_start_gets_a_slot() {
    let mut store = Store::open_in_memory().unwrap();
    let now = at("2026-12-08T10:00:00Z");
    let unconfigured = crate::config::ScheduleSettings {
        consolidation: None,
        ..Default::default()
    };
    store.prepare_schedules(&unconfigured, now).unwrap();
    let next_at = |store: &Store, name: &str| -> Option<String> {
        store
            .conn
            .query_row(
                "SELECT next_at FROM schedules WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(next_at(&store, "consolidation"), None);
    assert_eq!(next_at(&store, "export"), None);

    let later = now + Duration::from_secs(60);
    let configured = crate::config::ScheduleSettings {
        export_dir: Some(std::path::PathBuf::from("/srv/export")),
        ..Default::default()
    };
    store.prepare_schedules(&configured, later).unwrap();

    let slot = (later + Duration::from_secs(24 * 3_600)).to_string();
    assert_eq!(next_at(&store, "consolidation"), Some(slot.clone()));
    assert_eq!(next_at(&store, "export"), Some(slot));
}

#[test]
fn every_zero_result_query_is_expanded_and_answered_or_a_gap() {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[(
            "fact",
            "Deploy cadence",
            "Production deploys happen every Thursday.",
        )],
        at(T0),
    );
    let record = record_by_title(&store, "Deploy cadence");
    // More queries than one batch holds, so expand and answer each need two.
    for index in 0..25 {
        store
            .conn
            .execute(
                "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
                 VALUES (?1, NULL, 0, 0, 'laptop', ?2)",
                params![format!("deploy question {index}"), T0],
            )
            .unwrap();
    }
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let expanded: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let asked: RefCell<Vec<String>> = RefCell::new(Vec::new());
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => "{}".to_string(),
        "expand" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let mut answers = Vec::new();
            for query in message["queries"].as_array().cloned().unwrap_or_default() {
                expanded
                    .borrow_mut()
                    .push(query["text"].as_str().unwrap().to_string());
                answers.push(json!({"query": query["handle"], "searches": ["deploy cadence"]}));
            }
            json!({"queries": answers}).to_string()
        }
        "answer" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let mut answers = Vec::new();
            for query in message["queries"].as_array().cloned().unwrap_or_default() {
                let text = query["text"].as_str().unwrap().to_string();
                asked.borrow_mut().push(text.clone());
                // Only the first query is answered; the model omits the rest.
                if text == "deploy question 0" {
                    let candidates = query["candidates"].as_array().cloned().unwrap();
                    answers.push(json!({"query": query["handle"], "record": candidates[0]["handle"], "reason": "same topic"}));
                }
            }
            json!({"answers": answers}).to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let all: BTreeSet<String> = (0..25)
        .map(|index| format!("deploy question {index}"))
        .collect();
    let expanded = expanded.into_inner();
    assert_eq!(expanded.len(), 25, "a query was expanded twice or never");
    assert_eq!(expanded.into_iter().collect::<BTreeSet<_>>(), all);
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 25, "a query was asked twice or never");
    assert_eq!(asked.into_iter().collect::<BTreeSet<_>>(), all);

    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert!(
        head.state
            .content
            .aliases
            .contains(&"deploy question 0".to_string())
    );
    let report = store.consolidation_report(run).unwrap().unwrap();
    let gaps: BTreeSet<String> = report.gaps.iter().map(|gap| gap.query.clone()).collect();
    assert_eq!(gaps.len(), 24);
    assert!(!gaps.contains("deploy question 0"));
}

#[test]
fn records_left_out_of_a_full_batch_are_reviewed_later() {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let mut ids = Vec::new();
    let mut titles = BTreeSet::new();
    // Each fits a batch alone, but 20 of them do not fit one 32 000-char prompt.
    for index in 0..20 {
        let title = format!("Long note {index}");
        let body = format!("{index} {}", "lorem ipsum dolor sit amet ".repeat(80));
        let record = make_record(
            &mut store,
            &title,
            &body[..1_900],
            "global",
            Status::Unverified,
            Vec::new(),
            now,
            None,
        );
        ids.push(record.id);
        titles.insert(title);
    }
    seed_input(&mut store, "s1", &ids);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let reviewed: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let reviews = drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => {
            for item in items(&step.prompt) {
                reviewed.borrow_mut().push(item.record);
            }
            "{}".to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    assert!(
        reviews > 1,
        "the records fit one batch; the test proves nothing"
    );
    let reviewed = reviewed.into_inner();
    assert_eq!(reviewed.len(), 20, "a record was reviewed twice or never");
    assert_eq!(reviewed.into_iter().collect::<BTreeSet<_>>(), titles);
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(
        !report.notes.iter().any(|note| note.contains("too large")),
        "{:?}",
        report.notes
    );
}

#[test]
fn settle_never_revives_an_archived_or_expired_side() {
    let store = Store::open_in_memory().unwrap();
    let now = t_run();
    raw_record(
        &store,
        "aaaaaaaaaa",
        "Current side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("a", "2026-09-01T00:00:00Z")],
    );
    raw_record(
        &store,
        "bbbbbbbbbb",
        "Archived side",
        Status::Archived,
        None,
        at(T0),
        &[session_source("b", "2026-09-05T00:00:00Z")],
    );
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    raw_record(
        &store,
        "cccccccccc",
        "Another current side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("c", "2026-09-01T00:00:00Z")],
    );
    raw_record(
        &store,
        "dddddddddd",
        "Expiring side",
        Status::Conflict,
        Some(at("2026-12-01T00:00:00Z")),
        at(T0),
        &[session_source("d", "2026-09-05T00:00:00Z")],
    );
    raw_link(
        &store,
        "cccccccccc",
        crate::model::CONFLICTS_WITH,
        "dddddddddd",
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [now.to_string()],
        )
        .unwrap();

    apply_now(&store, now, 1_000);

    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Conflict);
    assert_eq!(status_of(&store, "bbbbbbbbbb"), Status::Archived);
    assert_eq!(status_of(&store, "cccccccccc"), Status::Conflict);
    assert_eq!(status_of(&store, "dddddddddd"), Status::Outdated);
}

#[test]
fn a_later_phrasing_finds_an_answer_behind_a_long_query() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let record = make_record(
        &mut store,
        "Release train schedule",
        "Releases ship every second Tuesday.",
        "global",
        Status::Unverified,
        Vec::new(),
        now,
        None,
    );
    // Sixteen words that match no record fill the keyword search's term cap.
    let query = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima \
                 mike november oscar papa quebec romeo";
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES (?1, NULL, 0, 0, 'laptop', ?2)",
            params![query, T0],
        )
        .unwrap();
    let (_run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => "{}".to_string(),
        "expand" => json!({"queries": [
            {"query": "q1", "searches": ["sierra tango", "release train"]}
        ]})
        .to_string(),
        "answer" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let item = &message["queries"][0];
            let candidates = item["candidates"].as_array().cloned().unwrap_or_default();
            assert!(!candidates.is_empty(), "the phrasing found no candidate");
            json!({"answers": [
                {"query": item["handle"], "record": candidates[0]["handle"], "reason": "releases"}
            ]})
            .to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert!(head.state.content.aliases.contains(&query.to_string()));
}

#[test]
fn superseded_needs_a_superseder_current_after_the_run() {
    let store = Store::open_in_memory().unwrap();
    let now = t_run();
    // A is unused, so this run archives it before the superseded sweep.
    raw_record(
        &store,
        "aaaaaaaaaa",
        "New A",
        Status::Unverified,
        None,
        at(T0),
        &[],
    );
    raw_record(
        &store,
        "bbbbbbbbbb",
        "Old B",
        Status::Outdated,
        None,
        at(T0),
        &[],
    );
    raw_link(&store, "aaaaaaaaaa", crate::model::SUPERSEDES, "bbbbbbbbbb");
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();

    apply_now(&store, now, 1_000);

    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Archived);
    assert_eq!(status_of(&store, "bbbbbbbbbb"), Status::Outdated);
}

#[test]
fn sweep_shares_count_examined_records() {
    let store = Store::open_in_memory().unwrap();
    let now = t_run();
    // X1 and X2 expire in this run; the unused sweep examines them first and
    // skips them, which uses its share of 2.
    for (id, title) in [("xxxxxxxxx1", "Expiring X1"), ("xxxxxxxxx2", "Expiring X2")] {
        raw_record(
            &store,
            id,
            title,
            Status::Unverified,
            Some(at("2026-11-01T00:00:00Z")),
            at(T0),
            &[],
        );
    }
    raw_record(
        &store,
        "xxxxxxxxx3",
        "Unused X3",
        Status::Unverified,
        None,
        at(T0),
        &[],
    );
    store
        .conn
        .execute(
            "UPDATE consolidation_state SET usage_since = ?1 WHERE id = 1",
            [T0],
        )
        .unwrap();

    let run = apply_now(&store, now, 8);

    assert_eq!(status_of(&store, "xxxxxxxxx1"), Status::Outdated);
    assert_eq!(status_of(&store, "xxxxxxxxx2"), Status::Outdated);
    assert_eq!(status_of(&store, "xxxxxxxxx3"), Status::Unverified);
    assert!(
        report_of(&store, run)
            .sweeps_unfinished
            .contains(&"unused".to_string())
    );

    apply_now(&store, now, 8);
    assert_eq!(status_of(&store, "xxxxxxxxx3"), Status::Archived);
}

#[test]
fn trivial_and_settle_changes_carry_evidence() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let chatter = make_record(
        &mut store,
        "Said hello",
        "The user said hello.",
        "global",
        Status::Unverified,
        Vec::new(),
        now,
        None,
    );
    seed_input(&mut store, "s1", std::slice::from_ref(&chatter.id));
    raw_record(
        &store,
        "aaaaaaaaaa",
        "Older side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("a", "2026-09-01T00:00:00Z")],
    );
    raw_record(
        &store,
        "bbbbbbbbbb",
        "Newer side",
        Status::Conflict,
        None,
        at(T0),
        &[session_source("b", "2026-09-02T00:00:00Z")],
    );
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => {
            let handle = handle_of(&step.prompt, "Said hello").expect("the record is reviewed");
            json!({"trivial": [{"record": handle, "reason": "a greeting"}]}).to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let report = store.consolidation_report(run).unwrap().unwrap();
    let operation = |op: &str| {
        report
            .changes
            .iter()
            .flat_map(|change| change.operations.iter())
            .find(|operation| operation.op == op)
            .cloned()
            .unwrap_or_else(|| panic!("no {op} change"))
    };
    assert!(!operation("trivial").evidence.is_empty());
    let settle = operation("settle");
    assert!(
        settle
            .evidence
            .iter()
            .any(|line| line.starts_with("aaaaaaaaaa: trust 0, evidence time")),
        "{:?}",
        settle.evidence
    );
}

#[test]
fn an_answer_may_alias_a_conflict_record() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let record = make_record(
        &mut store,
        "Deploy cadence",
        "Production deploys happen every Thursday.",
        "global",
        Status::Conflict,
        Vec::new(),
        now,
        None,
    );
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => "{}".to_string(),
        "expand" => {
            json!({"queries": [{"query": "q1", "searches": ["deploy cadence"]}]}).to_string()
        }
        "answer" => {
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let query = &message["queries"][0];
            let candidates = query["candidates"].as_array().cloned().unwrap();
            json!({"answers": [{"query": query["handle"], "record": candidates[0]["handle"], "reason": "same topic"}]})
                .to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    let head = load_record(&store.conn, &record.id, None).unwrap().unwrap();
    assert!(
        head.state
            .content
            .aliases
            .contains(&"shipping frequency".to_string())
    );
    assert!(
        store
            .consolidation_report(run)
            .unwrap()
            .unwrap()
            .gaps
            .is_empty()
    );
}

#[test]
fn record_changed_before_the_review_answer_is_reviewed_again() {
    let mut store = Store::open_in_memory().unwrap();
    extract_session(
        &mut store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[
            ("fact", "Deploy cadence", "Deploys happen weekly."),
            ("fact", "Deploy cadence again", "Deploys happen every week."),
        ],
        at(T0),
    );
    let target = record_by_title(&store, "Deploy cadence again");
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    assert_eq!(step.step, "review");
    let (a, b) = pair_in_item(&step.prompt, "Deploy cadence", "Deploy cadence again")
        .expect("the duplicates share an item");

    // While the model works, the duplicate gets a validity window, so the
    // merge it is about to propose no longer validates against the head.
    let head = load_record(&store.conn, &target.id, None).unwrap().unwrap();
    let mut state = head.state.clone();
    state.content.valid_until = Some(at("2027-06-01T00:00:00Z"));
    store
        .write_version(
            &target.id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
    let answer = json!({"merges": [{"records": [a, b], "reason": "same cadence"}]}).to_string();
    store
        .submit_step(step.job, &step.lease, &answer, &settings, now)
        .unwrap();

    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .expect("the changed item is reviewed again");
    assert_eq!(step.step, "review");
    store
        .submit_step(step.job, &step.lease, "{}", &settings, now)
        .unwrap();
    drive(&mut store, now, &|_| "{}".to_string());
    let (state, _) = run_state(&store, run);
    assert_eq!(state, "done");
    let target = load_record(&store.conn, &target.id, None).unwrap().unwrap();
    assert_eq!(target.state.status, Status::Unverified);
}

fn duplicate_cadence_records(store: &mut Store) -> crate::store::StoredRecord {
    extract_session(
        store,
        "s1",
        None,
        &[(Author::Assistant, Some(at(T0)), "deploy cadence notes")],
        &[
            ("fact", "Deploy cadence", "Deploys happen weekly."),
            ("fact", "Deploy cadence again", "Deploys happen every week."),
        ],
        at(T0),
    );

    record_by_title(store, "Deploy cadence again")
}

fn rewrite(store: &mut Store, id: &str, change: impl Fn(&mut RecordState)) {
    let head = load_record(&store.conn, id, None).unwrap().unwrap();
    let mut state = head.state.clone();
    change(&mut state);
    store
        .write_version(
            id,
            head.version,
            state,
            &Change {
                action: Action::Edit,
                device: Some("laptop".to_string()),
                restored_from: None,
            },
        )
        .unwrap();
}

#[test]
fn a_record_edited_past_the_recompute_limit_is_a_conflict() {
    let mut store = Store::open_in_memory().unwrap();
    let target = duplicate_cadence_records(&mut store);
    raw_record(
        &store,
        "eeeeeeeeee",
        "Q3 freeze",
        Status::Unverified,
        Some(at("2026-10-01T00:00:00Z")),
        at(T0),
        &[],
    );
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();

    for edit in 1..=MAX_RECOMPUTES + 1 {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap_or_else(|| panic!("edit {edit}: the changed item is reviewed again"));
        assert_eq!(step.step, "review");
        let (a, b) = pair_in_item(&step.prompt, "Deploy cadence", "Deploy cadence again")
            .expect("the duplicates share an item");
        rewrite(&mut store, &target.id, |state| {
            state.content.body = format!("Deploys happen every week, edit {edit}.");
        });
        let answer = json!({"merges": [{"records": [a, b], "reason": "same cadence"}]});
        store
            .submit_step(step.job, &step.lease, &answer.to_string(), &settings, now)
            .unwrap();
    }
    drive(&mut store, now, &|_| "{}".to_string());

    assert_eq!(run_state(&store, run).0, "done");
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(
        report
            .conflicts
            .iter()
            .any(|conflict| conflict.contains(&target.id)),
        "{:?}",
        report.conflicts
    );
    assert_eq!(status_of(&store, &target.id), Status::Unverified);
    assert_eq!(
        status_of(&store, "eeeeeeeeee"),
        Status::Outdated,
        "the rest of the run was not applied"
    );
}

#[test]
fn a_source_added_during_the_run_does_not_recompute() {
    let mut store = Store::open_in_memory().unwrap();
    let target = duplicate_cadence_records(&mut store);
    let now = t_run();
    let settings = settings();
    let offers = offers();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let step = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .unwrap();
    let (a, b) = pair_in_item(&step.prompt, "Deploy cadence", "Deploy cadence again")
        .expect("the duplicates share an item");

    rewrite(&mut store, &target.id, |state| {
        state.sources.push(session_source(
            "deploys go out weekly, confirmed",
            "2026-09-05T00:00:00Z",
        ));
    });
    let answer = json!({"merges": [{"records": [a, b], "reason": "same cadence"}]});
    store
        .submit_step(step.job, &step.lease, &answer.to_string(), &settings, now)
        .unwrap();

    assert!(
        store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .is_none(),
        "a source-only change was reviewed again"
    );
    assert_eq!(run_state(&store, run).0, "done");
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    let survivors: Vec<_> = ["Deploy cadence", "Deploy cadence again"]
        .iter()
        .map(|title| record_by_title(&store, title))
        .filter(|record| record.state.status != Status::Archived)
        .collect();
    assert_eq!(survivors.len(), 1, "the merge was not applied");
    let quotes: Vec<String> = survivors[0]
        .state
        .sources
        .iter()
        .filter_map(|source| match source {
            Source::Session { quotes, .. } => Some(quotes.iter().map(|quote| quote.text.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        quotes
            .iter()
            .any(|quote| quote == "deploys go out weekly, confirmed"),
        "{quotes:?}"
    );
}

#[test]
fn queries_left_out_of_a_full_answer_batch_are_asked_later() {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    // Long candidates, so a 32 000-char answer prompt holds only a few queries.
    for index in 0..8 {
        let body = format!(
            "topicword {index} {}",
            "lorem ipsum dolor sit amet ".repeat(80)
        );
        make_record(
            &mut store,
            &format!("Topic {index}"),
            &body[..1_900],
            "global",
            Status::Unverified,
            Vec::new(),
            now,
            None,
        );
    }
    let all: BTreeSet<String> = (0..8)
        .map(|index| format!("topicword question {index}"))
        .collect();
    for query in &all {
        store
            .conn
            .execute(
                "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
                 VALUES (?1, NULL, 0, 0, 'laptop', ?2)",
                params![query, T0],
            )
            .unwrap();
    }
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let asked: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let answer_steps = RefCell::new(0);
    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" => "{}".to_string(),
        "expand" => "{}".to_string(),
        "answer" => {
            *answer_steps.borrow_mut() += 1;
            let message: Value = serde_json::from_str(&step.prompt).unwrap();
            let mut answers = Vec::new();
            for query in message["queries"].as_array().cloned().unwrap_or_default() {
                asked
                    .borrow_mut()
                    .push(query["text"].as_str().unwrap().to_string());
                let candidates = query["candidates"].as_array().cloned().unwrap();
                answers.push(json!({"query": query["handle"], "record": candidates[0]["handle"], "reason": "same topic"}));
            }
            json!({"answers": answers}).to_string()
        }
        other => panic!("unexpected step {other}"),
    });

    assert!(
        answer_steps.into_inner() > 1,
        "the queries fit one batch; the test proves nothing"
    );
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 8, "a query was asked twice or never");
    assert_eq!(asked.into_iter().collect::<BTreeSet<_>>(), all);
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(report.gaps.is_empty(), "{:?}", report.gaps);
}

#[test]
fn all_repos_query_candidates_stay_bounded_across_scopes() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    for index in 0..12 {
        make_record(
            &mut store,
            &format!("Release train {index}"),
            "Releases ship every second Tuesday.",
            &format!("github.com/acme/repo{index}"),
            Status::Unverified,
            Vec::new(),
            now,
            None,
        );
    }
    let query = crate::consolidate::QueryInput {
        seq: 1,
        text: "release train".to_string(),
        repo: None,
        all_repos: true,
        count: 1,
        at: now,
        phrasings: vec!["release cadence".to_string(), "train schedule".to_string()],
    };

    let cap = crate::consolidate::QUERY_CANDIDATES * 2;
    let lists = super::query_candidate_lists(&store.conn, None, &query).unwrap();
    assert_eq!(lists.len(), 3, "one list per search text and phrasing");
    for list in &lists {
        assert!(
            list.len() <= cap,
            "a search kept {} records, over the bound of {cap}",
            list.len()
        );
    }
    assert!(
        lists.iter().all(|list| list.len() == cap),
        "no search reached the {cap}-record bound across the twelve scopes"
    );

    let found = super::query_candidates(&store.conn, None, &query).unwrap();

    assert_eq!(found.len(), crate::consolidate::QUERY_CANDIDATES);
    let ids: std::collections::BTreeSet<&str> =
        found.iter().map(|record| record.id.as_str()).collect();
    assert_eq!(ids.len(), found.len(), "a candidate is listed twice");
}

fn bare_applier(store: &Store, now: Timestamp) -> super::Applier<'_> {
    super::Applier {
        conn: &store.conn,
        run: 0,
        now,
        unused_days: 90,
        works: BTreeMap::new(),
        created: Vec::new(),
        merged: BTreeMap::new(),
        notes: Vec::new(),
        conflicts: Vec::new(),
        gaps: Vec::new(),
        seq: 0,
        changes: 0,
        checks: 0,
        sweeps_unfinished: std::collections::BTreeSet::new(),
    }
}

fn conflict_chain(store: &Store, ids: &[&str]) {
    for (index, id) in ids.iter().enumerate() {
        let source = session_source(
            &format!("claim {id}"),
            &format!("2026-09-0{}T00:00:00Z", index + 1),
        );
        raw_record(
            store,
            id,
            &format!("Side {id}"),
            Status::Conflict,
            None,
            at(T0),
            std::slice::from_ref(&source),
        );
    }
    for pair in ids.windows(2) {
        raw_link(store, pair[0], crate::model::CONFLICTS_WITH, pair[1]);
    }
}

#[test]
fn a_second_large_conflict_group_is_deferred_before_it_is_loaded() {
    let store = Store::open_in_memory().unwrap();
    conflict_chain(&store, &["aaaaaaaaaa", "bbbbbbbbbb", "cccccccccc"]);
    conflict_chain(&store, &["dddddddddd", "eeeeeeeeee", "ffffffffff"]);
    let mut applier = bare_applier(&store, t_run());

    let (cursor, done) = applier.settle("", 2).unwrap();

    assert!(!done);
    assert!(cursor.as_str() < "dddddddddd", "{cursor}");
    assert!(
        applier.works.contains_key("cccccccccc"),
        "the first group is taken whole"
    );
    for id in ["dddddddddd", "eeeeeeeeee", "ffffffffff"] {
        assert!(!applier.works.contains_key(id), "{id} was loaded");
    }
}

#[test]
fn frozen_conflict_records_do_not_hold_the_settle_cursor() {
    let store = Store::open_in_memory().unwrap();
    let now = t_run();
    let reverted = (now - Duration::from_secs(24 * 60 * 60)).to_string();
    for index in 0..1_000 {
        let id = format!("a{index:09}");
        raw_record(
            &store,
            &id,
            &format!("Frozen {index}"),
            Status::Conflict,
            None,
            at(T0),
            &[],
        );
        store
            .conn
            .execute(
                "INSERT INTO consolidation_changes (run_job, seq, record_id, from_version,
                     from_fingerprint, to_version, to_fingerprint, operations, created_at,
                     reverted_at, reverted_version, reverted_by)
                 VALUES (1, ?1, ?2, 1, 'x', 2, 'y', '[]', ?3, ?3, 3, 'owner')",
                params![index, id, reverted],
            )
            .unwrap();
    }
    conflict_chain(&store, &["bbbbbbbbbb", "cccccccccc"]);
    let mut applier = bare_applier(&store, now);

    applier.settle("", 2).unwrap();

    assert_eq!(applier.works["bbbbbbbbbb"].state.status, Status::Outdated);
}

#[test]
fn a_settle_with_sub_second_evidence_can_be_reverted() {
    let mut store = Store::open_in_memory().unwrap();
    let older = session_source("the cache TTL is 60 s", "2026-09-01T00:00:00.250Z");
    let newer = session_source("the cache TTL is 90 s", "2026-09-02T00:00:00.750Z");
    raw_record(
        &store,
        "aaaaaaaaaa",
        "Cache TTL 60",
        Status::Conflict,
        None,
        at(T0),
        std::slice::from_ref(&older),
    );
    raw_record(
        &store,
        "bbbbbbbbbb",
        "Cache TTL 90",
        Status::Conflict,
        None,
        at(T0),
        std::slice::from_ref(&newer),
    );
    raw_link(
        &store,
        "aaaaaaaaaa",
        crate::model::CONFLICTS_WITH,
        "bbbbbbbbbb",
    );
    let now = t_run();
    let run = apply_now(&store, now, 1_000);
    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Outdated);

    let outcome = store
        .revert_consolidation(run, None, "laptop", now)
        .unwrap();

    assert!(outcome.refused.is_empty(), "{:?}", outcome.refused);
    assert_eq!(status_of(&store, "aaaaaaaaaa"), Status::Conflict);
}

#[test]
fn settle_does_not_load_sides_that_are_not_current() {
    let store = Store::open_in_memory().unwrap();
    conflict_chain(&store, &["aaaaaaaaaa", "bbbbbbbbbb"]);
    let old_sides: Vec<String> = (0..5).map(|index| format!("z{index:09}")).collect();
    for (index, id) in old_sides.iter().enumerate() {
        raw_record(
            &store,
            id,
            &format!("Old side {index}"),
            Status::Archived,
            None,
            at(T0),
            &[],
        );
        raw_link(&store, "aaaaaaaaaa", crate::model::CONFLICTS_WITH, id);
    }
    let mut applier = bare_applier(&store, t_run());

    applier.settle("", 2).unwrap();

    assert_eq!(applier.works["aaaaaaaaaa"].state.status, Status::Outdated);
    for id in &old_sides {
        assert!(!applier.works.contains_key(id), "{id} was loaded");
    }
}

#[test]
fn a_group_behind_the_cursor_counts_against_the_settle_share() {
    let store = Store::open_in_memory().unwrap();
    conflict_chain(&store, &["aaaaaaaaaa", "bbbbbbbbbb", "cccccccccc"]);
    conflict_chain(&store, &["dddddddddd", "eeeeeeeeee", "ffffffffff"]);
    let mut applier = bare_applier(&store, t_run());

    // The scan resumes inside the first group, whose representative is
    // behind the cursor: it is loaded but not settled here.
    let (cursor, done) = applier.settle("bbbbbbbbbb", 2).unwrap();

    assert!(!done);
    assert!(cursor.as_str() < "dddddddddd", "{cursor}");
    for id in ["dddddddddd", "eeeeeeeeee", "ffffffffff"] {
        assert!(!applier.works.contains_key(id), "{id} was loaded");
    }
}

/// On the server every claim and submit runs under the strict passage guard: a
/// run's searches look up passages prepared outside the store lock (main's
/// prepared-passage path), so a run must name its texts when one is missing.
#[test]
fn a_run_with_embeddings_ready_completes_through_the_prepared_path() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    let semantic = crate::embedding::Semantic::with_embedder(std::sync::Arc::new(
        crate::embedding::test_hash::TestHash::new(&[]),
    ));
    store.set_semantic(std::sync::Arc::clone(&semantic));
    loop {
        match store.embed_pending(&semantic, 256).unwrap() {
            crate::store::vectors::EmbedRun::Applied { read: 0, .. } => break,
            crate::store::vectors::EmbedRun::Applied { .. } => continue,
            _ => panic!("the embedder did not run"),
        }
    }
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let store = std::sync::Mutex::new(store);
    let settings = settings();
    let offers = offers();

    let mut steps = Vec::new();
    loop {
        let claimed = crate::server::jobs::run_prepared(
            &store,
            None,
            None,
            |store, job| store.job_passages(job, crate::consolidate::MIN_BATCH_ITEMS, now),
            |store| store.claim_step("worker", &offers, &settings, now),
        )
        .unwrap();
        let Some(step) = claimed else {
            break;
        };
        let output = match step.step.as_str() {
            "review" => ac1_review(&step.prompt),
            "expand" | "answer" => "{}".to_string(),
            other => panic!("unexpected step {other}"),
        };
        crate::server::jobs::run_prepared(
            &store,
            None,
            Some(step.job),
            |store, job| store.submit_passages(job, &step.lease, &output),
            |store| store.submit_step(step.job, &step.lease, &output, &settings, now),
        )
        .unwrap();
        steps.push(step.step);
        assert!(steps.len() < 60, "the run did not converge");
    }

    let store = store.into_inner().unwrap();
    assert_eq!(run_state(&store, run).0, "done");
    // The expand step means the run's query was searched afterwards.
    assert!(steps.contains(&"review".to_string()), "{steps:?}");
    assert!(steps.contains(&"expand".to_string()), "{steps:?}");
}

#[test]
fn a_bound_run_lists_the_passages_its_next_claim_searches() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    let semantic = crate::embedding::Semantic::with_embedder(std::sync::Arc::new(
        crate::embedding::test_hash::TestHash::new(&[]),
    ));
    store.set_semantic(std::sync::Arc::clone(&semantic));
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let settings = settings();
    let offers = offers();
    for expected in ["review", "expand"] {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .unwrap();
        assert_eq!(step.step, expected);
        let output = match expected {
            "review" => ac1_review(&step.prompt),
            _ => "{}".to_string(),
        };
        store
            .submit_step(step.job, &step.lease, &output, &settings, now)
            .unwrap();
    }
    let texts = store
        .job_passages(run, crate::consolidate::MIN_BATCH_ITEMS, now)
        .unwrap();
    assert!(texts.contains(&crate::embedding::record_text("shipping frequency", "", "")));

    semantic.prepare(run, &texts, None);
    let claimed = {
        let _guard = semantic.strict(&[run]);
        store.claim_step("worker", &offers, &settings, now)
    };

    assert!(claimed.is_ok(), "{claimed:?}");
}

fn long_topic_records(store: &mut Store, count: usize, now: Timestamp) {
    for index in 0..count {
        let body = format!(
            "topicword {index} {}",
            "lorem ipsum dolor sit amet ".repeat(80)
        );
        make_record(
            store,
            &format!("Topic {index}"),
            &body[..1_500],
            "global",
            Status::Unverified,
            Vec::new(),
            now,
            None,
        );
    }
}

fn long_topic_queries(store: &mut Store, count: usize) {
    for index in 0..count {
        store
            .conn
            .execute(
                "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
                 VALUES (?1, NULL, 0, 0, 'laptop', ?2)",
                params![format!("topicword question {index}"), T0],
            )
            .unwrap();
    }
}

fn answer_candidates(prompt: &str) -> Vec<(String, Vec<Value>)> {
    let message: Value = serde_json::from_str(prompt).unwrap();
    message["queries"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|query| {
            (
                query["text"].as_str().unwrap().to_string(),
                query["candidates"].as_array().cloned().unwrap_or_default(),
            )
        })
        .collect()
}

fn first_candidate_answers(prompt: &str) -> String {
    let message: Value = serde_json::from_str(prompt).unwrap();
    let answers: Vec<Value> = message["queries"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|query| {
            let candidate = &query["candidates"].as_array().unwrap()[0];

            json!({"query": query["handle"], "record": candidate["handle"], "reason": "same topic"})
        })
        .collect();

    json!({"answers": answers}).to_string()
}

#[test]
fn deferred_queries_are_asked_later_with_all_their_candidates() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    long_topic_records(&mut store, 8, now);
    long_topic_queries(&mut store, 8);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let asked = std::cell::RefCell::new(Vec::new());
    let answer_steps = std::cell::RefCell::new(0);
    let counts = std::cell::RefCell::new(Vec::new());

    drive(&mut store, now, &|step| match step.step.as_str() {
        "review" | "expand" => "{}".to_string(),
        "answer" => {
            *answer_steps.borrow_mut() += 1;
            for (text, candidates) in answer_candidates(&step.prompt) {
                asked.borrow_mut().push(text);
                counts.borrow_mut().push(candidates.len());
            }

            first_candidate_answers(&step.prompt)
        }
        other => panic!("unexpected step {other}"),
    });

    assert!(
        answer_steps.into_inner() >= 2,
        "the queries fit one batch; the test proves nothing"
    );
    let expected: Vec<String> = (0..8)
        .map(|index| format!("topicword question {index}"))
        .collect();
    assert_eq!(
        asked.into_inner(),
        expected,
        "a query was skipped, repeated or asked past a deferral"
    );
    assert!(
        counts.into_inner().iter().all(|count| *count == 5),
        "a query lost its candidates"
    );
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(report.gaps.is_empty(), "{:?}", report.gaps);
}

#[test]
fn a_deferred_query_survives_lease_replay_and_stale_recompute() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    long_topic_records(&mut store, 8, now);
    long_topic_queries(&mut store, 8);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let settings = settings();
    let offers = offers();
    let mut submitted = Vec::new();

    let (step, chosen_title) = loop {
        let step = store
            .claim_step("worker", &offers, &settings, now)
            .unwrap()
            .expect("the run continues");
        if step.step != "answer" {
            let output = "{}".to_string();
            store
                .submit_step(step.job, &step.lease, &output, &settings, now)
                .unwrap();
            continue;
        }
        let chosen = answer_candidates(&step.prompt)
            .into_iter()
            .find(|(text, _)| text == "topicword question 0")
            .map(|(_, candidates)| candidates[0]["title"].as_str().unwrap().to_string())
            .expect("the first batch asks query 0");
        break (step, chosen);
    };
    submitted.push(step.prompt.clone());
    store
        .submit_step(
            step.job,
            &step.lease,
            &first_candidate_answers(&step.prompt),
            &settings,
            now,
        )
        .unwrap();
    let chosen = record_by_title(&store, &chosen_title);
    rewrite(&mut store, &chosen.id, |state| {
        state.content.body.push_str(" edited");
    });

    let second = store
        .claim_step("worker", &offers, &settings, now)
        .unwrap()
        .expect("the deferred batch is next");
    assert_eq!(second.step, "answer");
    let first_text = answer_candidates(&second.prompt)[0].0.clone();
    assert_eq!(
        first_text, "topicword question 3",
        "packing moved past a deferral"
    );
    let later = now + Duration::from_secs(121);
    let replayed = store
        .claim_step("worker", &offers, &settings, later)
        .unwrap()
        .expect("the expired lease is replayed");
    assert_eq!(replayed.prompt, second.prompt, "the batch was rewritten");
    assert_eq!(replayed.step, "answer");

    let mut pending = Some(replayed);
    while let Some(step) = pending {
        if step.step == "answer" {
            assert!(
                answer_candidates(&step.prompt)
                    .iter()
                    .all(|(_, candidates)| candidates.len() == 5),
                "a submitted answer prompt lost candidates"
            );
            submitted.push(step.prompt.clone());
        }
        let output = match step.step.as_str() {
            "review" | "expand" => "{}".to_string(),
            "answer" => first_candidate_answers(&step.prompt),
            other => panic!("unexpected step {other}"),
        };
        store
            .submit_step(step.job, &step.lease, &output, &settings, later)
            .unwrap();
        pending = store
            .claim_step("worker", &offers, &settings, later)
            .unwrap();
    }

    assert!(
        submitted.len() > 3,
        "the stale answer did not cause a second answer pass"
    );
    for index in 0..8 {
        let alias = format!("topicword question {index}");
        let count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM record_aliases WHERE alias_norm = ?1",
                [&alias],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "{alias} was applied {count} times");
    }
    let report = store.consolidation_report(run).unwrap().unwrap();
    assert!(report.gaps.is_empty(), "{:?}", report.gaps);
}

#[test]
fn a_query_too_large_alone_is_reported_with_its_left_out_candidates() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    long_topic_records(&mut store, 5, now);
    long_topic_queries(&mut store, 1);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    let settings = settings();
    let small = vec![ProviderOffer {
        name: "p".to_string(),
        max_input_chars: 6_000,
    }];
    let mut asked = None;
    while let Some(step) = store.claim_step("worker", &small, &settings, now).unwrap() {
        let output = match step.step.as_str() {
            "review" | "expand" => "{}".to_string(),
            "answer" => {
                let queries = answer_candidates(&step.prompt);
                assert_eq!(queries.len(), 1);
                let count = queries[0].1.len();
                assert!((1..5).contains(&count), "the query fit whole");
                asked = Some(count);

                first_candidate_answers(&step.prompt)
            }
            other => panic!("unexpected step {other}"),
        };
        store
            .submit_step(step.job, &step.lease, &output, &settings, now)
            .unwrap();
    }

    let asked = asked.expect("the run asked its query");
    let report = store.consolidation_report(run).unwrap().unwrap();
    let expected = format!(
        "was asked with {asked} of 5 candidates; {} left out",
        5 - asked
    );
    assert!(
        report.notes.iter().any(|note| note.contains(&expected)),
        "{:?}",
        report.notes
    );
    let aliases: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM record_aliases WHERE alias_norm = 'topicword question 0'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(aliases, 1, "the query's alias was not applied");
}

fn run_with_records(store: &mut Store, count: usize, now: Timestamp) -> (i64, Vec<String>) {
    let mut ids = Vec::new();
    let mut texts = Vec::new();
    for index in 0..count {
        let title = format!("Review record {index:02}");
        let body = format!("review body {index} about topic {index}");
        let record = make_record(
            store,
            &title,
            &body,
            "global",
            Status::Unverified,
            Vec::new(),
            now,
            None,
        );
        texts.push(crate::embedding::record_text(&title, "", &body));
        ids.push(record.id);
    }
    seed_input(store, "run seed", &ids);
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();

    (run, texts)
}

fn claim_json() -> Json<ClaimRequest> {
    Json(ClaimRequest {
        providers: offers(),
        repos: Vec::new(),
    })
}

async fn claim_worker(
    state: &crate::server::AppState,
) -> Result<Json<crate::api::ClaimResponse>, crate::server::ApiError> {
    crate::server::jobs::claim(
        State(state.clone()),
        Extension(crate::server::Device {
            name: "worker".to_string(),
        }),
        claim_json(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_run_claims_its_first_review_batch_in_one_request() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let (run, _texts) = run_with_records(&mut store, 12, now);
    let semantic = crate::embedding::Semantic::with_embedder(Arc::new(
        crate::embedding::test_hash::TestHash::new(&[]),
    ));
    store.set_semantic(Arc::clone(&semantic));
    let state = crate::server::test_state(store);

    let reply = claim_worker(&state).await.unwrap();
    let step = reply.0.step.expect("the first claim is not delayed");
    assert_eq!(step.job, run);
    assert_eq!(step.step, "review");
    for index in 0..12 {
        assert!(
            step.prompt.contains(&format!("Review record {index:02}")),
            "the prompt is missing record {index}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_review_batches_are_prepared_by_their_own_claims() {
    let mut store = Store::open_in_memory().unwrap();
    let now = t_run();
    let (run, texts) = run_with_records(&mut store, 30, now);
    let (gated, received, permits) = crate::embedding::GatedEmbedder::new();
    for _ in 0..64 {
        permits.send(()).unwrap();
    }
    let semantic = crate::embedding::Semantic::with_embedder(Arc::new(gated));
    store.set_semantic(Arc::clone(&semantic));
    let state = crate::server::test_state(store);

    let reply = claim_worker(&state).await.unwrap();
    let step = reply.0.step.expect("the first review batch is ready");
    assert_eq!(step.step, "review");
    let mut first = Vec::new();
    while let Ok(text) = received.try_recv() {
        first.push(text);
    }
    let mut expected = texts[..20].to_vec();
    first.sort();
    expected.sort();
    assert_eq!(first, expected, "the first claim prepares its own batch");

    let outcome = crate::server::jobs::submit(
        State(state.clone()),
        axum::extract::Path(step.job),
        Json(crate::api::StepResult {
            lease: step.lease,
            output: "{}".to_string(),
            usage: None,
            answered: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(outcome.0.job, run);
    let reply = claim_worker(&state).await.unwrap();
    let step = reply.0.step.expect("the second review batch is ready");
    assert_eq!(step.step, "review");
    let mut second = Vec::new();
    while let Ok(text) = received.try_recv() {
        second.push(text);
    }
    let mut expected = texts[20..].to_vec();
    second.sort();
    expected.sort();
    assert_eq!(second, expected, "the second claim prepares the rest");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_claim_over_budget_resumes_without_embedding_twice() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ck.db");
    let mut store = Store::open(&path).unwrap();
    let now = t_run();
    let (run, texts_expected) = run_with_records(&mut store, 12, now);
    let (gated, received, permits) = crate::embedding::GatedEmbedder::new();
    let semantic = crate::embedding::Semantic::with_embedder(Arc::new(gated));
    store.set_semantic(Arc::clone(&semantic));
    let mut state = crate::server::test_state(store);
    state.prepare_budget = Duration::from_millis(200);

    let before = {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.query_row(
            "SELECT state, lease, attempts, progress FROM jobs WHERE id = ?1",
            [run],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .unwrap()
    };
    let first = {
        let state = state.clone();
        tokio::spawn(async move { claim_worker(&state).await })
    };
    let first_text = received
        .recv_timeout(Duration::from_secs(5))
        .expect("the claim starts embedding");

    let write_state = state.clone();
    let write = tokio::spawn(async move {
        crate::server::run_store(&write_state, |store| {
            store.create_record(
                RecordState::new_from_client(
                    RecordContent {
                        kind: "fact".to_string(),
                        title: "During preparation".to_string(),
                        body: "a write".to_string(),
                        aliases: Vec::new(),
                        scope: "global".to_string(),
                        valid_from: None,
                        valid_until: None,
                    },
                    "dev",
                    crate::model::now(),
                ),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
        })
        .await
    });
    let raw = tokio::task::spawn_blocking({
        let path = path.clone();
        move || {
            let conn = crate::store::open_file(&path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
        }
    });
    tokio::time::timeout(Duration::from_secs(2), write)
        .await
        .expect("the store lock was held during preparation")
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), raw)
        .await
        .expect("the database was locked during preparation")
        .unwrap();

    std::thread::sleep(Duration::from_millis(300));
    permits.send(()).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .expect("the claim answered")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error.body.error, "preparing");
    assert!(
        error.body.message.contains("1 of 12"),
        "{}",
        error.body.message
    );
    let after = {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.query_row(
            "SELECT state, lease, attempts, progress FROM jobs WHERE id = ?1",
            [run],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(after.0, "pending");
    assert_eq!(after.1, None);
    assert_eq!(after.2, before.2);
    assert_eq!(after.3, before.3);

    for _ in 0..11 {
        permits.send(()).unwrap();
    }
    let reply = claim_worker(&state).await.unwrap();
    let step = reply.0.step.expect("the resumed claim returns the step");
    assert_eq!(step.step, "review");
    let mut seen = vec![first_text];
    while let Ok(text) = received.try_recv() {
        seen.push(text);
    }
    let mut expected = texts_expected.clone();
    seen.sort();
    expected.sort();
    assert_eq!(seen, expected, "each passage was embedded exactly once");
}

#[test]
fn a_run_failed_by_a_submit_store_error_resumes_at_its_schedule_slot() {
    let mut store = Store::open_in_memory().unwrap();
    ac1_fixture(&mut store);
    store
        .conn
        .execute(
            "INSERT INTO zero_result_queries (query, repo, all_repos, history, device, at)
             VALUES ('shipping frequency', NULL, 0, 0, 'laptop', ?1)",
            [T0],
        )
        .unwrap();
    let now = t_run();
    let (run, _) = store
        .start_consolidation(super::Trigger::Manual, 90, now)
        .unwrap();
    store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER inject_submit_error BEFORE UPDATE OF state ON jobs
             WHEN OLD.state = 'running' AND NEW.state = 'pending'
             BEGIN SELECT RAISE(ABORT, 'injected store error'); END",
        )
        .unwrap();
    let host = crate::server::jobs::ServerHost {
        store: std::sync::Arc::new(std::sync::Mutex::new(store)),
        settings: std::sync::Arc::new(settings()),
    };
    let request = crate::api::ClaimRequest {
        providers: offers(),
        repos: Vec::new(),
    };
    let step = host.claim(&request).unwrap().expect("the review step");
    assert_eq!(step.step, "review");
    let prompt = step.prompt.clone();
    let result = host.submit(
        run,
        &crate::api::StepResult {
            lease: step.lease,
            output: "{}".to_string(),
            usage: None,
            answered: None,
        },
    );
    assert!(
        matches!(&result, Err(crate::worker::HostError::Failed(message)) if message.contains("injected store error")),
        "{result:?}"
    );
    {
        let store = host.store.lock().unwrap();
        let (state, error) = run_state(&store, run);
        assert_eq!(state, "failed");
        assert!(
            error.unwrap_or_default().contains("injected store error"),
            "the run keeps the submit error"
        );
        let retry_at: Option<String> = store
            .conn
            .query_row("SELECT retry_at FROM jobs WHERE id = ?1", [run], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(retry_at, None, "a run has no backoff retry");
    }
    {
        let mut store = host.store.lock().unwrap();
        store
            .job_tick(&settings(), now + Duration::from_secs(24 * 60 * 60))
            .unwrap();
        assert_eq!(run_state(&store, run).0, "failed");
        store
            .conn
            .execute_batch("DROP TRIGGER IF EXISTS inject_submit_error")
            .unwrap();
        let (again, outcome) = store
            .start_consolidation(super::Trigger::Schedule, 90, now)
            .unwrap();
        assert_eq!(again, run);
        assert_eq!(outcome, super::StartOutcome::Retried);
    }
    let step = host
        .claim(&request)
        .unwrap()
        .expect("the kept review batch");
    assert_eq!(step.step, "review");
    assert_eq!(step.prompt, prompt, "the failed submit kept its batch");
    let mut current = Some(step);
    while let Some(step) = current {
        host.submit(
            run,
            &crate::api::StepResult {
                lease: step.lease,
                output: "{}".to_string(),
                usage: None,
                answered: None,
            },
        )
        .unwrap();
        current = host.claim(&request).unwrap();
    }
    assert_eq!(run_state(&host.store.lock().unwrap(), run).0, "done");
}
