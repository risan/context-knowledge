use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::{
    ClaimedStep, FailureKind, FindingCounts, JobCounts, JobState, JobView, JobsStatus,
    MAX_TOUCHED_REPOS, ProviderOffer, StepFailure, StepOutcome, StepResult, TokenUsage,
};
use crate::config::{JobSettings, ToolResults};
use crate::embedding::{EngineState, Semantic, record_text};
use crate::extract::merge::{self, MergePlan, RecordRef};
use crate::extract::output::{default_scope, parse_extract_offered, parse_judge};
use crate::extract::prompt::{
    JUDGE_SYSTEM, JudgeItem, KnownTitle, PromptSession, covered_turns, extract_context,
    extract_prompt, extract_system, judge_budget, judge_item_cost, judge_prompt, offered_prefix,
    plan_part,
};
use crate::extract::trim;
use crate::extract::{
    Decision, Finding, Listed, MAX_STEP_OUTPUT, PartSpan, PartTurn, Progress, Shrink, Target,
};
use crate::ids;
use crate::model::{Action, Change, Harness, Link, Status};
use crate::store::records::{create_record_tx, load_record, write_version_tx};
use crate::store::similar::{CandidateQuery, candidates, fill_job_findings, job_candidates};
use crate::store::{Store, StoreError, StoredRecord};

pub const BUILTIN_WORKER: &str = "@server";
pub const RETENTION_DAYS: i64 = 30;
pub const AUTO_RETRY_LIMIT: i64 = 5;
/// A consolidation run retries a transport failure this many times, and waits
/// this long between tries: a long run on a flaky connection must not stop.
pub const TRANSPORT_RETRY_LIMIT: i64 = 60;
pub const TRANSPORT_RETRY_SECS: i64 = 30;
pub const MAX_REJUDGES: i64 = 3;
pub const JUDGE_INVALID_LIMIT: i64 = 3;
pub const CANDIDATE_LIMIT: usize = 5;
pub const MAX_LISTED: usize = 20;

pub(crate) const JOB_COLUMNS: &str = "id, job_type, state, session_seq, from_turn, to_turn, step, \
     progress, attempts, failures, last_error, retry_at, lease, worker, provider, \
     created_at, updated_at, finished_at, record_id";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub released: i64,
    pub requeued: i64,
    pub enqueued: i64,
    pub purged_turns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSummary {
    pub summary: String,
    pub through_turn: i64,
    pub record_ids: Vec<String>,
    pub job_id: i64,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug)]
pub(crate) struct JobRow {
    pub(crate) id: i64,
    pub(crate) job_type: String,
    pub(crate) state: JobState,
    pub(crate) session_seq: Option<i64>,
    pub(crate) from_turn: Option<i64>,
    pub(crate) to_turn: Option<i64>,
    pub(crate) step: String,
    pub(crate) progress: String,
    pub(crate) attempts: i64,
    pub(crate) failures: i64,
    pub(crate) last_error: Option<String>,
    pub(crate) retry_at: Option<String>,
    pub(crate) lease: Option<String>,
    pub(crate) worker: Option<String>,
    pub(crate) provider: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) finished_at: Option<String>,
    pub(crate) record_id: Option<String>,
}

#[derive(Clone, Debug)]
struct JobSession {
    seq: i64,
    harness: Harness,
    native_id: String,
    repo: Option<String>,
    touched: Vec<String>,
    started_at: Timestamp,
}

impl JobSession {
    /// The repositories offered to the model: the session repository first,
    /// then the stored touched set in first-accepted order (D8).
    fn offered(&self) -> Option<Vec<String>> {
        if self.touched.is_empty() {
            return None;
        }
        let mut offered = Vec::new();
        if let Some(repo) = &self.repo {
            offered.push(repo.clone());
        }
        for repo in &self.touched {
            if offered.len() >= MAX_TOUCHED_REPOS {
                break;
            }
            if !offered.contains(repo) {
                offered.push(repo.clone());
            }
        }

        Some(offered)
    }
}

pub(crate) enum CheckOutcome {
    Pending { step: String, message: String },
    Done { message: String, stats: Value },
    Failed { error: String },
}

pub(crate) enum ClaimAttempt {
    Claimed(Box<ClaimedStep>),
    Again,
    None,
}

pub(crate) fn parse_time(text: &str, field: &str) -> Result<Timestamp, StoreError> {
    text.parse()
        .map_err(|_| StoreError::Data(format!("invalid {field} timestamp {text:?}")))
}

fn optional_time(text: Option<String>, field: &str) -> Result<Option<Timestamp>, StoreError> {
    text.map(|text| parse_time(&text, field)).transpose()
}

pub(crate) fn job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    let state: String = row.get(2)?;
    let state = JobState::parse(&state).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(2, "state".to_string(), rusqlite::types::Type::Text)
    })?;

    Ok(JobRow {
        id: row.get(0)?,
        job_type: row.get(1)?,
        state,
        session_seq: row.get(3)?,
        from_turn: row.get(4)?,
        to_turn: row.get(5)?,
        step: row.get(6)?,
        progress: row.get(7)?,
        attempts: row.get(8)?,
        failures: row.get(9)?,
        last_error: row.get(10)?,
        retry_at: row.get(11)?,
        lease: row.get(12)?,
        worker: row.get(13)?,
        provider: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        finished_at: row.get(17)?,
        record_id: row.get(18)?,
    })
}

pub(crate) fn load_job(conn: &Connection, id: i64) -> Result<Option<JobRow>, StoreError> {
    let row = conn
        .query_row(
            &format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"),
            [id],
            job_row,
        )
        .optional()?;

    Ok(row)
}

fn load_session(conn: &Connection, seq: i64) -> Result<Option<JobSession>, StoreError> {
    let row = conn
        .query_row(
            "SELECT seq, harness, native_id, repo, started_at FROM sessions WHERE seq = ?1",
            [seq],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((seq, harness, native_id, repo, started_at)) = row else {
        return Ok(None);
    };
    let harness = Harness::parse(&harness)
        .ok_or_else(|| StoreError::Data(format!("unknown session harness {harness:?}")))?;
    let touched = {
        let mut statement =
            conn.prepare("SELECT repo FROM session_repos WHERE session_seq = ?1 ORDER BY ord")?;
        let rows = statement.query_map([seq], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    Ok(Some(JobSession {
        seq,
        harness,
        native_id,
        repo,
        touched,
        started_at: parse_time(&started_at, "started_at")?,
    }))
}

fn progress_of(row: &JobRow) -> Result<Progress, StoreError> {
    let mut progress: Progress = serde_json::from_str(&row.progress)
        .map_err(|error| StoreError::Data(format!("invalid job progress JSON: {error}")))?;
    progress.align_snapshots();

    Ok(progress)
}

fn job_error(error: String) -> StoreError {
    StoreError::Data(error)
}

pub(crate) fn check_lease(row: &JobRow, lease: &str) -> Result<(), StoreError> {
    if row.state != JobState::Running || row.lease.as_deref() != Some(lease) {
        return Err(StoreError::LeaseLost(format!(
            "job {} is no longer leased to this worker",
            row.id
        )));
    }

    Ok(())
}

pub(crate) fn cut_error(error: &str) -> String {
    error.chars().take(2_000).collect()
}

/// Whether a failure is a transport problem likely to pass on its own: a
/// dropped connection, a timeout, a 5xx. A bad answer or a refused key is not.
pub(crate) fn transient_failure(error: &str) -> bool {
    [
        "io: ",
        "timeout",
        "timed out",
        "connection",
        "Peer disconnected",
        "HTTP 5",
        // DeepSeek answers 503 then an empty body when it is overloaded.
        "empty response",
    ]
    .iter()
    .any(|mark| error.contains(mark))
}

pub(crate) fn backoff_seconds(failures: i64) -> i64 {
    60 * 4i64.pow(u32::try_from(failures.saturating_sub(1)).unwrap_or(0))
}

/// The `routes` key a pending job claims by: the judge step of an extraction
/// job uses the `[jobs] judge` route when one is set.
pub(crate) fn route_key<'a>(job_type: &'a str, step: &str, settings: &JobSettings) -> &'a str {
    if job_type == "extraction"
        && step == "judge"
        && settings.routes.contains_key(crate::config::JUDGE_ROUTE)
    {
        crate::config::JUDGE_ROUTE
    } else {
        job_type
    }
}

pub(crate) fn provider_for(
    job_type: &str,
    settings: &JobSettings,
    offers: &[ProviderOffer],
) -> Option<(String, usize)> {
    match settings.routes.get(job_type) {
        Some(route) => offers
            .iter()
            .find(|offer| &offer.name == route)
            .map(|offer| (offer.name.clone(), offer.max_input_chars)),
        None => offers
            .iter()
            .min_by(|a, b| a.name.cmp(&b.name))
            .map(|offer| (offer.name.clone(), offer.max_input_chars)),
    }
}

/// A candidate set as an id-sorted list. Only membership counts when sets are
/// compared: the fused rank moves with index statistics, and a record that
/// changed rank is still the record the judge saw.
fn candidate_set(records: &[StoredRecord]) -> Vec<(String, i64)> {
    let mut set: Vec<(String, i64)> = records
        .iter()
        .map(|record| (record.id.clone(), record.version))
        .collect();
    set.sort();

    set
}

/// Whether two lists hold the same members in any order. Progress saved before
/// candidate sets were sorted holds them in rank order.
fn same_members<T: Ord>(left: &[T], right: &[T]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut left: Vec<&T> = left.iter().collect();
    let mut right: Vec<&T> = right.iter().collect();
    left.sort();
    right.sort();

    left == right
}

fn finding_candidates(
    conn: &Connection,
    semantic: Option<&Semantic>,
    finding: &Finding,
) -> Result<Vec<StoredRecord>, StoreError> {
    candidates(
        conn,
        semantic,
        &finding.content.scope,
        &CandidateQuery::of(&finding.content),
        CANDIDATE_LIMIT,
    )
}

/// The indices of the findings that have no decision yet.
fn undecided_of(progress: &Progress) -> Vec<usize> {
    (0..progress.findings.len())
        .filter(|index| {
            progress
                .decided
                .get(*index)
                .is_none_or(|decision| decision.is_none())
        })
        .collect()
}

fn load_turns(
    conn: &Connection,
    session_seq: i64,
    from: i64,
    to: i64,
) -> Result<Vec<PartTurn>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT seq, author, at, text FROM session_turns
         WHERE session_seq = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
    )?;
    let rows = statement.query_map(params![session_seq, from, to], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;

    let mut turns = Vec::new();
    for row in rows {
        let (turn, author, at, text) = row?;
        let author = crate::model::Author::parse(&author)
            .ok_or_else(|| StoreError::Data(format!("unknown turn author {author:?}")))?;
        turns.push(PartTurn {
            turn,
            author,
            at: optional_time(at, "turn at")?,
            text,
            shown: None,
        });
    }

    Ok(turns)
}

