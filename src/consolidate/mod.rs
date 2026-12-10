//! Consolidation: the run's progress, its inputs, and the proposals the model
//! makes. The model only proposes; the server decides and writes (D4).

pub mod answer;
pub mod prompt;
pub mod rules;

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::api::GapView;
use crate::ids;
use crate::model::{RecordContent, RecordState};

pub const MAX_INPUT_JOBS: i64 = 200;
pub const MAX_RUN_RECORDS: usize = 400;
pub const MAX_RUN_QUERIES: usize = 100;
/// Items one review or query batch takes at most, whatever the budget; the
/// passages for the next batch are prepared up to this many.
pub const MAX_BATCH_ITEMS: usize = 60;
/// Items a batch takes at the smallest budget (and at DeepSeek's default).
pub const MIN_BATCH_ITEMS: usize = 20;
/// Budget chars one more batch item needs: a record with its candidates,
/// quotes and handles.
const CHARS_PER_BATCH_ITEM: usize = 7_500;

/// Items one batch takes for a provider allowing `max_input_chars`: 20 at the
/// default 150 000, more for a provider that reads more, so a large-context
/// model needs fewer calls for the same records.
pub fn batch_items(max_input_chars: usize) -> usize {
    (max_input_chars / CHARS_PER_BATCH_ITEM).clamp(MIN_BATCH_ITEMS, MAX_BATCH_ITEMS)
}
pub const MAX_CANDIDATES: usize = 4;
pub const QUERY_CANDIDATES: usize = 5;
pub const MAX_PHRASINGS: usize = 5;
pub const BODY_CUT: usize = 2_000;
pub const ALIASES_SHOWN: usize = 10;
pub const QUOTES_SHOWN: usize = 2;
pub const QUOTE_CUT: usize = 300;
pub const SUMMARY_CUT: usize = 2_000;
pub const SUMMARIES_SHOWN: usize = 4;
pub const MAX_PROPOSALS: usize = 1_000;
pub const MAX_RECOMPUTES: i64 = 3;
pub const MAX_REDOS: i64 = 2;
pub const MAX_SWEEP_RECORDS: usize = 1_000;
pub const MAX_NOTES: usize = 200;
pub const REASON_CHARS: usize = 500;
pub const DEFAULT_UNUSED_DAYS: i64 = 90;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsLeft {
    pub jobs: i64,
    pub queries: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryInput {
    pub seq: i64,
    pub text: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub count: i64,
    pub at: Timestamp,
    pub phrasings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    pub id: String,
    pub key: String,
    pub cut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchKind {
    Review,
    Expand,
    Answer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemInput {
    Record(String),
    Query(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchItem {
    pub input: ItemInput,
    pub handles: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub kind: BatchKind,
    pub handles: BTreeMap<String, Base>,
    pub items: Vec<BatchItem>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub start_record: usize,
}

impl Batch {
    pub fn record_bases(&self, handles: &[String]) -> Option<Vec<Base>> {
        handles
            .iter()
            .map(|handle| self.handles.get(handle).cloned())
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Merge {
        records: Vec<String>,
    },
    Contradiction {
        a: String,
        b: String,
    },
    Durable {
        from: Vec<String>,
        content: RecordContent,
    },
    Trivial {
        record: String,
    },
    Check {
        record: String,
        terms: Vec<String>,
        paths: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub input: ItemInput,
    pub op: Op,
    pub bases: Vec<Base>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub query: usize,
    pub base: Base,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub op: String,
    pub reason: String,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputCounts {
    pub jobs: i64,
    pub sessions: i64,
    pub records: i64,
    pub jobs_left: i64,
    pub queries: i64,
    pub queries_left: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReport {
    pub inputs: InputCounts,
    pub sweeps_unfinished: Vec<String>,
    pub gaps: Vec<GapView>,
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
    pub invalid: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsolidationProgress {
    pub unused_days: i64,
    pub bound: bool,
    pub inputs: Vec<i64>,
    pub sessions: Vec<i64>,
    pub left: InputsLeft,
    pub records: Vec<String>,
    pub next_record: usize,
    pub queries: Vec<QueryInput>,
    pub next_expand: usize,
    pub next_answer: usize,
    pub queries_from: Option<i64>,
    pub queries_to: Option<i64>,
    pub batch: Option<Batch>,
    pub proposals: Vec<Proposal>,
    pub answers: Vec<Answer>,
    pub gaps: Vec<usize>,
    pub notes: Vec<String>,
    pub conflicts: Vec<String>,
    pub invalid: i64,
    pub recomputes: i64,
    pub redos: i64,
}

impl ConsolidationProgress {
    pub fn start(unused_days: i64) -> ConsolidationProgress {
        ConsolidationProgress {
            unused_days,
            ..ConsolidationProgress::default()
        }
    }

    /// Records and queries still to be reviewed or answered.
    pub fn has_work_left(&self) -> bool {
        self.next_record < self.records.len()
            || self.queries.iter().any(|query| query.phrasings.is_empty())
            || self.next_answer < self.queries.len()
    }

    pub fn note(&mut self, note: String) {
        if self.notes.len() < MAX_NOTES {
            self.notes.push(note);
        }
    }
}

/// SHA-256 over the parts of a record's state that a consolidation decision
/// depends on. Sources are excluded on purpose: an extraction that adds
/// evidence meanwhile must not make every proposal stale (D6).
pub fn claim_key(state: &RecordState) -> String {
    let serialized = serde_json::to_string(&json!({
        "content": state.content,
        "status": state.status,
    }))
    .expect("a record state is a JSON value");

    ids::token_hash(&serialized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Quote, Source, Status};

    fn state(body: &str, status: Status) -> RecordState {
        RecordState {
            content: RecordContent {
                kind: "fact".to_string(),
                title: "Title".to_string(),
                body: body.to_string(),
                aliases: Vec::new(),
                scope: "global".to_string(),
                valid_from: None,
                valid_until: None,
            },
            status,
            sources: Vec::new(),
            links: Vec::new(),
        }
    }

    #[test]
    fn claim_key_covers_content_and_status_only() {
        let base = state("one", Status::Unverified);
        let key = claim_key(&base);

        let mut other_body = base.clone();
        other_body.content.body = "two".to_string();
        assert_ne!(claim_key(&other_body), key);

        let mut other_window = base.clone();
        other_window.content.valid_until = Some("2026-12-31T00:00:00Z".parse().unwrap());
        assert_ne!(claim_key(&other_window), key);

        let mut other_status = base.clone();
        other_status.status = Status::Confirmed;
        assert_ne!(claim_key(&other_status), key);

        let mut with_source = base.clone();
        with_source.sources.push(Source::Session {
            harness: "claude".to_string(),
            session: "s1".to_string(),
            quotes: vec![Quote {
                author: crate::model::Author::User,
                at: None,
                text: "quote".to_string(),
            }],
            added_at: "2026-12-01T00:00:00Z".parse().unwrap(),
        });
        assert_eq!(claim_key(&with_source), key);
    }

    #[test]
    fn batch_size_follows_the_provider_budget() {
        // DeepSeek's default budget keeps the batch it always had.
        assert_eq!(batch_items(150_000), 20);
        assert_eq!(batch_items(32_000), 20);
        // A large-context model takes more records per call, up to the cap
        // the passages are prepared for.
        assert_eq!(batch_items(300_000), 40);
        assert_eq!(batch_items(1_000_000), MAX_BATCH_ITEMS);
    }
}
