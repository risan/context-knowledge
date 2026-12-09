use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::{
    ClaimedStep, FailureKind, FindingCounts, JobCounts, JobState, JobView, JobsStatus,
    MAX_TOUCHED_REPOS, ProviderOffer, StepFailure, StepOutcome, StepResult, TokenUsage,
};
use crate::config::{JobSettings, ToolResults};
use crate::embedding::{Semantic, record_text};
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

pub(crate) fn backoff_seconds(failures: i64) -> i64 {
    60 * 4i64.pow(u32::try_from(failures.saturating_sub(1)).unwrap_or(0))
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

fn store_sets(records: &[Vec<StoredRecord>]) -> Vec<Vec<(String, i64)>> {
    records
        .iter()
        .map(|records| {
            records
                .iter()
                .map(|record| (record.id.clone(), record.version))
                .collect()
        })
        .collect()
}

fn candidate_records(
    conn: &Connection,
    semantic: Option<&Semantic>,
    findings: &[Finding],
) -> Result<Vec<Vec<StoredRecord>>, StoreError> {
    let mut result = Vec::new();
    for finding in findings {
        result.push(candidates(
            conn,
            semantic,
            &finding.content.scope,
            &CandidateQuery::of(&finding.content),
            CANDIDATE_LIMIT,
        )?);
    }

    Ok(result)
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

fn build_judge_items(
    conn: &Connection,
    semantic: Option<&Semantic>,
    findings: &[Finding],
    progress: &Progress,
    undecided: &[usize],
) -> Result<Vec<BuiltItem>, StoreError> {
    let records = candidate_records(conn, semantic, findings)?;
    let mut items = Vec::new();
    let mut handle_number = 0;
    let mut session_number = 0;
    for &index in undecided {
        let retarget = progress.retarget.get(&index);
        let excluded: HashSet<Target> = retarget
            .map(|retarget| retarget.excluded.iter().cloned().collect())
            .unwrap_or_default();
        let mut candidates = Vec::new();
        let mut handles = Vec::new();

        for record in &records[index] {
            let target = Target::Record(record.id.clone());
            if excluded.contains(&target) {
                continue;
            }
            handle_number += 1;
            let handle = format!("R{handle_number}");
            candidates.push(OwnedCandidate {
                handle: handle.clone(),
                content: record.state.content.clone(),
                status: Some(record.state.status),
            });
            handles.push((handle, target));
        }

        let mut earlier = job_candidates(conn, semantic, findings, index, CANDIDATE_LIMIT)?;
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
            session_number += 1;
            let handle = format!("S{session_number}");
            candidates.push(OwnedCandidate {
                handle: handle.clone(),
                content: findings[earlier_index].content.clone(),
                status: None,
            });
            handles.push((handle, target));
        }

        items.push(BuiltItem {
            finding: index,
            candidates,
            set: records[index]
                .iter()
                .map(|record| (record.id.clone(), record.version))
                .collect(),
            earlier: earlier_before_offers,
            handles,
        });
    }

    Ok(items)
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
        // A run resumes its own progress at the next schedule slot (D18).
        None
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
    fill_job_findings(conn, semantic, &progress.findings)?;
    progress.align_snapshots();
    let records = candidate_records(conn, semantic, &progress.findings)?;
    for index in 0..progress.findings.len() {
        if progress.decided.get(index).cloned().flatten().is_some() {
            continue;
        }
        let set: Vec<(String, i64)> = records[index]
            .iter()
            .map(|record| (record.id.clone(), record.version))
            .collect();
        let earlier = job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        let exact_store = records[index]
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

fn final_check(
    conn: &Connection,
    semantic: Option<&Semantic>,
    row: &JobRow,
    progress: &mut Progress,
    session: &JobSession,
    now: Timestamp,
) -> Result<CheckOutcome, StoreError> {
    progress.align_snapshots();
    fill_job_findings(conn, semantic, &progress.findings)?;
    let records = candidate_records(conn, semantic, &progress.findings)?;
    let sets = store_sets(&records);

    let mut stale = false;
    for index in 0..progress.findings.len() {
        let decided = progress.decided.get(index).cloned().flatten().is_some();
        if !decided {
            continue;
        }
        let judged = progress
            .judged_against
            .get(index)
            .cloned()
            .flatten()
            .unwrap_or_default();
        let dragged = progress
            .judged_earlier
            .get(index)
            .cloned()
            .flatten()
            .unwrap_or_default();
        let earlier_now =
            job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        if judged != sets[index] || dragged != earlier_now {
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
        return Ok(CheckOutcome::Failed {
            error: "candidate records kept changing during the merge".to_string(),
        });
    }

    let undecided: Vec<usize> = (0..progress.findings.len())
        .filter(|index| progress.decided.get(*index).cloned().flatten().is_none())
        .collect();
    if !undecided.is_empty() {
        return Ok(CheckOutcome::Pending {
            step: "judge".to_string(),
            message: format!(
                "{} findings; judging {} against existing knowledge",
                progress.findings.len(),
                undecided.len()
            ),
        });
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
        let Some((provider, max_input_chars)) = provider_for(&row.job_type, settings, offers)
        else {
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
        if row.step != "extract" && blocked(conn, row.id)? {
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
                if blocked(conn, row.id)? {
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
            let undecided: Vec<usize> = (0..progress.findings.len())
                .filter(|index| progress.decided.get(*index).cloned().flatten().is_none())
                .collect();
            if undecided.is_empty() {
                decide(conn, semantic, &mut progress).map_err(|error| error.in_job(row.id))?;
                let outcome = final_check(conn, semantic, &row, &mut progress, &session, now)
                    .map_err(|error| error.in_job(row.id))?;
                apply_outcome(conn, &mut row, &progress, outcome, now)?;

                return Ok(ClaimAttempt::Again);
            }

            fill_job_findings(conn, semantic, &progress.findings)
                .map_err(|error| error.in_job(row.id))?;
            let built =
                build_judge_items(conn, semantic, &progress.findings, &progress, &undecided)
                    .map_err(|error| error.in_job(row.id))?;
            let budget = judge_budget(max_input_chars);
            let items: Vec<JudgeItem<'_>> = built
                .iter()
                .map(|item| JudgeItem {
                    finding: item.finding,
                    content: &progress.findings[item.finding].content,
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
                })
                .collect();

            let mut batch = Vec::new();
            let mut selected = Vec::new();
            let mut used = 0usize;
            for (position, item) in items.iter().enumerate() {
                let cost = judge_item_cost(item);
                if cost > budget {
                    let title = &progress.findings[item.finding].content.title;
                    let error = format!(
                        "judge input for finding \"{title}\" needs {cost} chars; provider {provider} allows {budget}; raise its max_input_chars or route extraction to a provider with a larger context"
                    );
                    let outcome = CheckOutcome::Failed { error };
                    apply_outcome(conn, &mut row, &progress, outcome, now)?;

                    return Ok(ClaimAttempt::Again);
                }
                if !batch.is_empty() && (used + cost > budget || batch.len() >= MAX_LISTED) {
                    break;
                }
                used += cost;
                batch.push(Listed {
                    finding: built[position].finding,
                    set: built[position].set.clone(),
                    earlier: built[position].earlier.clone(),
                    handles: built[position].handles.clone(),
                });
                selected.push(position);
            }
            let prompt = judge_prompt(
                &selected
                    .iter()
                    .map(|position| JudgeItem {
                        finding: items[*position].finding,
                        content: items[*position].content,
                        candidates: items[*position].candidates.clone(),
                    })
                    .collect::<Vec<_>>(),
            );
            progress.batch = batch;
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
        route: settings.routes.get(&row.job_type).cloned(),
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

    /// Records a failed step. Out of credit (HTTP 402) is not the job's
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
                "provider {provider} is out of credit (HTTP 402); next try at {next_try}"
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
    if blocked(conn, row.id)? {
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
    let records = candidate_records(conn, semantic, &progress.findings)?;
    let sets = store_sets(&records);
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
        let earlier_now =
            job_candidates(conn, semantic, &progress.findings, index, CANDIDATE_LIMIT)?;
        if sets[index] != listed.set || earlier_now != listed.earlier {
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
            *judged = Some(sets[index].clone());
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
    if blocked(conn, row.id)? {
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
    pub fn job_passages(&self, job: i64, now: Timestamp) -> Result<Vec<String>, StoreError> {
        let Some(row) = load_job(&self.conn, job)? else {
            return Ok(Vec::new());
        };
        // A consolidation run searches with its records and queries.
        if row.job_type == "consolidation" {
            return crate::store::consolidation::run_passages(&self.conn, &row, now);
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
mod tests {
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
        let second =
            claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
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

        let running =
            claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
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
        let built = build_judge_items(
            &store.conn,
            Some(&semantic),
            &progress.findings,
            &progress,
            &undecided,
        )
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
        assert_eq!(progress.rejudges, 2);
        assert!(
            progress.decided.iter().all(Option::is_none),
            "{:?}",
            progress.decided
        );
        assert_eq!(progress.judge_invalid, vec![0, 1, 2]);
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
                    .map(|item| {
                        decision_json(item["finding"].as_i64().unwrap() as usize, "new", None)
                    })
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

        assert_eq!(store.job_passages(1, at(T3)).unwrap().len(), 1);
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
        assert!(store.job_passages(999, at(T3)).unwrap().is_empty());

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
        let texts = store.job_passages(1, at(T3)).unwrap();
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
        let texts = store.job_passages(1, at(T3)).unwrap();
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
        let texts = store.job_passages(1, at(T3)).unwrap();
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
        while let Some(next) =
            claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), at(T4))
        {
            if next.step != "judge" {
                break;
            }
            let prompt: Value = serde_json::from_str(&next.prompt).unwrap();
            let decisions: Vec<Value> = prompt["findings"]
                .as_array()
                .unwrap()
                .iter()
                .map(|finding| {
                    json!({"finding": finding["finding"], "relation": "new", "record": null})
                })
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
        let outcome =
            final_check(&store.conn, None, &row, &mut progress, &session, at(T3)).unwrap();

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

        let built =
            build_judge_items(&store.conn, None, &progress.findings, &progress, &[1, 2]).unwrap();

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
            let Some(next) = claim_at(&mut store, &settings, &offers(&[("fake", 200_000)]), now)
            else {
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
                .map(|finding| {
                    json!({"finding": finding["finding"], "relation": "new", "record": null})
                })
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
            let step =
                claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();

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
        let failed =
            claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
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
            let step =
                claim_at(&mut store, &settings, &offers(&[("fake", 150_000)]), at(T2)).unwrap();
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
            outcome.message.contains("out of credit (HTTP 402)"),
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
        let turns: Vec<(Author, Option<&str>, &str)> =
            texts.iter().map(|text| tool_at(text)).collect();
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
}