fn turn_from_row(row: (i64, String, Option<String>, String)) -> Result<PartTurn, StoreError> {
    let (turn, author, at, text) = row;
    let author = crate::model::Author::parse(&author)
        .ok_or_else(|| StoreError::Data(format!("unknown turn author {author:?}")))?;

    Ok(PartTurn {
        turn,
        author,
        at: optional_time(at, "turn at")?,
        text,
        shown: None,
    })
}

/// The class `first` takes when it continues a turn collect split: walks back
/// over the stored chunks it continues and classifies the chain's head.
fn inherited_class(
    conn: &Connection,
    session_seq: i64,
    first: &PartTurn,
) -> Result<Option<bool>, StoreError> {
    let mut current = first.clone();
    let mut class = None;
    while let Some(previous) = load_turns(conn, session_seq, current.turn - 1, current.turn)?.pop()
    {
        if !trim::continues_split(&previous, &current) {
            break;
        }
        class = Some(trim::is_call(&previous.text));
        current = previous;
    }

    Ok(class)
}

/// Reads the session range only as far as the next part needs it: one turn
/// while a piece is in progress, else whole turns while they fit the budget.
/// Unless results are sent whole, tool results get `shown` (cut, or a
/// left-out note), so the budget walk counts what is sent. A left-out result
/// whose piece was in progress is shown as its note too, and whole turns
/// follow it: the rest of its text is never sent (R8).
fn load_claim_turns(
    conn: &Connection,
    session_seq: i64,
    from: i64,
    to: i64,
    next_char: usize,
    budget: usize,
    tool_results: ToolResults,
) -> Result<Vec<PartTurn>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT seq, author, at, text FROM session_turns
         WHERE session_seq = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
    )?;
    let rows = statement.query_map(params![session_seq, from, to], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;

    let mut turns: Vec<PartTurn> = Vec::new();
    let mut used = 0usize;
    let mut previous_call = false;
    for row in rows {
        let mut turn = turn_from_row(row?)?;
        // A piece in progress finishes over the full text (R2), so it is
        // never cut; left out, it is replaced by its note (R8).
        let shaped = match tool_results {
            ToolResults::Whole => false,
            ToolResults::Cut(_) => next_char == 0,
            ToolResults::LeftOut => true,
        };
        if shaped {
            let call = match turns.last() {
                Some(previous) => trim::class_after(Some((previous, previous_call)), &turn),
                None => match inherited_class(conn, session_seq, &turn)? {
                    Some(class) => class,
                    None => trim::is_call(&turn.text),
                },
            };
            trim::set_shown(&mut turn, call, tool_results);
            previous_call = call;
        }
        if turns.is_empty() {
            used = crate::extract::prompt::turn_cost(&turn);
        } else {
            let cost = crate::extract::prompt::turn_cost(&turn);
            if used + cost > budget {
                break;
            }
            used += cost;
        }
        turns.push(turn);
        if next_char > 0 && turns[0].shown.is_none() {
            break;
        }
    }

    Ok(turns)
}

fn part_turns(
    conn: &Connection,
    session_seq: i64,
    part: &PartSpan,
) -> Result<Vec<PartTurn>, StoreError> {
    if part.chars.is_some() {
        return load_turns(conn, session_seq, part.first, part.first + 1);
    }

    load_turns(conn, session_seq, part.first, part.end)
}

fn stored_summary(
    conn: &Connection,
    session_seq: i64,
) -> Result<Option<StoredSummary>, StoreError> {
    let row = conn
        .query_row(
            "SELECT summary, through_turn, record_ids, job_id, updated_at
             FROM session_summaries WHERE session_seq = ?1",
            [session_seq],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((summary, through_turn, record_ids, job_id, updated_at)) = row else {
        return Ok(None);
    };
    let record_ids: Vec<String> = serde_json::from_str(&record_ids)
        .map_err(|error| StoreError::Data(format!("invalid summary record ids: {error}")))?;

    Ok(Some(StoredSummary {
        summary,
        through_turn,
        record_ids,
        job_id,
        updated_at: parse_time(&updated_at, "updated_at")?,
    }))
}

fn claim_titles(
    conn: &Connection,
    session_seq: i64,
    progress: &Progress,
) -> Result<Vec<KnownTitle>, StoreError> {
    let stored = stored_summary(conn, session_seq)?
        .map(|summary| summary.record_ids)
        .unwrap_or_default();
    let mut titles = Vec::new();
    for finding in progress.findings.iter().rev() {
        titles.push(KnownTitle {
            title: finding.content.title.clone(),
            scope: finding.content.scope.clone(),
        });
    }
    for id in stored.iter().rev() {
        if let Some(record) = load_record(conn, id, None)? {
            titles.push(KnownTitle {
                title: record.state.content.title,
                scope: record.state.content.scope,
            });
        }
    }

    Ok(titles)
}

struct OwnedCandidate {
    handle: String,
    content: crate::model::RecordContent,
    status: Option<Status>,
}

struct BuiltItem {
    finding: usize,
    candidates: Vec<OwnedCandidate>,
    set: Vec<(String, i64)>,
    earlier: Vec<usize>,
    handles: Vec<(String, Target)>,
}

fn judge_item<'a>(findings: &'a [Finding], item: &'a BuiltItem) -> JudgeItem<'a> {
    JudgeItem {
        finding: item.finding,
        content: &findings[item.finding].content,
        candidates: item
            .candidates
            .iter()
            .map(|candidate| {
                (
                    candidate.handle.clone(),
                    &candidate.content,
                    candidate.status,
                )
            })
            .collect(),
    }
}

/// Builds the judge items of the undecided findings in order, one per call, so
/// a claim asks for the candidates of the findings its batch lists and no
/// others.
struct JudgeItems<'a> {
    conn: &'a Connection,
    semantic: Option<&'a Semantic>,
    progress: &'a Progress,
    undecided: std::slice::Iter<'a, usize>,
    handle_number: usize,
    session_number: usize,
}

impl<'a> JudgeItems<'a> {
    fn new(
        conn: &'a Connection,
        semantic: Option<&'a Semantic>,
        progress: &'a Progress,
        undecided: &'a [usize],
    ) -> JudgeItems<'a> {
        JudgeItems {
            conn,
            semantic,
            progress,
            undecided: undecided.iter(),
            handle_number: 0,
            session_number: 0,
        }
    }

    fn build(&mut self, index: usize) -> Result<BuiltItem, StoreError> {
        let progress: &'a Progress = self.progress;
        let findings = &progress.findings;
        let retarget = progress.retarget.get(&index);
        let excluded: HashSet<Target> = retarget
            .map(|retarget| retarget.excluded.iter().cloned().collect())
            .unwrap_or_default();
        let mut candidates = Vec::new();
        let mut handles = Vec::new();

        let records = finding_candidates(self.conn, self.semantic, &findings[index])?;
        for record in &records {
            let target = Target::Record(record.id.clone());
            if excluded.contains(&target) {
                continue;
            }
            self.handle_number += 1;
            let handle = format!("R{}", self.handle_number);
            candidates.push(OwnedCandidate {
                handle: handle.clone(),
                content: record.state.content.clone(),
                status: Some(record.state.status),
            });
            handles.push((handle, target));
        }

        let mut earlier =
            job_candidates(self.conn, self.semantic, findings, index, CANDIDATE_LIMIT)?;
        let earlier_before_offers = earlier.clone();
        if let Some(retarget) = retarget {
            for offer in &retarget.offer {
                if findings[*offer].content.scope != findings[index].content.scope {
                    continue;
                }
                if !earlier.contains(offer) {
                    earlier.push(*offer);
                }
            }
        }
        for earlier_index in earlier {
            let target = Target::Finding(earlier_index);
            if earlier_index >= index || excluded.contains(&target) {
                continue;
            }
            self.session_number += 1;
            let handle = format!("S{}", self.session_number);
            candidates.push(OwnedCandidate {
                handle: handle.clone(),
                content: findings[earlier_index].content.clone(),
                status: None,
            });
            handles.push((handle, target));
        }

        Ok(BuiltItem {
            finding: index,
            candidates,
            set: candidate_set(&records),
            earlier: earlier_before_offers,
            handles,
        })
    }
}

impl Iterator for JudgeItems<'_> {
    type Item = Result<BuiltItem, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        let index = *self.undecided.next()?;

        Some(self.build(index))
    }
}

/// An extraction job is in progress while it runs, or waits in the queue
/// after it was admitted; failing ends it (D10).
const IN_PROGRESS: &str = "job_type = 'extraction' AND (state = 'running'
     OR (state = 'pending' AND json_extract(progress, '$.admitted') = 1))";

/// A skipped job (R2): a pending extraction job of a sub-agent session that was
/// never admitted, while `[jobs] subagents` is off. No worker claims it, and it
/// takes no admission slot. Columns are unqualified: the fragment reads the one
/// outer `jobs` table of each query.
const SKIPPED_SUBAGENT: &str = "job_type = 'extraction' AND state = 'pending'
     AND json_extract(progress, '$.admitted') IS NOT 1
     AND session_seq IN (SELECT seq FROM sessions WHERE parent_native_id IS NOT NULL)";

