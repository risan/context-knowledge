use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::{Harness, RecordContent, Source, Status, Turn};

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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditRequest {
    pub base_version: i64,
    #[serde(flatten)]
    pub content: RecordContent,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    pub base_version: i64,
    pub note: Option<String>,
    pub owner_password: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreRequest {
    pub base_version: i64,
    pub version: i64,
    pub owner_password: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkRequest {
    pub base_version: i64,
    #[serde(rename = "type")]
    pub link_type: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WriteResponse {
    pub changed: bool,
    pub record: RecordView,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub server_version: String,
    pub device: String,
    pub records: RecordCounts,
    #[serde(default)]
    pub collection: CollectionStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    pub repo: Option<String>,
    #[serde(default)]
    pub all_repos: bool,
    #[serde(default)]
    pub history: bool,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub history: bool,
    pub results: Vec<SearchHit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelatedResponse {
    pub id: String,
    pub related: Vec<RelatedItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadResponse {
    pub turn_count: i64,
    pub accepted: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub harness: Harness,
    pub session: String,
    pub parent: Option<String>,
    pub device: String,
    pub cwd: String,
    pub repo: Option<String>,
    pub started_at: Timestamp,
    pub turn_count: i64,
    pub extracted_turns: i64,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunResult {
    Ok,
    Partial,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessRunReport {
    pub harness: Harness,
    pub installed: bool,
    pub sessions: i64,
    pub turns: i64,
    pub malformed: i64,
    pub unknown_format: i64,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipCounts {
    pub own_job: i64,
    pub excluded: i64,
    pub outside_include: i64,
    pub before_setup: i64,
    pub unresolved_parent: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownFormatSession {
    pub harness: Harness,
    pub session: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectRunReport {
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub history: bool,
    pub result: RunResult,
    pub harnesses: Vec<HarnessRunReport>,
    pub skipped: SkipCounts,
    pub unknown_format_sessions: Vec<UnknownFormatSession>,
    pub errors: Vec<String>,
    pub next_run_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectRunView {
    pub device: String,
    pub received_at: Timestamp,
    #[serde(flatten)]
    pub report: CollectRunReport,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCounts {
    pub total: i64,
    pub claude: i64,
    pub codex: i64,
    pub omp: i64,
    pub opencode: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionStatus {
    pub sessions: SessionCounts,
    pub runs: Vec<CollectRunView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUpload {
    pub harness: Harness,
    pub session: String,
    pub parent: Option<String>,
    pub cwd: String,
    pub repo: Option<String>,
    pub started_at: Timestamp,
    pub first_turn: i64,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListQuery {
    #[serde(default)]
    pub pending: bool,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListResponse {
    pub sessions: Vec<SessionSummary>,
}

impl RunResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunResult::Ok => "ok",
            RunResult::Partial => "partial",
            RunResult::Failed => "failed",
        }
    }
}
