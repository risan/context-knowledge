use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::{Source, Status};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatedBy {
    pub device: Option<String>,
    pub action: String,
    pub restored_from: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkView {
    #[serde(rename = "type")]
    pub link_type: String,
    pub target: String,
    pub title: String,
    pub status: Status,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConflictSide {
    pub id: String,
    pub version: i64,
    pub title: String,
    pub body: String,
    pub status: Status,
    pub scope: String,
    pub valid_from: Option<Timestamp>,
    pub valid_until: Option<Timestamp>,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordView {
    pub id: String,
    pub version: i64,
    pub current_version: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub aliases: Vec<String>,
    pub scope: String,
    pub status: Status,
    pub valid_from: Option<Timestamp>,
    pub valid_until: Option<Timestamp>,
    pub sources: Vec<Source>,
    pub links: Vec<LinkView>,
    pub conflict_with: Vec<ConflictSide>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub updated_by: UpdatedBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Out,
    In,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelatedItem {
    pub direction: Direction,
    #[serde(rename = "type")]
    pub link_type: String,
    pub id: String,
    pub title: String,
    pub status: Status,
    pub scope: String,
    pub valid_from: Option<Timestamp>,
    pub valid_until: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordCounts {
    pub total: i64,
    pub unverified: i64,
    pub confirmed: i64,
    pub outdated: i64,
    pub conflict: i64,
    pub archived: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    Id,
    Title,
    Alias,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub version: i64,
    pub status: Status,
    pub scope: String,
    pub kind: String,
    pub title: String,
    pub snippet: String,
    #[serde(rename = "match")]
    pub match_kind: MatchKind,
    pub valid_from: Option<Timestamp>,
    pub valid_until: Option<Timestamp>,
}