/// The skipped-job condition for `settings`; `0` (no job) while sub-agents are
/// extracted.
fn skipped_subagent(settings: &JobSettings) -> &'static str {
    if settings.subagents {
        "0"
    } else {
        SKIPPED_SUBAGENT
    }
}

pub(crate) fn in_progress_count(conn: &Connection) -> Result<i64, StoreError> {
    let count = conn.query_row(
        &format!("SELECT COUNT(*) FROM jobs WHERE {IN_PROGRESS}"),
        [],
        |row| row.get(0),
    )?;

    Ok(count)
}

/// The earliest in-progress extraction job, in claim order; it is never
/// blocked.
fn earliest_in_progress(conn: &Connection) -> Result<Option<(i64, String)>, StoreError> {
    let earliest = conn
        .query_row(
            &format!(
                "SELECT id, order_at FROM jobs WHERE {IN_PROGRESS} ORDER BY order_at, id LIMIT 1"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    Ok(earliest)
}

/// A job may decide, judge or apply only when no extraction job before it in
/// claim order is in progress (R6). Compares the stored `order_at` text, as the
/// claim order does.
pub(crate) fn blocked(conn: &Connection, job: i64) -> Result<bool, StoreError> {
    let blocked = conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM jobs j, jobs e
             WHERE j.id = ?1 AND e.id <> j.id AND e.job_type = 'extraction'
               AND (e.state = 'running'
                    OR (e.state = 'pending' AND json_extract(e.progress, '$.admitted') = 1))
               AND (e.order_at < j.order_at OR (e.order_at = j.order_at AND e.id < j.id)))",
        [job],
        |row| row.get(0),
    )?;

    Ok(blocked)
}

/// How long after its last change a record still counts as just written for
/// `embedding_behind`.
const EMBED_LAG_SECS: i64 = 120;

/// How long a step waits for an engine that is loading or building its index.
const EMBED_BUILD_GRACE: Duration = Duration::from_secs(30 * 60);

/// Whether a judge step should wait for the embedder. A judge compares through
/// the vector index, so the step waits while the engine is still loading or
/// indexing, and while a running embedder serves a ready engine and a record
/// changed within `EMBED_LAG_SECS` is still queued or its batch is being
/// applied. Older queue rows are not waited for: a record the embedder cannot
/// finish must never hold the job queue. With no model configured, missing or
/// failed (keyword-only mode) nothing waits.
fn embedding_behind(
    conn: &Connection,
    semantic: Option<&Semantic>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let Some(semantic) = semantic else {
        return Ok(false);
    };
    if semantic.is_missing_or_failed() {
        return Ok(false);
    }
    // Still building the index: a judge that runs now compares against a
    // partial one, and a finding it calls new is a duplicate the index would
    // have matched a second later. Bounded: an engine that never finishes (a
    // dead thread leaves `Indexing` behind) must not stall judging forever, so
    // after the grace the step runs against the keyword index as it always did.
    if let Some(building) = semantic.building_for() {
        return Ok(building < EMBED_BUILD_GRACE);
    }
    if semantic.state() != EngineState::Ready || !semantic.is_draining() {
        return Ok(false);
    }
    // A batch clears the queue before its vectors reach the index, so the
    // queue alone would say the index is current.
    if semantic.is_applying() {
        return Ok(true);
    }
    let since = now - SignedDuration::from_secs(EMBED_LAG_SECS);
    let behind = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM embed_queue q JOIN records r ON r.id = q.record_id
                        WHERE r.updated_at >= ?1)",
        [since.to_string()],
        |row| row.get(0),
    )?;

    Ok(behind)
}

/// Whether a step that decides and applies findings must wait: an earlier
/// session's job is in progress, or the vector index is behind so a candidate
/// it would match is not there yet.
fn must_wait(
    conn: &Connection,
    semantic: Option<&Semantic>,
    job: i64,
    now: Timestamp,
) -> Result<bool, StoreError> {
    Ok(blocked(conn, job)? || embedding_behind(conn, semantic, now)?)
}

fn waiting_outcome(
    conn: &Connection,
    row: &mut JobRow,
    progress: &Progress,
    step: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    apply_outcome(
        conn,
        row,
        progress,
        CheckOutcome::Pending {
            step: step.to_string(),
            message: format!(
                "{} findings; waiting for an earlier session to finish",
                progress.findings.len()
            ),
        },
        now,
    )
}

/// Adds a lease-validated report's usage to an extraction job, in the report's
/// transaction: every outcome clears the lease, so a resend cannot add twice.
fn record_report(
    conn: &Connection,
    row: &JobRow,
    progress: &mut Progress,
    usage: Option<TokenUsage>,
) -> Result<(), StoreError> {
    progress.usage.add(usage);
    progress.admitted = true;
    write_progress(conn, row.id, progress)
}

