use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::model::{Harness, RecordContent, Source, Status, Turn};

/// Most touched-repository identities one upload may carry (R3).
pub const MAX_TOUCHED_REPOS: usize = 20;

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
    Semantic,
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
pub struct FlagRequest {
    pub base_version: i64,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlagResponse {
    pub job: JobView,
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
    #[serde(default)]
    pub jobs: JobsStatus,
    #[serde(default)]
    pub embedding: Option<EmbeddingStatus>,
    #[serde(default)]
    pub usage: Option<UsageStatus>,
    #[serde(default)]
    pub process: Option<ProcessStatus>,
    #[serde(default)]
    pub schedules: Vec<ScheduleStatus>,
    #[serde(default)]
    pub consolidation: Option<ConsolidationStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageItem {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub scope: String,
    pub search_hits: i64,
    pub gets: i64,
    pub related_hits: i64,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZeroResultQuery {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub history: bool,
    pub device: String,
    pub at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageStatus {
    pub most_used: Vec<UsageItem>,
    pub unused: Vec<UsageItem>,
    pub zero_result_queries: Vec<ZeroResultQuery>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddingState {
    Disabled,
    Missing,
    Loading,
    Indexing,
    Ready,
    Failed,
}

impl EmbeddingState {
    pub fn as_str(&self) -> &'static str {
        match self {
            EmbeddingState::Disabled => "disabled",
            EmbeddingState::Missing => "missing",
            EmbeddingState::Loading => "loading",
            EmbeddingState::Indexing => "indexing",
            EmbeddingState::Ready => "ready",
            EmbeddingState::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingStatus {
    pub model: String,
    pub state: EmbeddingState,
    pub error: Option<String>,
    pub dims: Option<usize>,
    pub indexed: i64,
    pub pending: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStatus {
    pub rss_bytes: u64,
    pub peak_rss_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    pub repo: Option<String>,
    #[serde(default)]
    pub all_repos: bool,
    #[serde(default)]
    pub history: bool,
    #[serde(default)]
    pub semantic: bool,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub history: bool,
    pub results: Vec<SearchHit>,
    #[serde(default = "predates_hybrid")]
    pub fallback: bool,
    #[serde(default = "predates_hybrid_reason")]
    pub fallback_reason: Option<String>,
}

// A new client reading an old server must report keyword fallback, not hybrid.
fn predates_hybrid() -> bool {
    true
}

fn predates_hybrid_reason() -> Option<String> {
    Some("the server predates hybrid search".to_string())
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
    // A new client reading an older server sees no agy sessions.
    #[serde(default)]
    pub agy: i64,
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
    #[serde(default)]
    pub touched_repos: Vec<String>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Pending,
    Running,
    Done,
    Failed,
}

impl JobState {
    pub fn as_str(&self) -> &'static str {
        match self {
            JobState::Pending => "pending",
            JobState::Running => "running",
            JobState::Done => "done",
            JobState::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<JobState> {
        match text {
            "pending" => Some(JobState::Pending),
            "running" => Some(JobState::Running),
            "done" => Some(JobState::Done),
            "failed" => Some(JobState::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOffer {
    pub name: String,
    pub max_input_chars: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRequest {
    pub providers: Vec<ProviderOffer>,
    #[serde(default)]
    pub repos: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimResponse {
    pub step: Option<ClaimedStep>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedStep {
    pub job: i64,
    pub lease: String,
    pub job_type: String,
    pub step: String,
    pub provider: String,
    pub timeout_secs: u64,
    pub system: String,
    pub prompt: String,
}

// The prompt is session text, so a Debug of the whole step would put it in logs.
impl std::fmt::Debug for ClaimedStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimedStep")
            .field("job", &self.job)
            .field("step", &self.step)
            .field("provider", &self.provider)
            .finish()
    }
}

/// Tokens a provider reported for one model answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

impl TokenUsage {
    pub fn is_zero(&self) -> bool {
        *self == TokenUsage::default()
    }

    pub fn add(&mut self, other: Option<TokenUsage>) {
        let Some(other) = other else {
            return;
        };
        self.input_tokens = capped_sum(self.input_tokens, other.input_tokens);
        self.cached_input_tokens = capped_sum(self.cached_input_tokens, other.cached_input_tokens);
        self.output_tokens = capped_sum(self.output_tokens, other.output_tokens);
    }
}

/// Stored counts stay SQLite integers, so a bogus report cannot break the
/// status totals.
const MAX_TOKEN_COUNT: u64 = i64::MAX as u64;

fn capped_sum(total: u64, more: u64) -> u64 {
    total.saturating_add(more).min(MAX_TOKEN_COUNT)
}

/// Why a step failed, when the worker knows; a newer worker's kind this server
/// does not know is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The provider is out of credit: HTTP 402, or a CLI usage-limit message.
    OutOfCredit,
    /// The provider cut the answer at its output limit.
    Truncated,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepResult {
    pub lease: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    /// The provider returned a completed HTTP success; `None` is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepFailure {
    pub lease: String,
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FailureKind>,
    /// The provider returned a completed HTTP success; `None` is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOutcome {
    pub job: i64,
    pub state: JobState,
    pub step: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub id: i64,
    pub job_type: String,
    pub state: JobState,
    pub step: String,
    pub harness: Option<Harness>,
    pub session: Option<String>,
    #[serde(default)]
    pub record: Option<String>,
    pub from_turn: Option<i64>,
    pub to_turn: Option<i64>,
    pub attempts: i64,
    pub failures: i64,
    pub last_error: Option<String>,
    pub retry_at: Option<Timestamp>,
    pub worker: Option<String>,
    pub provider: Option<String>,
    pub route: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GapView {
    pub query: String,
    pub repo: Option<String>,
    pub all_repos: bool,
    pub count: i64,
    pub last_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    pub run: i64,
    pub trigger: String,
    pub state: JobState,
    pub created_at: Timestamp,
    pub applied_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub changes: i64,
    pub reverted: i64,
    pub gaps: i64,
    pub checks: i64,
    pub conflicts: i64,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationView {
    pub op: String,
    pub reason: String,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertedView {
    pub at: Timestamp,
    pub by: String,
    pub version: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeView {
    pub seq: i64,
    pub record: String,
    pub title: String,
    pub from_version: Option<i64>,
    pub to_version: i64,
    pub operations: Vec<OperationView>,
    pub created_at: Timestamp,
    pub reverted: Option<RevertedView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckView {
    pub job: i64,
    pub record: String,
    pub repo: String,
    pub state: JobState,
    pub step: String,
    pub outcome: Option<String>,
    pub commit: Option<String>,
    pub reason: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReportView {
    pub summary: RunSummary,
    pub inputs: crate::consolidate::InputCounts,
    pub sweeps_unfinished: Vec<String>,
    pub changes: Vec<ChangeView>,
    pub gaps: Vec<GapView>,
    pub checks: Vec<CheckView>,
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
    pub invalid: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartRunResponse {
    pub run: RunSummary,
    pub outcome: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunList {
    pub runs: Vec<RunSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertRequest {
    #[serde(default)]
    pub owner_password: Option<String>,
    #[serde(default)]
    pub change: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertEntry {
    pub seq: i64,
    pub record: String,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedEntry {
    pub seq: i64,
    pub record: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertResponse {
    pub reverted: Vec<RevertEntry>,
    pub refused: Vec<RefusedEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleStatus {
    pub name: String,
    pub every: Option<String>,
    /// `on`, `off` or `not_configured`.
    pub state: String,
    pub last_run: Option<i64>,
    pub last_started_at: Option<Timestamp>,
    pub last_finished_at: Option<Timestamp>,
    pub last_result: Option<String>,
    pub last_message: Option<String>,
    pub next_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationStatus {
    pub last_run: Option<RunSummary>,
    pub changes: Vec<ChangeView>,
    pub more_changes: bool,
    pub gaps: Vec<GapView>,
    pub waiting_checks: Vec<CheckView>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCounts {
    pub pending: i64,
    pub running: i64,
    pub failed: i64,
    pub done: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingCounts {
    pub accepted: i64,
    pub rejected: i64,
    pub invalid: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPauseView {
    pub provider: String,
    /// `out_of_credit`: the provider is out of credit (HTTP 402) or at a CLI usage limit.
    pub reason: String,
    pub since: Timestamp,
    pub next_try_at: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JobsStatus {
    pub counts: JobCounts,
    pub waiting_sessions: i64,
    pub findings: FindingCounts,
    #[serde(default)]
    pub failure_events: i64,
    /// Reported tokens over all extraction jobs, done and unfinished.
    #[serde(default)]
    pub tokens: TokenUsage,
    /// Providers no claim is routed to until their next try.
    #[serde(default)]
    pub paused_providers: Vec<ProviderPauseView>,
    /// Extracted jobs that wait for an earlier session's job to finish.
    #[serde(default)]
    pub waiting_for_earlier: i64,
    /// Pending sub-agent jobs no worker takes while `[jobs] subagents` is
    /// off; they are not in `counts.pending` or `pending`.
    #[serde(default)]
    pub skipped_subagent_jobs: i64,
    pub pending: Vec<JobView>,
    pub running: Vec<JobView>,
    pub failed: Vec<JobView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_step_reports_still_parse() {
        let result: StepResult = serde_json::from_str(r#"{"lease":"l1","output":"{}"}"#).unwrap();
        let failure: StepFailure =
            serde_json::from_str(r#"{"lease":"l1","error":"HTTP 402: no"}"#).unwrap();

        assert_eq!(result.usage, None);
        assert_eq!(result.answered, None);
        assert_eq!(failure.usage, None);
        assert_eq!(failure.kind, None);
        assert_eq!(failure.answered, None);
    }

    #[test]
    fn absent_report_fields_are_not_sent() {
        let result = StepResult {
            lease: "l1".to_string(),
            output: "{}".to_string(),
            usage: None,
            answered: None,
        };
        let failure = StepFailure {
            lease: "l1".to_string(),
            error: "boom".to_string(),
            usage: None,
            kind: None,
            answered: None,
        };

        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            r#"{"lease":"l1","output":"{}"}"#
        );
        assert_eq!(
            serde_json::to_string(&failure).unwrap(),
            r#"{"lease":"l1","error":"boom"}"#
        );
    }

    #[test]
    fn report_fields_round_trip() {
        let failure = StepFailure {
            lease: "l1".to_string(),
            error: "HTTP 402".to_string(),
            usage: Some(TokenUsage {
                input_tokens: 1000,
                cached_input_tokens: 600,
                output_tokens: 200,
            }),
            kind: Some(FailureKind::OutOfCredit),
            answered: Some(false),
        };
        let text = serde_json::to_string(&failure).unwrap();

        assert!(text.contains(r#""kind":"out_of_credit""#), "{text}");
        assert!(text.contains(r#""cached_input_tokens":600"#), "{text}");
        assert_eq!(serde_json::from_str::<StepFailure>(&text).unwrap(), failure);
    }

    #[test]
    fn token_counts_saturate_at_the_largest_sqlite_integer() {
        let mut usage = TokenUsage {
            input_tokens: 5,
            cached_input_tokens: 0,
            output_tokens: 0,
        };
        let huge = TokenUsage {
            input_tokens: u64::MAX,
            cached_input_tokens: i64::MAX as u64,
            output_tokens: 7,
        };

        usage.add(Some(huge));
        usage.add(Some(huge));

        assert_eq!(usage.input_tokens, i64::MAX as u64);
        assert_eq!(usage.cached_input_tokens, i64::MAX as u64);
        assert_eq!(usage.output_tokens, 14);
    }

    #[test]
    fn unknown_failure_kind_is_other() {
        let failure: StepFailure =
            serde_json::from_str(r#"{"lease":"l1","error":"x","kind":"later"}"#).unwrap();

        assert_eq!(failure.kind, Some(FailureKind::Other));
    }

    #[test]
    fn older_jobs_status_without_tokens_parses() {
        let status: JobsStatus = serde_json::from_str(
            r#"{"counts":{"pending":0,"running":0,"failed":0,"done":1},"waiting_sessions":0,
                "findings":{"accepted":1,"rejected":0,"invalid":0},
                "pending":[],"running":[],"failed":[]}"#,
        )
        .unwrap();

        assert!(status.tokens.is_zero());
        assert_eq!(status.skipped_subagent_jobs, 0);
    }
}
