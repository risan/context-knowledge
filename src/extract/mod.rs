use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::api::TokenUsage;
use crate::model::{Author, Quote, RecordContent};

pub mod merge;
pub mod output;
pub mod prompt;
pub mod trim;

/// Bytes of model output a step may return; larger output fails the step.
pub const MAX_STEP_OUTPUT: usize = 1_048_576;

/// The job row's progress between steps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub next_turn: i64,
    /// > 0 while the next part continues a turn that was split.
    pub next_char: usize,
    pub part: Option<PartSpan>,
    pub parts: i64,
    pub summary: Option<String>,
    pub findings: Vec<Finding>,
    pub decided: Vec<Option<Decision>>,
    /// Per finding: the store candidate set `(id, version)` its decision was
    /// made against, sorted by id. Compared as a set, never by order; progress
    /// saved earlier holds rank order.
    pub judged_against: Vec<Option<Vec<(String, i64)>>>,
    /// Per finding: the earlier-finding candidates its decision was made with.
    pub judged_earlier: Vec<Option<Vec<usize>>>,
    /// Per finding: judge answers that gave it no valid decision.
    pub judge_invalid: Vec<i64>,
    /// Findings decided new after repeated invalid judge answers.
    pub judge_fallbacks: BTreeSet<usize>,
    /// Findings to judge again (D27).
    pub retarget: BTreeMap<usize, Retarget>,
    /// The judge batch of the current claim.
    pub batch: Vec<Listed>,
    pub rejudges: i64,
    pub redos: i64,
    pub rejected: i64,
    pub invalid: i64,
    /// The exact offered repositories of the current extract step (`None` when
    /// repository choices are disabled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offered: Option<Vec<String>>,
    /// Tokens the provider reported for this job's answers so far.
    #[serde(skip_serializing_if = "TokenUsage::is_zero")]
    pub usage: TokenUsage,
    /// Smaller parts while redoing turns whose answer overflowed or was cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shrink: Option<Shrink>,
    /// The job is in progress: started and neither done nor failed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub admitted: bool,
}

/// Parts take at most `max_turns` turns while `next_turn < until_turn`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shrink {
    pub until_turn: i64,
    pub max_turns: i64,
}

impl Progress {
    pub fn start(from_turn: i64) -> Progress {
        Progress {
            next_turn: from_turn,
            ..Progress::default()
        }
    }

    /// Stored progress from before this version has no per-finding entry yet.
    pub fn align_snapshots(&mut self) {
        self.judged_earlier.resize(self.findings.len(), None);
        self.judge_invalid.resize(self.findings.len(), 0);
    }
}

/// Whole turns `[first, end)`, or with `chars = Some((a, b))` only chars
/// `[a, b)` of turn `first` (`end = first + 1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartSpan {
    pub first: i64,
    pub end: i64,
    pub chars: Option<(usize, usize)>,
    /// Chars of the previous piece repeated at the start of this one.
    #[serde(default)]
    pub overlap: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retarget {
    /// Every candidate that resolves to a record superseded before this
    /// finding.
    pub excluded: Vec<Target>,
    /// The findings that created the current (terminal) replacements.
    pub offer: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Normalized; scope is the session's.
    pub content: RecordContent,
    /// Link type and an index into `Progress.findings`.
    pub links: Vec<(String, usize)>,
    /// Author and `at` come from the stored turn.
    pub quotes: Vec<Quote>,
    pub confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Target {
    Record(String),
    Finding(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    New,
    Same(Target),
    Changed(Target),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub finding: usize,
    /// Store candidates at claim time, sorted by id.
    pub set: Vec<(String, i64)>,
    /// Earlier-finding candidates at claim time, before retarget offers.
    #[serde(default)]
    pub earlier: Vec<usize>,
    /// Handle (`"R1"..` or `"S1"..`; batches saved before `S` handles hold
    /// `"F<j>"`) to the target it names.
    pub handles: Vec<(String, Target)>,
}

/// One stored turn, the whole of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartTurn {
    pub turn: i64,
    pub author: Author,
    pub at: Option<Timestamp>,
    pub text: String,
    /// The text the extract prompt shows when it differs from `text` (a
    /// trimmed tool result); never stored or sent back.
    #[serde(skip)]
    pub shown: Option<String>,
}