fn write_progress(conn: &Connection, id: i64, progress: &Progress) -> Result<(), StoreError> {
    let text = serde_json::to_string(progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize the job progress: {error}")))?;
    conn.execute(
        "UPDATE jobs SET progress = ?2 WHERE id = ?1",
        params![id, text],
    )?;

    Ok(())
}

pub(crate) fn set_pending<T: serde::Serialize>(
    conn: &Connection,
    row: &JobRow,
    progress: &T,
    step: &str,
    now: Timestamp,
) -> Result<(), StoreError> {
    let text = serde_json::to_string(progress)
        .map_err(|error| StoreError::Data(format!("cannot serialize the job progress: {error}")))?;
    conn.execute(
        "UPDATE jobs SET state = 'pending', step = ?2, progress = ?3, lease = NULL,
         lease_expires_at = NULL, updated_at = ?4 WHERE id = ?1",
        params![row.id, step, text, now.to_string()],
    )?;

    Ok(())
}

pub(crate) fn set_failed(
    conn: &Connection,
    row: &mut JobRow,
    error: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let failures = row.failures + 1;
    let retry_at = if row.job_type == "consolidation" {
        // A run resumes its own progress. A transport failure (a dropped
        // connection, a timeout, a 5xx) is a hiccup, not a bad run: retry it
        // after a short pause, with room for many more than an ordinary failure;
        // anything else waits for the next schedule slot (D18).
        if transient_failure(error) && failures <= TRANSPORT_RETRY_LIMIT {
            Some(now + SignedDuration::from_secs(TRANSPORT_RETRY_SECS))
        } else {
            None
        }
    } else if failures <= AUTO_RETRY_LIMIT {
        Some(now + SignedDuration::from_secs(backoff_seconds(failures)))
    } else {
        None
    };
    let error = cut_error(error);
    conn.execute(
        "UPDATE job_failure_events SET count = count + 1 WHERE id = 1",
        [],
    )?;
    conn.execute(
        "UPDATE jobs SET state = 'failed', failures = ?2, last_error = ?3, retry_at = ?4,
         lease = NULL, lease_expires_at = NULL, updated_at = ?5,
         progress = CASE WHEN job_type = 'extraction'
                         THEN json_remove(progress, '$.admitted') ELSE progress END
         WHERE id = ?1",
        params![
            row.id,
            failures,
            error,
            retry_at.map(|value| value.to_string()),
            now.to_string()
        ],
    )?;
    row.failures = failures;
    row.last_error = Some(error.clone());
    row.retry_at = retry_at.map(|value| value.to_string());
    row.updated_at = now.to_string();

    Ok(StepOutcome {
        job: row.id,
        state: JobState::Failed,
        step: row.step.clone(),
        message: format!("failed: {error}"),
    })
}

fn set_done(
    conn: &Connection,
    row: &mut JobRow,
    stats: &Value,
    message: &str,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let stats = serde_json::to_string(stats)
        .map_err(|error| StoreError::Data(format!("cannot serialize job stats: {error}")))?;
    row.failures = 0;
    conn.execute(
        "UPDATE jobs SET state = 'done', progress = '{}', stats = ?2, failures = 0,
         lease = NULL, lease_expires_at = NULL, finished_at = ?3, updated_at = ?3
         WHERE id = ?1",
        params![row.id, stats, now.to_string()],
    )?;
    row.updated_at = now.to_string();
    row.finished_at = Some(now.to_string());

    Ok(StepOutcome {
        job: row.id,
        state: JobState::Done,
        step: row.step.clone(),
        message: message.to_string(),
    })
}

fn apply_outcome(
    conn: &Connection,
    row: &mut JobRow,
    progress: &Progress,
    outcome: CheckOutcome,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    match outcome {
        CheckOutcome::Failed { error } => {
            // Keep this step's work (decisions, a cleared batch, counters), so
            // a retry resumes from it (C7 failure path).
            write_progress(conn, row.id, progress)?;
            set_failed(conn, row, &error, now)
        }
        CheckOutcome::Pending { step, message } => {
            set_pending(conn, row, progress, &step, now)?;
            row.state = JobState::Pending;
            row.step = step.clone();
            row.updated_at = now.to_string();

            Ok(StepOutcome {
                job: row.id,
                state: JobState::Pending,
                step,
                message,
            })
        }
        CheckOutcome::Done { message, stats } => set_done(conn, row, &stats, &message, now),
    }
}

pub(crate) fn decide(
    conn: &Connection,
    semantic: Option<&Semantic>,
    progress: &mut Progress,
) -> Result<(), StoreError> {
    progress.align_snapshots();
    let undecided = undecided_of(progress);
    if undecided.is_empty() {
        return Ok(());
    }
    fill_job_findings(conn, semantic, &progress.findings)?;
    for index in undecided {
        let records = finding_candidates(conn, semantic, &progress.findings[index])?;
        let set = candidate_set(&records);
        let earlier = job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        let exact_store = records
            .iter()
            .find(|record| {
                record
                    .state
                    .content
                    .same_claim(&progress.findings[index].content)
            })
            .map(|record| Decision::Same(Target::Record(record.id.clone())));
        let exact_finding = earlier
            .iter()
            .find(|&&earlier| {
                progress.findings[earlier]
                    .content
                    .same_claim(&progress.findings[index].content)
            })
            .map(|&earlier| Decision::Same(Target::Finding(earlier)));
        let both_empty = set.is_empty() && earlier.is_empty();
        let decision = exact_store.or(exact_finding).or(if both_empty {
            Some(Decision::New)
        } else {
            None
        });
        if let Some(decision) = decision {
            progress.decided[index] = Some(decision);
            progress.judged_against[index] = Some(set);
            progress.judged_earlier[index] = Some(earlier);
        }
    }

    Ok(())
}

fn rejudge_limit_reached() -> CheckOutcome {
    CheckOutcome::Failed {
        error: "candidate records kept changing during the merge".to_string(),
    }
}

fn judge_pending(findings: usize, undecided: usize) -> CheckOutcome {
    CheckOutcome::Pending {
        step: "judge".to_string(),
        message: format!("{findings} findings; judging {undecided} against existing knowledge"),
    }
}

fn final_check(
    conn: &Connection,
    semantic: Option<&Semantic>,
    row: &JobRow,
    progress: &mut Progress,
    session: &JobSession,
    now: Timestamp,
) -> Result<CheckOutcome, StoreError> {
    progress.align_snapshots();
    // While findings wait to be judged, the candidate scan below would only run
    // again after the next answer; it runs once, when every finding is decided.
    let undecided = undecided_of(progress);
    if !undecided.is_empty() {
        return Ok(if progress.rejudges > MAX_REJUDGES {
            rejudge_limit_reached()
        } else {
            judge_pending(progress.findings.len(), undecided.len())
        });
    }
    fill_job_findings(conn, semantic, &progress.findings)?;

    let mut stale = false;
    for index in 0..progress.findings.len() {
        let judged = progress
            .judged_against
            .get(index)
            .and_then(|judged| judged.as_deref())
            .unwrap_or_default();
        let dragged = progress
            .judged_earlier
            .get(index)
            .and_then(|dragged| dragged.as_deref())
            .unwrap_or_default();
        let set_now = candidate_set(&finding_candidates(
            conn,
            semantic,
            &progress.findings[index],
        )?);
        let earlier_now =
            job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        if !same_members(judged, &set_now) || !same_members(dragged, &earlier_now) {
            progress.decided[index] = None;
            progress.judged_against[index] = None;
            progress.judged_earlier[index] = None;
            stale = true;
        }
    }
    if stale {
        progress.rejudges += 1;
    }
    if progress.rejudges > MAX_REJUDGES {
        return Ok(rejudge_limit_reached());
    }

    let undecided = undecided_of(progress);
    if !undecided.is_empty() {
        return Ok(judge_pending(progress.findings.len(), undecided.len()));
    }

    let decisions: Vec<Decision> = progress
        .decided
        .iter()
        .map(|decision| decision.clone().unwrap_or(Decision::New))
        .collect();
    let mut loaded: BTreeMap<String, StoredRecord> = BTreeMap::new();
    for decision in &decisions {
        let id = match decision {
            Decision::Same(Target::Record(id)) | Decision::Changed(Target::Record(id)) => id,
            _ => continue,
        };
        if let Some(record) = load_record(conn, id, None)? {
            loaded.insert(id.clone(), record);
        }
    }
    let plan = merge::plan(
        &progress.findings,
        &decisions,
        &loaded,
        (session.harness.as_str(), &session.native_id),
        now,
    );
    if !plan.redo.is_empty() {
        progress.redos += 1;
        for (index, retarget) in &plan.redo {
            if let Some(decision) = progress.decided.get_mut(*index) {
                *decision = None;
            }
            if let Some(judged) = progress.judged_against.get_mut(*index) {
                *judged = None;
            }
            if let Some(judged) = progress.judged_earlier.get_mut(*index) {
                *judged = None;
            }
            progress.retarget.insert(*index, retarget.clone());
        }
        return Ok(CheckOutcome::Pending {
            step: "judge".to_string(),
            message: format!(
                "{} findings to judge again against this session's changes",
                plan.redo.len()
            ),
        });
    }

    let stats = apply(conn, row, progress, session, &plan, now)?;
    let findings = progress.findings.len();
    let message = format!(
        "done: {findings} findings ({} new, {} evidence, {} superseded, {} conflict), {} rejected, {} invalid",
        plan.stats.new,
        plan.stats.evidence,
        plan.stats.superseded,
        plan.stats.conflict,
        progress.rejected,
        progress.invalid
    );
    let mut stats = stats;
    stats["parts"] = json!(progress.parts);
    stats["findings"] = json!(findings);
    stats["rejected"] = json!(progress.rejected);
    stats["invalid"] = json!(progress.invalid);
    stats["judge_fallbacks"] = json!(progress.judge_fallbacks.len());
    stats["input_tokens"] = json!(progress.usage.input_tokens);
    stats["cached_input_tokens"] = json!(progress.usage.cached_input_tokens);
    stats["output_tokens"] = json!(progress.usage.output_tokens);

    Ok(CheckOutcome::Done { message, stats })
}

fn apply(
    conn: &Connection,
    row: &JobRow,
    progress: &Progress,
    session: &JobSession,
    plan: &MergePlan,
    now: Timestamp,
) -> Result<Value, StoreError> {
    let change = Change {
        action: Action::Extract,
        device: None,
        restored_from: None,
    };

    let mut created_ids: Vec<String> = Vec::new();
    for (index, state) in plan.creates.iter().enumerate() {
        let mut state = state.clone();
        for (from, link_type, to) in &plan.links {
            if *from == RecordRef::Created(index)
                && let RecordRef::Existing(id) = to
            {
                state.links.push(Link {
                    link_type: link_type.clone(),
                    target: id.clone(),
                });
            }
        }
        let id = create_record_tx(conn, state, &change, now)?;
        created_ids.push(id);
    }
    let resolve = |reference: &RecordRef| -> Option<String> {
        match reference {
            RecordRef::Existing(id) => Some(id.clone()),
            RecordRef::Created(index) => created_ids.get(*index).cloned(),
        }
    };

    let mut updates: BTreeMap<String, (i64, crate::model::RecordState)> = plan.updates.clone();
    for (from, link_type, to) in &plan.links {
        let RecordRef::Existing(id) = from else {
            continue;
        };
        let Some(target) = resolve(to) else {
            continue;
        };
        let entry = match updates.get_mut(id) {
            Some(entry) => entry,
            None => {
                let Some(loaded) = load_record(conn, id, None)? else {
                    continue;
                };
                updates.insert(id.clone(), (loaded.version, loaded.state));
                updates.get_mut(id).expect("just inserted")
            }
        };
        let link = Link {
            link_type: link_type.clone(),
            target,
        };
        // A later job can restate a link the record already has; the links
        // table's primary key refuses a duplicate row.
        if !entry.1.links.contains(&link) {
            entry.1.links.push(link);
        }
    }
    for (id, (base_version, state)) in &updates {
        write_version_tx(conn, id, *base_version, state.clone(), &change, now)?;
    }

    for (index, state) in plan.creates.iter().enumerate() {
        let has_created_link = plan.links.iter().any(|(from, _, to)| {
            *from == RecordRef::Created(index) && matches!(to, RecordRef::Created(_))
        });
        if !has_created_link {
            continue;
        }
        let mut state = state.clone();
        for (from, link_type, to) in &plan.links {
            if *from != RecordRef::Created(index) {
                continue;
            }
            let Some(target) = resolve(to) else {
                continue;
            };
            state.links.push(Link {
                link_type: link_type.clone(),
                target,
            });
        }
        write_version_tx(conn, &created_ids[index], 1, state, &change, now)?;
    }

    let mut record_ids: Vec<String> = stored_summary(conn, session.seq)?
        .map(|summary| summary.record_ids)
        .unwrap_or_default();
    for (index, reference) in plan.finding_records.iter().enumerate() {
        if reference.is_none() {
            continue;
        }
        let target = plan.finding_records[index].as_ref().and_then(resolve);
        if let Some(id) = target
            && !record_ids.contains(&id)
        {
            record_ids.push(id);
        }
    }
    let record_ids_text = serde_json::to_string(&record_ids)
        .map_err(|error| StoreError::Data(format!("cannot serialize record ids: {error}")))?;
    let summary = progress.summary.clone().unwrap_or_default();
    let to_turn = row.to_turn.unwrap_or(0);
    conn.execute(
        "INSERT INTO session_summaries (session_seq, summary, through_turn, record_ids, job_id, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (session_seq) DO UPDATE SET
             summary = excluded.summary,
             through_turn = excluded.through_turn,
             record_ids = excluded.record_ids,
             job_id = excluded.job_id,
             updated_at = excluded.updated_at",
        params![
            session.seq,
            summary,
            to_turn,
            record_ids_text,
            row.id,
            now.to_string()
        ],
    )?;
    let from_turn = row.from_turn.unwrap_or(0);
    let moved = conn.execute(
        "UPDATE sessions SET extracted_turns = ?2 WHERE seq = ?1 AND extracted_turns = ?3",
        params![session.seq, to_turn, from_turn],
    )?;
    if moved == 0 {
        return Err(StoreError::Data(format!(
            "session {} moved during extraction",
            session.native_id
        )));
    }

    Ok(json!({
        "new": plan.stats.new,
        "evidence": plan.stats.evidence,
        "superseded": plan.stats.superseded,
        "conflict": plan.stats.conflict,
        "redos": progress.redos,
        "rejudges": progress.rejudges,
    }))
}

#[allow(clippy::too_many_arguments)]
fn claim_attempt(
    conn: &Connection,
    semantic: Option<&Semantic>,
    worker: &str,
    offers: &[ProviderOffer],
    repos: &[String],
    settings: &JobSettings,
    now: Timestamp,
) -> Result<ClaimAttempt, StoreError> {
    // Corrections are interactive and few; taking one first keeps a large
    // extraction backlog from delaying the owner for hours (D13).
    let mut corrections_statement = conn.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM jobs WHERE state = 'pending' AND job_type = 'correction'
         ORDER BY id LIMIT 200"
    ))?;
    let corrections: Vec<JobRow> = corrections_statement
        .query_map([], job_row)?
        .collect::<Result<_, _>>()?;
    drop(corrections_statement);
    for row in corrections {
        let Some((provider, max_input_chars)) = provider_for(&row.job_type, settings, offers)
        else {
            continue;
        };
        let claimed = crate::store::corrections::claim_correction(
            conn,
            row.id,
            &provider,
            max_input_chars,
            worker,
            settings.step_timeout_secs,
            now,
        )?;
        return Ok(match claimed {
            Some(step) => ClaimAttempt::Claimed(Box::new(step)),
            None => ClaimAttempt::Again,
        });
    }

    if let Some(attempt) =
        crate::store::repo_checks::claim_repo_check(conn, worker, offers, repos, settings, now)?
    {
        return Ok(attempt);
    }
    if let Some(attempt) = crate::store::consolidation::claim_consolidation(
        conn, semantic, worker, offers, settings, now,
    )? {
        return Ok(attempt);
    }

    // Only runnable rows enter the window, so blocked jobs never hide work
    // (D13): admitted rows at `extract` or the earliest in-progress job, and,
    // while there is room, new rows at `extract` or before that job. Skipped
    // sub-agent jobs never enter it (R4).
    let earliest = earliest_in_progress(conn)?;
    let room = in_progress_count(conn)? < 2 * settings.workers as i64;
    let skipped = skipped_subagent(settings);
    let mut statement = conn.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM jobs WHERE state = 'pending' AND job_type = 'extraction'
         AND NOT ({skipped})
         AND CASE WHEN json_extract(progress, '$.admitted') = 1
                  THEN (step = 'extract' OR id = ?1)
                  ELSE (?2 AND (step = 'extract' OR ?1 IS NULL OR order_at < ?3
                                OR (order_at = ?3 AND id < ?1))) END
         ORDER BY order_at, id LIMIT 200"
    ))?;
    let rows: Vec<JobRow> = statement
        .query_map(
            params![
                earliest.as_ref().map(|(id, _)| *id),
                room,
                earliest.as_ref().map(|(_, order_at)| order_at.clone())
            ],
            job_row,
        )?
        .collect::<Result<_, _>>()?;
    drop(statement);

    for mut row in rows {
        let Some((provider, max_input_chars)) = provider_for(
            route_key(&row.job_type, &row.step, settings),
            settings,
            offers,
        ) else {
            continue;
        };
        let Some(session_seq) = row.session_seq else {
            continue;
        };
        let Some(session) = load_session(conn, session_seq)? else {
            continue;
        };
        let mut progress = progress_of(&row)?;
        let to_turn = row
            .to_turn
            .ok_or_else(|| job_error(format!("job {} has no to_turn", row.id)))?;
        // A step that decides reads the vector index and the earlier session's
        // records, so it waits for both to be settled.
        if row.step != "extract" && must_wait(conn, semantic, row.id, now)? {
            continue;
        }
        progress.admitted = true;

        if row.step == "finalize" {
            decide(conn, semantic, &mut progress).map_err(|error| error.in_job(row.id))?;
            let outcome = final_check(conn, semantic, &row, &mut progress, &session, now)
                .map_err(|error| error.in_job(row.id))?;
            apply_outcome(conn, &mut row, &progress, outcome, now)?;

            return Ok(ClaimAttempt::Again);
        }

        let (step, system, prompt) = if row.step == "extract" {
            let offered = session.offered();
            let mut prompt_session = PromptSession {
                harness: session.harness,
                repo: session.repo.clone(),
                repos: offered.clone(),
                started_at: session.started_at,
                tool_results: settings.tool_results,
            };
            let previous = match progress.summary.clone() {
                Some(summary) => Some(summary),
                None => stored_summary(conn, session.seq)?.map(|summary| summary.summary),
            };
            let titles = claim_titles(conn, session.seq, &progress)?;
            let budget_session = PromptSession {
                repos: offered.as_ref().map(|_| Vec::new()),
                ..prompt_session.clone()
            };
            let context = extract_context(
                &budget_session,
                previous.as_deref(),
                &titles,
                max_input_chars,
            );
            let mut turns = load_claim_turns(
                conn,
                session.seq,
                progress.next_turn,
                to_turn,
                progress.next_char,
                context.budget,
                settings.tool_results,
            )?;
            if let Some(shrink) = &progress.shrink
                && progress.next_turn < shrink.until_turn
            {
                turns.truncate(shrink.max_turns.max(1) as usize);
            }
            if turns.is_empty() {
                progress.next_turn = to_turn;
                write_progress(conn, row.id, &progress)?;
                if must_wait(conn, semantic, row.id, now)? {
                    waiting_outcome(conn, &mut row, &progress, "finalize", now)?;

                    return Ok(ClaimAttempt::Again);
                }
                decide(conn, semantic, &mut progress).map_err(|error| error.in_job(row.id))?;
                let outcome = final_check(conn, semantic, &row, &mut progress, &session, now)
                    .map_err(|error| error.in_job(row.id))?;
                apply_outcome(conn, &mut row, &progress, outcome, now)?;

                return Ok(ClaimAttempt::Again);
            }

            // A left-out result in progress goes as one whole marker turn, so
            // the report moves past it. The stored cursor stays: a lease that
            // expires and is claimed again in another mode resumes the piece.
            let next_char = if turns[0].shown.is_some() {
                0
            } else {
                progress.next_char
            };
            let prefix = match &offered {
                Some(full) => {
                    let k = offered_prefix(
                        &prompt_session,
                        previous.as_deref(),
                        &titles,
                        &turns,
                        next_char,
                        max_input_chars,
                    );
                    let prefix = full[..k].to_vec();
                    prompt_session.repos = Some(prefix.clone());

                    Some(prefix)
                }
                None => None,
            };
            let context = extract_context(
                &prompt_session,
                previous.as_deref(),
                &titles,
                max_input_chars,
            );
            let span = plan_part(&turns, next_char, context.budget);
            let covered = covered_turns(&turns, &span);
            let prompt = extract_prompt(
                &prompt_session,
                previous.as_deref(),
                &context.already_extracted,
                &covered,
                Some(&span),
            );
            progress.part = Some(span);
            progress.offered = prefix;
            (
                "extract".to_string(),
                extract_system(&prompt_session),
                prompt,
            )
        } else {
            let undecided = undecided_of(&progress);
            if undecided.is_empty() {
                decide(conn, semantic, &mut progress).map_err(|error| error.in_job(row.id))?;
                let outcome = final_check(conn, semantic, &row, &mut progress, &session, now)
                    .map_err(|error| error.in_job(row.id))?;
                apply_outcome(conn, &mut row, &progress, outcome, now)?;

                return Ok(ClaimAttempt::Again);
            }

            fill_job_findings(conn, semantic, &progress.findings)
                .map_err(|error| error.in_job(row.id))?;
            let budget = judge_budget(max_input_chars);
            // Items are built one at a time and only until the batch is full:
            // a claim asks for the candidates of the findings it lists.
            let mut items = JudgeItems::new(conn, semantic, &progress, &undecided);
            let mut built: Vec<BuiltItem> = Vec::new();
            let mut used = 0usize;
            while built.len() < MAX_LISTED {
                let Some(item) = items
                    .next()
                    .transpose()
                    .map_err(|error| error.in_job(row.id))?
                else {
                    break;
                };
                let cost = judge_item_cost(&judge_item(&progress.findings, &item));
                if cost > budget {
                    let title = &progress.findings[item.finding].content.title;
                    let error = format!(
                        "judge input for finding \"{title}\" needs {cost} chars; provider {provider} allows {budget}; raise its max_input_chars or route extraction to a provider with a larger context"
                    );
                    let outcome = CheckOutcome::Failed { error };
                    apply_outcome(conn, &mut row, &progress, outcome, now)?;

                    return Ok(ClaimAttempt::Again);
                }
                if !built.is_empty() && used + cost > budget {
                    break;
                }
                used += cost;
                built.push(item);
            }
            let prompt = judge_prompt(
                &built
                    .iter()
                    .map(|item| judge_item(&progress.findings, item))
                    .collect::<Vec<_>>(),
            );
            progress.batch = built
                .into_iter()
                .map(|item| Listed {
                    finding: item.finding,
                    set: item.set,
                    earlier: item.earlier,
                    handles: item.handles,
                })
                .collect();
            progress.part = None;
            ("judge".to_string(), JUDGE_SYSTEM.to_string(), prompt)
        };

        let lease = ids::new_lease();
        let expires = now + SignedDuration::from_secs(2 * settings.step_timeout_secs as i64);
        let progress_text = serde_json::to_string(&progress).map_err(|error| {
            StoreError::Data(format!("cannot serialize the job progress: {error}"))
        })?;
        conn.execute(
            "UPDATE jobs SET state = 'running', step = ?2, progress = ?3, lease = ?4,
             lease_expires_at = ?5, attempts = attempts + 1, worker = ?6, provider = ?7,
             updated_at = ?8 WHERE id = ?1",
            params![
                row.id,
                step,
                progress_text,
                lease,
                expires.to_string(),
                worker,
                provider,
                now.to_string()
            ],
        )?;

        return Ok(ClaimAttempt::Claimed(Box::new(ClaimedStep {
            job: row.id,
            lease,
            job_type: row.job_type.clone(),
            step,
            provider,
            timeout_secs: settings.step_timeout_secs,
            system,
            prompt,
        })));
    }

    Ok(ClaimAttempt::None)
}

