use ck::model::{Author, Harness, Turn};
use ck::store::Store;
use ck::store::sessions::SessionMeta;
use jiff::Timestamp;
use serde_json::{Value, json};

use super::TEST_DEVICE;

fn meta(harness: Harness, id: &str, repo: Option<&str>, started_at: Timestamp) -> SessionMeta {
    SessionMeta {
        harness,
        native_id: id.to_string(),
        parent: None,
        cwd: format!("/work/{id}"),
        repo: repo.map(str::to_string),
        started_at,
    }
}

fn turns(turns: &[(Author, Option<Timestamp>, &str)]) -> Vec<Turn> {
    turns
        .iter()
        .map(|(author, at, text)| Turn {
            author: *author,
            at: *at,
            text: text.to_string(),
        })
        .collect()
}

/// Seeds a session through the store; there is no public way to read its
/// `sessions.seq` back.
pub fn seed_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    repo: Option<&str>,
    turns_in: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns_in
        .first()
        .and_then(|turn| turn.1)
        .unwrap_or_else(ck::model::now);
    let meta = meta(harness, id, repo, started_at);
    store
        .append_turns(TEST_DEVICE, &meta, 0, &turns(turns_in), ck::model::now())
        .expect("cannot seed the session");
}

pub fn append_session(
    store: &mut Store,
    harness: Harness,
    id: &str,
    first_turn: i64,
    turns_in: &[(Author, Option<Timestamp>, &str)],
) {
    let started_at = turns_in
        .first()
        .and_then(|turn| turn.1)
        .unwrap_or_else(ck::model::now);
    let meta = meta(harness, id, None, started_at);
    store
        .append_turns(
            TEST_DEVICE,
            &meta,
            first_turn,
            &turns(turns_in),
            ck::model::now(),
        )
        .expect("cannot append to the session");
}

pub fn quote_json(turn: i64, text: &str, states_fact: bool) -> Value {
    json!({"turn": turn, "text": text, "states_fact": states_fact})
}

pub fn finding_json(kind: &str, title: &str, body: &str, quotes: Value) -> Value {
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

pub fn extract_json(summary: &str, findings: Value) -> String {
    json!({"summary": summary, "findings": findings}).to_string()
}

pub fn decision_json(finding: usize, relation: &str, record: Option<&str>) -> Value {
    json!({"finding": finding, "relation": relation, "record": record})
}

pub fn judge_json(decisions: Value) -> String {
    json!({"decisions": decisions}).to_string()
}