fn job_view(
    conn: &Connection,
    row: &JobRow,
    settings: &JobSettings,
) -> Result<JobView, StoreError> {
    let session = match row.session_seq {
        Some(seq) => load_session(conn, seq)?,
        None => None,
    };

    Ok(JobView {
        id: row.id,
        job_type: row.job_type.clone(),
        state: row.state,
        step: row.step.clone(),
        harness: session.as_ref().map(|session| session.harness),
        session: session.as_ref().map(|session| session.native_id.clone()),
        record: row.record_id.clone(),
        from_turn: row.from_turn,
        to_turn: row.to_turn,
        attempts: row.attempts,
        failures: row.failures,
        last_error: row.last_error.clone(),
        retry_at: optional_time(row.retry_at.clone(), "retry_at")?,
        worker: row.worker.clone(),
        provider: row.provider.clone(),
        route: settings
            .routes
            .get(route_key(&row.job_type, &row.step, settings))
            .cloned(),
        created_at: parse_time(&row.created_at, "created_at")?,
        updated_at: parse_time(&row.updated_at, "updated_at")?,
        finished_at: optional_time(row.finished_at.clone(), "finished_at")?,
    })
}

impl Store {
    pub fn job_tick(
        &mut self,
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<TickReport, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let now_text = now.to_string();

        let released = transaction.execute(
            "UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL,
             worker = NULL, updated_at = ?2,
             progress = CASE WHEN job_type = 'extraction'
                             THEN json_set(progress, '$.admitted', json('true')) ELSE progress END
             WHERE state = 'running' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1",
            params![now_text, now_text],
        )? as i64;

        // Every job type retries after its backoff; only extraction progress
        // carries `rejudges`. A correction conflict has no `retry_at`, so it waits
        // for a manual retry.
        let requeued = transaction.execute(
            "UPDATE jobs SET state = 'pending', retry_at = NULL,
             progress = CASE WHEN job_type = 'extraction'
                             THEN json_set(progress, '$.rejudges', 0)
                             ELSE progress END,
             updated_at = ?2
             WHERE state = 'failed' AND retry_at IS NOT NULL AND retry_at <= ?1",
            params![now_text, now_text],
        )? as i64;

        let settle = now - SignedDuration::from_secs(settings.settle_minutes.max(0) * 60);
        let enqueued = transaction.execute(
            "INSERT INTO jobs (job_type, state, session_seq, from_turn, to_turn, order_at,
                               step, progress, attempts, failures, created_at, updated_at)
             SELECT 'extraction', 'pending', s.seq, s.extracted_turns, s.turn_count,
                    COALESCE((SELECT MIN(t.at) FROM session_turns t
                              WHERE t.session_seq = s.seq AND t.seq >= s.extracted_turns),
                             s.started_at),
                    'extract', '{\"next_turn\":' || s.extracted_turns || '}', 0, 0, ?1, ?1
             FROM sessions s
             WHERE s.turn_count > s.extracted_turns
               AND s.updated_at <= ?2
               AND NOT EXISTS (SELECT 1 FROM jobs j
                               WHERE j.session_seq = s.seq AND j.job_type = 'extraction'
                                 AND j.state <> 'done')",
            params![now_text, settle.to_string()],
        )? as i64;

        let cutoff = now - SignedDuration::from_secs(RETENTION_DAYS * 24 * 60 * 60);
        let mut purged_turns = 0i64;
        let expired: Vec<(i64, i64, Option<i64>, Option<i64>)> = {
            let mut statement = transaction.prepare(
                "SELECT id, session_seq, from_turn, to_turn FROM jobs
                 WHERE job_type = 'extraction' AND state = 'done'
                   AND turns_purged_at IS NULL AND finished_at IS NOT NULL AND finished_at <= ?1",
            )?;
            let rows = statement.query_map([cutoff.to_string()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        for (id, session_seq, from_turn, to_turn) in expired {
            let (Some(from_turn), Some(to_turn)) = (from_turn, to_turn) else {
                transaction.execute(
                    "UPDATE jobs SET turns_purged_at = ?2 WHERE id = ?1",
                    params![id, now_text],
                )?;
                continue;
            };
            purged_turns += transaction.execute(
                "DELETE FROM session_turns WHERE session_seq = ?1 AND seq >= ?2 AND seq < ?3",
                params![session_seq, from_turn, to_turn],
            )? as i64;
            transaction.execute(
                "UPDATE jobs SET turns_purged_at = ?2 WHERE id = ?1",
                params![id, now_text],
            )?;
        }

        transaction.commit()?;

        Ok(TickReport {
            released,
            requeued,
            enqueued,
            purged_turns,
        })
    }

    pub fn claim_step(
        &mut self,
        worker: &str,
        offers: &[ProviderOffer],
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<Option<ClaimedStep>, StoreError> {
        self.claim_step_with_repos(worker, offers, &[], settings, now)
    }

    pub fn claim_step_with_repos(
        &mut self,
        worker: &str,
        offers: &[ProviderOffer],
        repos: &[String],
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<Option<ClaimedStep>, StoreError> {
        self.job_tick(settings, now)?;
        let semantic = self.semantic.clone();
        self.pauses.prune(
            now,
            SignedDuration::from_secs(2 * settings.step_timeout_secs as i64),
        );
        let offers: Vec<ProviderOffer> = offers
            .iter()
            .filter(|offer| !self.pauses.is_paused(&offer.name, now))
            .cloned()
            .collect();

        loop {
            let transaction = self.conn.unchecked_transaction()?;
            let attempt = claim_attempt(
                &transaction,
                semantic.as_deref(),
                worker,
                &offers,
                repos,
                settings,
                now,
            )?;
            transaction.commit()?;
            match attempt {
                ClaimAttempt::Claimed(step) => {
                    self.pauses.record_claim(&step.lease, now);

                    return Ok(Some(*step));
                }
                ClaimAttempt::Again => {}
                ClaimAttempt::None => return Ok(None),
            }
        }
    }

    pub fn submit_step(
        &mut self,
        job: i64,
        lease: &str,
        output: &str,
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<StepOutcome, StoreError> {
        let result = StepResult {
            lease: lease.to_string(),
            output: output.to_string(),
            usage: None,
            answered: None,
        };

        self.submit_result(job, &result, settings, now)
    }

    pub fn submit_result(
        &mut self,
        job: i64,
        result: &StepResult,
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<StepOutcome, StoreError> {
        let (outcome, provider) = self.apply_result(job, result, settings, now)?;
        self.note_answer(provider.as_deref(), &result.lease, result.answered);

        Ok(outcome)
    }

    /// After a committed report: a completed answer from a step claimed after
    /// a pause's wait clears that pause; the lease's claim time is done.
    fn note_answer(&mut self, provider: Option<&str>, lease: &str, answered: Option<bool>) {
        let claimed_at = self.pauses.claimed_at(lease);
        if answered == Some(true)
            && let Some(provider) = provider
        {
            self.pauses.answered(provider, claimed_at);
        }
        self.pauses.forget(lease);
    }

    /// Applies a result in one transaction; answers the outcome and the
    /// provider the step was claimed with.
    fn apply_result(
        &mut self,
        job: i64,
        result: &StepResult,
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<(StepOutcome, Option<String>), StoreError> {
        let output = result.output.as_str();
        let transaction = self.conn.unchecked_transaction()?;
        let mut row = load_job(&transaction, job)?
            .ok_or_else(|| StoreError::NotFound(format!("no job {job}")))?;
        check_lease(&row, &result.lease)?;
        let provider = row.provider.clone();

        if row.job_type == "correction" {
            if output.len() > MAX_STEP_OUTPUT {
                let outcome = set_failed(
                    &transaction,
                    &mut row,
                    "model output is larger than 1 MiB",
                    now,
                )?;
                transaction.commit()?;

                return Ok((outcome, provider));
            }
            let outcome =
                crate::store::corrections::submit_correction(&transaction, job, output, now)?;
            transaction.commit()?;

            return Ok((outcome, provider));
        }

        if row.job_type == "repo_check" {
            let outcome =
                crate::store::repo_checks::submit_repo_check(&transaction, &mut row, output, now)?;
            transaction.commit()?;

            return Ok((outcome, provider));
        }

        if row.job_type == "consolidation" {
            let outcome = crate::store::consolidation::submit_consolidation(
                &transaction,
                &mut row,
                output,
                settings,
                now,
            )?;
            transaction.commit()?;

            return Ok((outcome, provider));
        }

        let mut progress = progress_of(&row)?;
        record_report(&transaction, &row, &mut progress, result.usage)?;
        let Some(session_seq) = row.session_seq else {
            return Err(job_error(format!("job {job} has no session")));
        };
        let Some(session) = load_session(&transaction, session_seq)? else {
            return Err(job_error(format!("job {job} has no session")));
        };
        let fallbacks_before = progress.judge_fallbacks.clone();
        let semantic = self.semantic.clone();

        if output.len() > MAX_STEP_OUTPUT {
            let outcome = set_failed(
                &transaction,
                &mut row,
                "model output is larger than 1 MiB",
                now,
            )?;
            transaction.commit()?;

            return Ok((outcome, provider));
        }

        let outcome = if row.step == "extract" {
            submit_extract(
                &transaction,
                semantic.as_deref(),
                &mut row,
                &mut progress,
                &session,
                output,
                settings,
                now,
            )
            .map_err(|error| error.in_job(job))?
        } else {
            submit_judge(
                &transaction,
                semantic.as_deref(),
                &mut row,
                &mut progress,
                &session,
                output,
                settings,
                now,
            )
            .map_err(|error| error.in_job(job))?
        };
        transaction.commit()?;
        for line in fallback_lines(job, &fallbacks_before, &progress.judge_fallbacks) {
            eprintln!("{line}");
        }

        Ok((outcome, provider))
    }

    pub fn fail_step(
        &mut self,
        job: i64,
        lease: &str,
        error: &str,
        settings: &JobSettings,
        now: Timestamp,
    ) -> Result<StepOutcome, StoreError> {
        let failure = StepFailure {
            lease: lease.to_string(),
            error: error.to_string(),
            usage: None,
            kind: None,
            answered: None,
        };

        self.fail_report(job, &failure, settings, now)
    }

    /// Records a failed step. Out of credit (HTTP 402 or a CLI usage limit) is not the job's
    /// failure: the job goes back to the queue as it was and the provider
    /// pauses for every claim.
    pub fn fail_report(
        &mut self,
        job: i64,
        failure: &StepFailure,
        _settings: &JobSettings,
        now: Timestamp,
    ) -> Result<StepOutcome, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let mut row = load_job(&transaction, job)?
            .ok_or_else(|| StoreError::NotFound(format!("no job {job}")))?;
        check_lease(&row, &failure.lease)?;
        if row.job_type == "extraction" {
            let mut progress = progress_of(&row)?;
            record_report(&transaction, &row, &mut progress, failure.usage)?;
            if failure.kind == Some(FailureKind::Truncated)
                && let Some(part) = redo_truncated_part(&row, &progress)
            {
                shrink_part(&mut progress, &part);
                set_pending(&transaction, &row, &progress, "extract", now)?;
                transaction.commit()?;
                self.note_answer(row.provider.as_deref(), &failure.lease, failure.answered);

                return Ok(StepOutcome {
                    job: row.id,
                    state: JobState::Pending,
                    step: "extract".to_string(),
                    message: format!(
                        "turns {}-{}: the answer was cut at the output limit; redoing them as smaller parts",
                        part.first, part.end
                    ),
                });
            }
        }
        let out_of_credit = failure.kind == Some(FailureKind::OutOfCredit);
        let failed = if out_of_credit {
            transaction.execute(
                "UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL,
                 updated_at = ?2 WHERE id = ?1",
                params![row.id, now.to_string()],
            )?;
            None
        } else {
            Some(set_failed(&transaction, &mut row, &failure.error, now)?)
        };
        transaction.commit()?;

        if let Some(outcome) = failed {
            self.note_answer(row.provider.as_deref(), &failure.lease, failure.answered);

            return Ok(outcome);
        }
        if let Some(provider) = &row.provider {
            let claimed_at = self.pauses.claimed_at(&failure.lease);
            self.pauses.out_of_credit(provider, claimed_at, now);
        }
        self.pauses.forget(&failure.lease);

        let provider = row.provider.clone().unwrap_or_else(|| "-".to_string());
        let next_try = self
            .pauses
            .next_try(&provider)
            .map(|time| time.to_string())
            .unwrap_or_else(|| "-".to_string());

        Ok(StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: row.step.clone(),
            message: format!(
                "provider {provider} is out of credit or at its usage limit; next try at {next_try}"
            ),
        })
    }

    pub fn retry_job(&mut self, job: i64, now: Timestamp) -> Result<JobView, StoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        let row = load_job(&transaction, job)?
            .ok_or_else(|| StoreError::NotFound(format!("no job {job}")))?;
        if row.state != JobState::Failed {
            return Err(StoreError::Invalid(format!(
                "job {job} is {}, not failed",
                row.state.as_str()
            )));
        }
        // Only extraction progress carries `rejudges`; a correction resumes with
        // a fresh recompute budget, and a consolidation run with a fresh redo
        // budget, as `ck consolidate` gives it.
        let progress_reset = match row.job_type.as_str() {
            "correction" => "json_set(progress, '$.recomputes', 0)",
            "consolidation" => "json_set(progress, '$.redos', 0)",
            _ => "json_set(progress, '$.rejudges', 0)",
        };
        transaction.execute(
            &format!(
                "UPDATE jobs SET state = 'pending', failures = 0, retry_at = NULL,
                 progress = {progress_reset}, updated_at = ?2 WHERE id = ?1"
            ),
            params![job, now.to_string()],
        )?;
        let row = load_job(&transaction, job)?
            .ok_or_else(|| StoreError::NotFound(format!("no job {job}")))?;
        let settings = JobSettings::default();
        let view = job_view(&transaction, &row, &settings)?;
        transaction.commit()?;

        Ok(view)
    }

    pub fn release_worker_leases(
        &mut self,
        worker: &str,
        now: Timestamp,
    ) -> Result<i64, StoreError> {
        let updated = self.conn.execute(
            "UPDATE jobs SET state = 'pending', lease = NULL, lease_expires_at = NULL,
             updated_at = ?2,
             progress = CASE WHEN job_type = 'extraction'
                             THEN json_set(progress, '$.admitted', json('true')) ELSE progress END
             WHERE state = 'running' AND worker = ?1",
            params![worker, now.to_string()],
        )?;

        Ok(updated as i64)
    }

    pub fn jobs_status(
        &self,
        settings: &JobSettings,
        _now: Timestamp,
    ) -> Result<JobsStatus, StoreError> {
        // Skipped sub-agent jobs are counted on their own, never as pending
        // work (R6).
        let skipped = skipped_subagent(settings);
        let mut counts = JobCounts::default();
        {
            let mut statement = self.conn.prepare(&format!(
                "SELECT state, COUNT(*) FROM jobs WHERE NOT ({skipped}) GROUP BY state"
            ))?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (state, count) = row?;
                match state.as_str() {
                    "pending" => counts.pending = count,
                    "running" => counts.running = count,
                    "failed" => counts.failed = count,
                    "done" => counts.done = count,
                    _ => {}
                }
            }
        }

        let waiting_sessions: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sessions s
             WHERE s.turn_count > s.extracted_turns
               AND (?1 OR s.parent_native_id IS NULL)
               AND NOT EXISTS (SELECT 1 FROM jobs j
                               WHERE j.session_seq = s.seq AND j.job_type = 'extraction'
                                 AND j.state <> 'done')",
            [settings.subagents],
            |row| row.get(0),
        )?;

        let findings: (i64, i64, i64) = self.conn.query_row(
            "SELECT COALESCE(SUM(json_extract(stats, '$.findings')), 0),
                    COALESCE(SUM(json_extract(stats, '$.rejected')), 0),
                    COALESCE(SUM(json_extract(stats, '$.invalid')), 0)
             FROM jobs WHERE job_type = 'extraction' AND state = 'done' AND stats IS NOT NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        let failure_events: i64 = self.conn.query_row(
            "SELECT count FROM job_failure_events WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let tokens = self.conn.query_row(
            // TOTAL sums as a float: it never overflows, and the cast back
            // saturates.
            "SELECT TOTAL(CASE WHEN state = 'done'
                               THEN json_extract(stats, '$.input_tokens')
                               ELSE json_extract(progress, '$.usage.input_tokens') END),
                    TOTAL(CASE WHEN state = 'done'
                               THEN json_extract(stats, '$.cached_input_tokens')
                               ELSE json_extract(progress, '$.usage.cached_input_tokens') END),
                    TOTAL(CASE WHEN state = 'done'
                               THEN json_extract(stats, '$.output_tokens')
                               ELSE json_extract(progress, '$.usage.output_tokens') END)
             FROM jobs WHERE job_type = 'extraction'",
            [],
            |row| {
                Ok(TokenUsage {
                    input_tokens: row.get::<_, f64>(0)?.max(0.0) as u64,
                    cached_input_tokens: row.get::<_, f64>(1)?.max(0.0) as u64,
                    output_tokens: row.get::<_, f64>(2)?.max(0.0) as u64,
                })
            },
        )?;
        let waiting_for_earlier: i64 = self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM jobs j
             WHERE j.job_type = 'extraction' AND j.state = 'pending'
               AND j.step IN ('finalize', 'judge') AND NOT ({skipped})
               AND EXISTS (SELECT 1 FROM jobs e
                           WHERE e.id <> j.id AND e.job_type = 'extraction'
                             AND (e.state = 'running'
                                  OR (e.state = 'pending'
                                      AND json_extract(e.progress, '$.admitted') = 1))
                             AND (e.order_at < j.order_at
                                  OR (e.order_at = j.order_at AND e.id < j.id)))"
            ),
            [],
            |row| row.get(0),
        )?;
        let skipped_subagent_jobs: i64 = if settings.subagents {
            0
        } else {
            self.conn.query_row(
                &format!("SELECT COUNT(*) FROM jobs WHERE {SKIPPED_SUBAGENT}"),
                [],
                |row| row.get(0),
            )?
        };
        let mut status = JobsStatus {
            counts,
            waiting_sessions,
            findings: FindingCounts {
                accepted: findings.0,
                rejected: findings.1,
                invalid: findings.2,
            },
            failure_events,
            tokens,
            paused_providers: self.pauses.views(),
            waiting_for_earlier,
            skipped_subagent_jobs,
            pending: Vec::new(),
            running: Vec::new(),
            failed: Vec::new(),
        };
        for (list, sql, limit) in [
            (
                &mut status.pending,
                "SELECT {columns} FROM jobs WHERE state = 'pending' AND NOT ({skipped})
                 ORDER BY order_at, id LIMIT 20",
                20,
            ),
            (
                &mut status.running,
                "SELECT {columns} FROM jobs WHERE state = 'running' ORDER BY order_at, id",
                0,
            ),
            (
                &mut status.failed,
                "SELECT {columns} FROM jobs WHERE state = 'failed' ORDER BY updated_at DESC, id DESC LIMIT 20",
                20,
            ),
        ] {
            let _ = limit;
            let sql = sql
                .replace("{columns}", JOB_COLUMNS)
                .replace("{skipped}", skipped);
            let mut statement = self.conn.prepare(&sql)?;
            let rows: Vec<JobRow> = statement
                .query_map([], job_row)?
                .collect::<Result<_, _>>()?;
            for row in rows {
                list.push(job_view(&self.conn, &row, settings)?);
            }
        }

        Ok(status)
    }

    pub fn job(&self, id: i64) -> Result<Option<JobView>, StoreError> {
        let Some(row) = load_job(&self.conn, id)? else {
            return Ok(None);
        };

        Ok(Some(job_view(&self.conn, &row, &JobSettings::default())?))
    }

    pub fn session_summary(
        &self,
        harness: Harness,
        native_id: &str,
    ) -> Result<Option<StoredSummary>, StoreError> {
        let seq: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sessions WHERE harness = ?1 AND native_id = ?2",
                params![harness.as_str(), native_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(seq) = seq else {
            return Ok(None);
        };

        stored_summary(&self.conn, seq)
    }
}

fn parse_step(
    output: &str,
    turns: &[PartTurn],
    session: &JobSession,
    progress: &Progress,
) -> Result<crate::extract::output::PartResult, String> {
    let offered = progress.offered.clone().unwrap_or_default();
    let default_scope = default_scope(session.repo.as_deref(), &offered);

    parse_extract_offered(output, turns, &default_scope, &offered)
}

#[allow(clippy::too_many_arguments)]
fn submit_extract(
    conn: &Connection,
    semantic: Option<&Semantic>,
    row: &mut JobRow,
    progress: &mut Progress,
    session: &JobSession,
    output: &str,
    _settings: &JobSettings,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let Some(part) = progress.part.clone() else {
        let outcome = set_failed(conn, row, "no part is planned for this job", now)?;

        return Ok(outcome);
    };
    let turns = part_turns(conn, session.seq, &part)?;
    let parsed = match parse_step(output, &turns, session, progress) {
        Ok(parsed) => parsed,
        Err(error) => {
            return set_failed(conn, row, &format!("invalid model output: {error}"), now);
        }
    };

    if parsed.overflow && part.chars.is_none() && part.end - part.first > 1 {
        shrink_part(progress, &part);
        set_pending(conn, row, progress, "extract", now)?;
        row.state = JobState::Pending;
        row.updated_at = now.to_string();

        return Ok(StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "extract".to_string(),
            message: format!(
                "turns {}-{}: more findings than one answer keeps; redoing them as smaller parts",
                part.first, part.end
            ),
        });
    }

    let offset = progress.findings.len();
    let added = parsed.findings.len();
    for mut finding in parsed.findings {
        for link in &mut finding.links {
            link.1 += offset;
        }
        progress.findings.push(finding);
    }
    for _ in 0..added {
        progress.decided.push(None);
        progress.judged_against.push(None);
        progress.judged_earlier.push(None);
        progress.judge_invalid.push(0);
    }
    progress.summary = Some(parsed.summary);
    progress.rejected += parsed.rejected;
    progress.invalid += parsed.invalid;
    progress.parts += 1;
    row.failures = 0;
    conn.execute("UPDATE jobs SET failures = 0 WHERE id = ?1", [row.id])?;

    let mut advanced = false;
    if let Some((_, end)) = part.chars
        && turns.len() == 1
    {
        let length = turns[0].text.chars().count();
        if end < length {
            progress.next_char = end;
            advanced = true;
        }
    }
    if !advanced {
        progress.next_turn = part.end;
        progress.next_char = 0;
    }
    if progress
        .shrink
        .as_ref()
        .is_some_and(|shrink| progress.next_turn >= shrink.until_turn)
    {
        progress.shrink = None;
    }

    let to_turn = row.to_turn.unwrap_or(0);
    if progress.next_turn < to_turn {
        set_pending(conn, row, progress, "extract", now)?;
        row.state = JobState::Pending;
        row.step = "extract".to_string();
        row.updated_at = now.to_string();

        return Ok(StepOutcome {
            job: row.id,
            state: JobState::Pending,
            step: "extract".to_string(),
            message: format!(
                "part {} (turns {}-{}): {added} findings, {} rejected",
                progress.parts, part.first, part.end, parsed.rejected
            ),
        });
    }

    // The extracted state is stored before finalizing, whichever way it goes.
    write_progress(conn, row.id, progress)?;
    if must_wait(conn, semantic, row.id, now)? {
        return waiting_outcome(conn, row, progress, "finalize", now);
    }
    decide(conn, semantic, progress)?;
    let outcome = final_check(conn, semantic, row, progress, session, now)?;
    apply_outcome(conn, row, progress, outcome, now)
}

#[allow(clippy::too_many_arguments)]
fn submit_judge(
    conn: &Connection,
    semantic: Option<&Semantic>,
    row: &mut JobRow,
    progress: &mut Progress,
    session: &JobSession,
    output: &str,
    _settings: &JobSettings,
    now: Timestamp,
) -> Result<StepOutcome, StoreError> {
    let batch = progress.batch.clone();
    let decisions = match parse_judge(output, &batch) {
        Ok(decisions) => decisions,
        Err(error) => {
            return set_failed(conn, row, &error, now);
        }
    };
    let decisions: BTreeMap<usize, Decision> = decisions.into_iter().collect();

    fill_job_findings(conn, semantic, &progress.findings)?;
    progress.align_snapshots();
    let mut stale = false;
    for listed in &batch {
        let index = listed.finding;
        if index >= progress.findings.len() {
            continue;
        }
        let decision = decisions.get(&index).cloned();
        if decision.is_none()
            && let Some(slot) = progress.judge_invalid.get_mut(index)
        {
            *slot += 1;
        }
        // Candidates are needed only for the findings of this batch.
        let set = candidate_set(&finding_candidates(
            conn,
            semantic,
            &progress.findings[index],
        )?);
        let earlier_now =
            job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        if !same_members(&set, &listed.set) || !same_members(&earlier_now, &listed.earlier) {
            stale = true;
            continue;
        }
        let decision = match decision {
            Some(decision) => decision,
            None if progress.judge_invalid.get(index).copied().unwrap_or(0)
                >= JUDGE_INVALID_LIMIT =>
            {
                progress.judge_fallbacks.insert(index);

                Decision::New
            }
            None => continue,
        };
        if let Some(slot) = progress.decided.get_mut(index) {
            *slot = Some(decision);
        }
        if let Some(judged) = progress.judged_against.get_mut(index) {
            *judged = Some(set);
        }
        if let Some(judged) = progress.judged_earlier.get_mut(index) {
            *judged = Some(listed.earlier.clone());
        }
        progress.retarget.remove(&index);
    }
    if stale {
        progress.rejudges += 1;
    }
    progress.batch = Vec::new();
    if must_wait(conn, semantic, row.id, now)? {
        return waiting_outcome(conn, row, progress, "judge", now);
    }

    let outcome = final_check(conn, semantic, row, progress, session, now)?;
    apply_outcome(conn, row, progress, outcome, now)
}

/// Redo a whole-turn part as parts of at most half its turns, until the
/// cursor passes its end; repeated overflows halve again.
fn shrink_part(progress: &mut Progress, part: &PartSpan) {
    let until_turn = match &progress.shrink {
        Some(shrink) => shrink.until_turn.max(part.end),
        None => part.end,
    };
    progress.shrink = Some(Shrink {
        until_turn,
        max_turns: ((part.end - part.first) / 2).max(1),
    });
}

/// A truncated answer for an extract part of several whole turns.
fn redo_truncated_part(row: &JobRow, progress: &Progress) -> Option<PartSpan> {
    if row.job_type != "extraction" || row.step != "extract" {
        return None;
    }

    progress
        .part
        .clone()
        .filter(|part| part.chars.is_none() && part.end - part.first > 1)
}

/// The server log lines for findings that fell back for the first time in a
/// submitted step (D7).
fn fallback_lines(job: i64, before: &BTreeSet<usize>, after: &BTreeSet<usize>) -> Vec<String> {
    after
        .iter()
        .filter(|index| !before.contains(index))
        .map(|index| {
            format!(
                "ck serve: job {job}: finding {index} had no valid judge decision after repeated answers; kept as a new record"
            )
        })
        .collect()
}

fn passage_text(content: &crate::model::RecordContent) -> String {
    record_text(&content.title, &content.aliases.join("\n"), &content.body)
}

impl Store {
    /// The passage texts of a job's stored findings; an unknown job is empty.
    /// `review_batch` is how many records a consolidation claim will review
    /// (`consolidation_batch`), so only those are prepared.
    pub fn job_passages(
        &self,
        job: i64,
        review_batch: usize,
        now: Timestamp,
    ) -> Result<Vec<String>, StoreError> {
        let Some(row) = load_job(&self.conn, job)? else {
            return Ok(Vec::new());
        };
        // A consolidation run searches with its records and queries.
        if row.job_type == "consolidation" {
            return crate::store::consolidation::run_passages(&self.conn, &row, review_batch, now);
        }
        // Only extraction progress holds findings; a correction embeds nothing.
        if row.job_type != "extraction" {
            return Ok(Vec::new());
        }
        let progress = progress_of(&row)?;

        Ok(progress
            .findings
            .iter()
            .map(|finding| passage_text(&finding.content))
            .collect())
    }

    /// The passage texts a submit of `output` will embed: the stored findings plus
    /// the parsed findings of this extract part. Read-only; any problem is empty.
    pub fn submit_passages(
        &self,
        job: i64,
        lease: &str,
        output: &str,
    ) -> Result<Vec<String>, StoreError> {
        let Some(row) = load_job(&self.conn, job)? else {
            return Ok(Vec::new());
        };
        if row.job_type != "extraction"
            || row.state != JobState::Running
            || row.lease.as_deref() != Some(lease)
        {
            return Ok(Vec::new());
        }
        let progress = progress_of(&row)?;
        let mut texts: Vec<String> = progress
            .findings
            .iter()
            .map(|finding| passage_text(&finding.content))
            .collect();
        if row.step == "extract"
            && let (Some(seq), Some(part)) = (row.session_seq, progress.part.clone())
            && let Ok(Some(session)) = load_session(&self.conn, seq)
            && let Ok(turns) = part_turns(&self.conn, seq, &part)
            && let Ok(parsed) = parse_step(output, &turns, &session, &progress)
        {
            texts.extend(
                parsed
                    .findings
                    .iter()
                    .map(|finding| passage_text(&finding.content)),
            );
        }

        Ok(texts)
    }
}

#[cfg(test)]
mod tests;
